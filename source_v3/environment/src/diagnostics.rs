use launcher_contracts::*;
use platform::{git, python, run};
use std::{path::Path, time::Duration};

pub fn state(root: &Path) -> &'static str {
    if root.join(".smart-launcher-install").is_file() {
        return "absent";
    }
    if ![".git", "venv", "main.py", "comfy", "requirements.txt"]
        .iter()
        .any(|name| root.join(name).exists())
    {
        return "absent";
    }
    if platform::require_root(root).is_ok()
        && platform::git_directory(root).is_ok()
        && python(root).is_file()
        && root.join("venv/pyvenv.cfg").is_file()
        && super::local_venv(root).is_ok()
        && !root.join(".git/smart-launcher-transaction").exists()
        && !root.join(".git/smart-launcher-pending").exists()
    {
        "ready"
    } else {
        "damaged"
    }
}
pub async fn hardware(ctx: &Context) -> (String, bool) {
    let temp = std::env::temp_dir();
    const INVENTORY: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
(Get-CimInstance Win32_Processor).Name
'RAM: {0:N1} GiB' -f ((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1GB)
foreach ($gpu in Get-CimInstance Win32_VideoController) {
    $device = Get-ItemProperty -LiteralPath ("HKLM:\SYSTEM\CurrentControlSet\Enum\" + $gpu.PNPDeviceID) -ErrorAction SilentlyContinue
    $adapter = Get-ItemProperty -LiteralPath ("HKLM:\SYSTEM\CurrentControlSet\Control\Class\" + $device.Driver) -ErrorAction SilentlyContinue
    $size = $adapter.'HardwareInformation.qwMemorySize'
    $memory = if ($size -is [long] -and $size -gt 0) { '{0:N1} GiB' -f ($size / 1GB) } else { 'VRAM: n/a' }
    '{0} | {1} | driver {2}' -f $gpu.Name,$memory,$gpu.DriverVersion
}
"#;
    let cim = run(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", INVENTORY],
        &temp,
        ctx,
        Duration::from_secs(20),
    )
    .await
    .unwrap_or_else(|_| "Данные Windows недоступны".into());
    let gpu = run(
        "nvidia-smi",
        &[
            "--query-gpu=name,memory.total,driver_version,compute_cap",
            "--format=csv,noheader,nounits",
        ],
        &temp,
        ctx,
        Duration::from_secs(10),
    )
    .await
    .unwrap_or_default();
    let cuda = gpu.lines().any(|l| {
        let v: Vec<_> = l.split(',').map(str::trim).collect();
        v.len() == 4
            && v[2]
                .split('.')
                .next()
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|n| n >= 580)
            && v[3].parse::<f32>().is_ok_and(|n| n >= 7.5)
    });
    let profiles = if cuda { "CPU, NVIDIA CUDA 13.0" } else { "CPU" };
    (
        format!(
            "{cim}\nNVIDIA (модель, МиБ, драйвер, compute capability): {gpu}\nПрофили: {profiles}"
        ),
        cuda,
    )
}
pub async fn report(root: &Path, ctx: &Context) -> (String, bool) {
    let mut lines = Vec::new();
    let result=async {
        platform::require_root(root)?;
        super::isolated(root,ctx).await?;
        let versions=run(python(root),&["-I","-B","-c",
            "import sys,importlib.metadata as m; print('Python',sys.version.split()[0],flush=True); print('PyTorch',next((d.version for d in m.distributions() if (d.metadata.get('Name') or '').lower()=='torch'),'unavailable'))"],
            root,ctx,Duration::from_secs(60)).await?;
        lines.push(versions);
        let rev=git(root,&["describe","--tags","--always","HEAD"],ctx).await?;
        lines.push(format!("ComfyUI {rev}"));
        super::inspect(root,ctx).await?;
        let deps=run(python(root),&["-I","-B","-c",
            "import sys,subprocess; p=subprocess.run([sys.executable,'-I','-B','-m','pip','--disable-pip-version-check','check'],capture_output=True,text=True); print(p.stdout or p.stderr,end=''); print('PIP_STATUS='+str(p.returncode))"],
            root,ctx,Duration::from_secs(120)).await?;
        let (detail,status)=deps.rsplit_once("PIP_STATUS=").ok_or("Не получен результат pip check")?;
        lines.push(detail.trim().to_owned());
        if status.trim()!="0"{return Err("Обнаружены несовместимые зависимости".to_string());}
        if root.join(".git/smart-launcher-transaction").exists() || root.join(".git/smart-launcher-pending").exists(){return Err("Обнаружена прерванная транзакция".into());}
        lines.push("Структура и импорты проверены".into());
        Ok::<_,String>(())
    }.await;
    let valid = result.is_ok();
    if let Err(e) = result {
        lines.push(format!("Диагностика: {e}"));
    }
    (lines.join("\n"), valid)
}

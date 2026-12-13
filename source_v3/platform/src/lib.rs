use launcher_contracts::{Activity, ActivityState, CANCELLED, Context, Event, Result};
mod progress;
mod secrets;
mod terminal;
use progress::CommandProgress;
pub use progress::TransferRate;
pub use secrets::redact;
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::Stdio,
    sync::Mutex,
    time::Duration,
};
use tokio::process::Command;
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Diagnostics::ToolHelp::*, JobObjects::*, Threading::*},
};

pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn python(root: &Path) -> PathBuf {
    root.join(r"venv\Scripts\python.exe")
}
pub fn manager_arg(arg: &str) -> bool {
    matches!(
        arg.split_once('=').map_or(arg, |(option, _)| option),
        "--enable-manager" | "--enable-manager-legacy-ui" | "--disable-manager-ui"
    )
}
pub const PROFILE_DIR: &str = ".smart-launcher-v3";
pub fn config_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().map_err(err)?;
    Ok(exe
        .parent()
        .ok_or("Не определена папка EXE")?
        .join(PROFILE_DIR))
}
pub fn installation_lock(root: &Path) -> Result<std::fs::File> {
    let lock = git_directory(root)?.join("smart-launcher-operation.lock");
    reject_reparse(&lock)?;
    std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0)
        .open(lock)
        .map_err(|e|format!("Не удалось заблокировать установку. Проверьте другой экземпляр и доступ к каталогу: {e}"))
}
pub fn reject_reparse(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_attributes() & 0x400 != 0 => {
            Err(format!("Обнаружена внешняя ссылка: {}", path.display()))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(e)),
    }
}
pub fn free_space(path: &Path) -> Result<u64> {
    let wide: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0;
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(os_error());
    }
    Ok(available)
}

pub fn rename_durable(from: &Path, to: &Path) -> Result<()> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    if unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(os_error());
    }
    Ok(())
}
pub fn git_directory(root: &Path) -> Result<PathBuf> {
    if !root.is_absolute() {
        return Err("Укажите полный путь к ComfyUI".into());
    }
    let dir = root.canonicalize().map_err(err)?.join(".git");
    for path in [
        "",
        "HEAD",
        "config",
        "config.worktree",
        "objects",
        "refs",
        "index",
        "objects/info",
        "smart-launcher-transaction",
        "smart-launcher-staging",
        "smart-launcher-pending",
    ] {
        reject_reparse(&dir.join(path))?;
    }
    if !dir.is_dir()
        || !dir.join("HEAD").is_file()
        || !dir.join("objects").is_dir()
        || !dir.join("config").is_file()
    {
        return Err("Требуется самостоятельный Git-репозиторий в выбранной установке".into());
    }
    for path in [
        "commondir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        if std::fs::symlink_metadata(dir.join(path)).is_ok() {
            return Err("Git-репозиторий использует внешнее хранилище".into());
        }
    }
    Ok(dir)
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub root: PathBuf,
    pub port: u16,
    pub args: Vec<String>,
    pub cuda: bool,
    pub manager_enabled: bool,
    pub auto_check: bool,
    pub auto_browser: bool,
    pub lan: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            root: Default::default(),
            port: 8188,
            args: vec![],
            cuda: false,
            manager_enabled: false,
            auto_check: true,
            auto_browser: false,
            lan: false,
        }
    }
}
impl Settings {
    pub fn migrate_arguments(&self, dir: &Path) -> Result<()> {
        if self.args.is_empty() {
            return Ok(());
        }
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("settings.json")).map_err(err)?)
                .map_err(err)?;
        if value.get("protected_args").is_none() {
            self.save(dir)?;
        }
        Ok(())
    }

    pub fn load(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join("settings.json")) {
            Ok(bytes) => {
                let raw: serde_json::Value = serde_json::from_slice(&bytes).map_err(err)?;
                let migrate = raw.get("manager_enabled").is_none();
                let protected = raw
                    .get("protected_args")
                    .map(|v| {
                        let encrypted = serde_json::from_value(v.clone()).map_err(err)?;
                        serde_json::from_slice::<Vec<String>>(&secrets::profile_data(
                            encrypted, false,
                        )?)
                        .map_err(err)
                    })
                    .transpose()?;
                let mut value: Self = serde_json::from_value(raw).map_err(err)?;
                if let Some(args) = protected {
                    value.args = args;
                }
                if migrate {
                    value.manager_enabled = value.args.iter().any(|arg| {
                        matches!(
                            arg.as_str(),
                            "--enable-manager" | "--enable-manager-legacy-ui"
                        )
                    });
                }
                if value.root == Path::new(".") {
                    value.root = dir
                        .parent()
                        .ok_or("Не определена папка профиля")?
                        .to_owned();
                } else if !value.root.as_os_str().is_empty() && !value.root.is_absolute() {
                    return Err("Недопустимый путь ComfyUI в профиле".into());
                }
                Ok(value)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(err(e)),
        }
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        if !self.root.as_os_str().is_empty() && !self.root.is_absolute() {
            return Err("Укажите полный путь к ComfyUI".into());
        }
        std::fs::create_dir_all(dir).map_err(err)?;
        let tmp = dir.join(format!("settings.{}.tmp", std::process::id()));
        let mut stored = self.clone();
        if dir.file_name().is_some_and(|s| s == PROFILE_DIR)
            && dir.parent().is_some_and(|p| same_path(p, &self.root))
        {
            stored.root = PathBuf::from(".");
        }
        let args = std::mem::take(&mut stored.args);
        let mut stored = serde_json::to_value(stored).map_err(err)?;
        if !args.is_empty() {
            stored["protected_args"] = serde_json::to_value(secrets::profile_data(
                serde_json::to_vec(&args).map_err(err)?,
                true,
            )?)
            .map_err(err)?;
        }
        use std::io::Write;
        reject_reparse(&tmp)?;
        let mut file = std::fs::File::create(&tmp).map_err(err)?;
        file.write_all(&serde_json::to_vec_pretty(&stored).map_err(err)?)
            .map_err(err)?;
        file.sync_all().map_err(err)?;
        drop(file);
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        if unsafe {
            MoveFileExW(
                wide(&tmp).as_ptr(),
                wide(&dir.join("settings.json")).as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(err(std::io::Error::last_os_error()));
        }
        Ok(())
    }
}
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(),b.canonicalize()),(Ok(a),Ok(b)) if a==b)
}
struct Handle(HANDLE);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
fn os_error() -> String {
    err(std::io::Error::last_os_error())
}
impl Handle {
    fn terminate(&self) -> Result<()> {
        if unsafe { TerminateJobObject(self.0, 1) } == 0 {
            return Err(os_error());
        }
        Ok(())
    }
    async fn wait_empty(&self) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION =
                    unsafe { std::mem::zeroed() };
                if unsafe {
                    QueryInformationJobObject(
                        self.0,
                        JobObjectBasicAccountingInformation,
                        &mut info as *mut _ as _,
                        std::mem::size_of_val(&info) as _,
                        std::ptr::null_mut(),
                    )
                } == 0
                {
                    return Err(os_error());
                }
                if info.ActiveProcesses == 0 {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| "Дерево процессов не завершилось за 15 секунд".to_string())?
    }
    fn job() -> Result<Self> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return Err(os_error());
            }
            let job = Self(h);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as _,
                std::mem::size_of_val(&info) as _,
            ) == 0
            {
                return Err(os_error());
            }
            Ok(job)
        }
    }
    fn attach_resume(&self, pid: u32) -> Result<()> {
        unsafe {
            let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false as _, pid);
            if h.is_null() {
                return Err(os_error());
            }
            let process = Self(h);
            if AssignProcessToJobObject(self.0, process.0) == 0 {
                return Err(os_error());
            }
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(os_error());
            }
            let snapshot = Self(snapshot);
            let mut entry: THREADENTRY32 = std::mem::zeroed();
            entry.dwSize = std::mem::size_of_val(&entry) as _;
            let mut more = Thread32First(snapshot.0, &mut entry);
            while more != 0 {
                if entry.th32OwnerProcessID == pid {
                    let h = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if h.is_null() {
                        return Err(os_error());
                    }
                    let thread = Self(h);
                    if ResumeThread(thread.0) == u32::MAX {
                        return Err(os_error());
                    }
                    return Ok(());
                }
                more = Thread32Next(snapshot.0, &mut entry);
            }
            Err("Поток процесса не найден".into())
        }
    }
}
use terminal::drain;
pub async fn run(
    program: impl AsRef<OsStr>,
    args: &[&str],
    cwd: &Path,
    ctx: &Context,
    limit: Duration,
) -> Result<String> {
    run_observed(Command::new(program), args, cwd, ctx, limit, None, None).await
}
/// Only preferred IPv4 addresses of active physical adapters. Hide raw probe output.
pub async fn lan_ipv4(root: &Path, ctx: &Context) -> Result<Vec<std::net::Ipv4Addr>> {
    let script = r#"
$ErrorActionPreference = 'Stop'
$up = @(Get-NetAdapter -Physical | Where-Object Status -eq Up | ForEach-Object ifIndex)
Get-NetIPAddress -AddressFamily IPv4 -AddressState Preferred |
    Where-Object { $_.InterfaceIndex -in $up -and !$_.SkipAsSource } |
    ForEach-Object IPAddress
"#;
    let shell = PathBuf::from(std::env::var_os("SystemRoot").ok_or("SystemRoot")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let out = run_observed(
        Command::new(shell),
        &["-NoProfile", "-NonInteractive", "-Command", script],
        root,
        ctx,
        Duration::from_secs(10),
        Some(CommandProgress::Probe),
        None,
    )
    .await?;
    Ok(out
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect())
}

pub async fn run_server(
    program: impl AsRef<OsStr>,
    args: &[&str],
    cwd: &Path,
    ctx: &Context,
    git: Option<&Path>,
) -> Result<String> {
    let mut command = Command::new(program);
    if let Some(git) = git {
        let parent = git.parent().ok_or("Не определена папка Git")?;
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            std::iter::once(parent.to_owned()).chain(std::env::split_paths(&inherited)),
        )
        .map_err(err)?;
        command
            .env("PATH", path)
            .env("GIT_EXE_PATH", git)
            .env("GIT_PYTHON_GIT_EXECUTABLE", git);
    }
    run_observed(
        command,
        args,
        cwd,
        ctx,
        Duration::from_secs(365 * 86400),
        None,
        Some("Завершение дерева процессов ComfyUI"),
    )
    .await
}
async fn run_observed(
    mut command: Command,
    args: &[&str],
    cwd: &Path,
    ctx: &Context,
    limit: Duration,
    progress: Option<CommandProgress>,
    stopping: Option<&str>,
) -> Result<String> {
    ctx.check()?;
    let job = Handle::job()?;
    let program = command.as_std().get_program().to_owned();
    let mut child = command
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("PYTHONUNBUFFERED", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("{}: {e}", program.to_string_lossy()))?;
    job.attach_resume(child.id().ok_or("Процесс завершился")?)?;
    let out = child.stdout.take().unwrap();
    let errors = child.stderr.take().unwrap();
    let mut cancel = ctx.cancel.clone();
    let progress = progress.map(Mutex::new);
    let result = tokio::select! {
        biased;
        _=cancel.wait_for(|b|*b)=>{
            if let Some(stage)=stopping{ctx.activity(Activity{state:ActivityState::Stopping,can_cancel:false,..Activity::new(stage)});}
            Err(CANCELLED.into())
        },
        _=tokio::time::sleep(limit)=>Err(format!("{}: истекло время ожидания",program.to_string_lossy())),
        res=async {
            let (status,out,errors)=tokio::try_join!(async{let s=child.wait().await.map_err(err)?;job.terminate()?;Ok(s)},drain(out,ctx.clone(),progress.as_ref()),drain(errors,ctx.clone(),progress.as_ref()))?;
            if !status.success(){
                let mut lines:Vec<_>=errors.lines().filter(|s|!s.trim().is_empty()).rev().take(6).collect();
                lines.reverse();return Err(redact(&format!("{} ({status}): {}",program.to_string_lossy(),lines.join("\n"))))
            } Ok(out)
        }=>res
    };
    job.terminate()?;
    job.wait_empty().await?;
    result
}
fn git_command() -> Result<Command> {
    let exe = git_path().ok_or_else(|| "Git не найден. Установите Git в лаунчере".to_string())?;
    let mut command = Command::new(exe);
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "NUL")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args([
            "-c",
            "core.hooksPath=NUL",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "credential.helper=",
            "-c",
            "http.sslVerify=true",
            "-c",
            "http.followRedirects=false",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.https.allow=always",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "fetch.fsckObjects=true",
            "-c",
            "core.sshCommand=",
        ]);
    Ok(command)
}

pub async fn init_git(root: &Path, ctx: &Context) -> Result<()> {
    if std::fs::symlink_metadata(root.join(".git")).is_ok() {
        return verify_git(root, ctx).await;
    }
    run_observed(
        git_command()?,
        &["init", "--template=", "-b", "master"],
        root,
        ctx,
        Duration::from_secs(30),
        None,
        None,
    )
    .await?;
    verify_git(root, ctx).await
}

pub async fn verify_git(root: &Path, ctx: &Context) -> Result<()> {
    let dir = git_directory(root)?;
    let mut command = git_command()?;
    command.arg("--git-dir=.git");
    let config = run_observed(
        command,
        &[
            "config",
            "--local",
            "--no-includes",
            "--name-only",
            "--list",
        ],
        root,
        ctx,
        Duration::from_secs(10),
        Some(CommandProgress::Probe),
        None,
    )
    .await?;
    if config.lines().map(str::to_ascii_lowercase).any(|key| {
        [
            "include.",
            "includeif.",
            "url.",
            "filter.",
            "credential.",
            "http.",
            "protocol.",
            "alias.",
            "diff.",
            "merge.",
            "extensions.",
            "submodule.",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
            || matches!(
                key.as_str(),
                "core.worktree"
                    | "core.hookspath"
                    | "core.fsmonitor"
                    | "core.sshcommand"
                    | "core.attributesfile"
                    | "core.alternaterefscommand"
                    | "core.alternaterefsprefixes"
            )
            || key.starts_with("remote.")
                && [
                    ".proxy",
                    ".uploadpack",
                    ".vcs",
                    ".serveroption",
                    ".promisor",
                ]
                .iter()
                .any(|suffix| key.ends_with(suffix))
    }) {
        return Err("Локальная конфигурация Git меняет границы или источники установки".into());
    }
    let mut command = git_command()?;
    command.arg("--git-dir=.git");
    let paths = run_observed(
        command,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ],
        root,
        ctx,
        Duration::from_secs(10),
        Some(CommandProgress::Probe),
        None,
    )
    .await?;
    let paths: Vec<_> = paths.lines().map(Path::new).collect();
    if !matches!(paths.as_slice(), [tree, metadata, common]
        if same_path(tree, root) && same_path(metadata, &dir) && same_path(common, &dir))
    {
        return Err("Рабочее дерево Git не совпадает с выбранной установкой".into());
    }
    Ok(())
}

pub const COMFY_ORIGIN: &str = "https://github.com/Comfy-Org/ComfyUI.git";

pub async fn git(root: &Path, args: &[&str], ctx: &Context) -> Result<String> {
    if git_path().is_none() {
        (ctx.output)(Event::Missing("Git".into(), false));
        return Err("Git не найден. Установите Git в лаунчере".into());
    }
    verify_git(root, ctx).await?;
    let mut command = git_command()?;
    command.args(["--git-dir=.git", "--work-tree=."]);
    let origin = if matches!(args.first(), Some(&"fetch" | &"ls-remote")) {
        Some(read_origin(root, ctx).await?)
    } else {
        None
    };
    let pinned: Vec<_> = args
        .iter()
        .map(|arg| {
            if *arg == "origin" {
                origin.as_deref().unwrap_or(arg)
            } else {
                *arg
            }
        })
        .collect();
    let network = ActivityState::Waiting;
    if args.first() == Some(&"fetch") {
        ctx.activity(Activity {
            state: network,
            ..Activity::new("Ожидание данных Git")
        });
        let mut argv = vec![
            "fetch",
            "--progress",
            "--no-recurse-submodules",
            "--no-auto-maintenance",
        ];
        argv.extend_from_slice(&pinned[1..]);
        return run_observed(
            command,
            &argv,
            root,
            ctx,
            Duration::from_secs(600),
            Some(CommandProgress::Git),
            None,
        )
        .await;
    }
    if args.first() == Some(&"ls-remote") {
        ctx.activity(Activity {
            state: network,
            ..Activity::new("Запрос списка ревизий Git")
        });
    }
    run_observed(
        command,
        &pinned,
        root,
        ctx,
        Duration::from_secs(600),
        None,
        None,
    )
    .await
}

pub async fn verified_origin(root: &Path, ctx: &Context) -> Result<String> {
    verify_git(root, ctx).await?;
    read_origin(root, ctx).await
}

async fn read_origin(root: &Path, ctx: &Context) -> Result<String> {
    let mut command = git_command()?;
    command.arg("--git-dir=.git");
    let origin = run_observed(
        command,
        &["remote", "get-url", "--all", "origin"],
        root,
        ctx,
        Duration::from_secs(10),
        Some(CommandProgress::Probe),
        None,
    )
    .await?;
    let local = Path::new(&origin);
    if matches!(
        origin.as_str(),
        COMFY_ORIGIN | "https://github.com/Comfy-Org/ComfyUI"
    ) || (local.is_absolute()
        && local.is_dir()
        && !origin.contains(['\n', '\r'])
        && matches!(local.components().next(), Some(std::path::Component::Prefix(p))
                if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))))
    {
        return Ok(origin);
    }
    Err("Для обслуживания выберите официальный HTTPS origin ComfyUI или локальную копию репозитория".into())
}

pub async fn pip_install(
    root: &Path,
    args: &[&str],
    stage: impl Into<String>,
    ctx: &Context,
    offline: bool,
) -> Result<()> {
    let stage = stage.into();
    ctx.progress(stage.clone());
    let exe = python(root);
    let command = || {
        let mut command = Command::new(&exe);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("PIP_")
            {
                command.env_remove(name);
            }
        }
        for name in [
            "REQUESTS_CA_BUNDLE",
            "CURL_CA_BUNDLE",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ] {
            command.env_remove(name);
        }
        command.env("PIP_CONFIG_FILE", "nul").env("NETRC", "nul");
        command
    };
    let cli = run_observed(
        command(),
        &["-I", "-m", "pip", "install", "--help"],
        root,
        ctx,
        Duration::from_secs(30),
        Some(CommandProgress::Probe),
        None,
    )
    .await?;
    let raw = cli
        .split_once("--progress-bar")
        .is_some_and(|(_, text)| text.chars().take(360).collect::<String>().contains("raw"));
    let mut argv = if offline {
        vec![
            "-I",
            "-c",
            r#"
import runpy, sys
def enforce_offline(event, args):
    if event in ('socket.connect', 'socket.getaddrinfo'):
        raise RuntimeError('Network is disabled for the local wheel set')
sys.addaudithook(enforce_offline)
runpy.run_module('pip', run_name='__main__')
"#,
        ]
    } else {
        vec!["-I", "-m", "pip"]
    };
    argv.extend([
        "install",
        "--disable-pip-version-check",
        "--no-input",
        "--only-binary=:all:",
        "--retries",
        "2",
        "--timeout",
        "25",
    ]);
    if raw {
        argv.extend(["--progress-bar", "raw"]);
    }
    argv.extend_from_slice(args);
    ctx.activity(Activity {
        state: ActivityState::Waiting,
        detail: Some("Запрос пакетов".into()),
        ..Activity::new(stage.clone())
    });
    run_observed(
        command(),
        &argv,
        root,
        ctx,
        Duration::from_secs(7200),
        Some(CommandProgress::pip(stage)),
        None,
    )
    .await?;
    Ok(())
}
pub const PRIVATE_GIT: &str = "MinGit-2.56.1.2-x64";
pub const PRIVATE_PYTHON_VERSION: &str = "3.14.11";
pub const PRIVATE_PYTHON: &str = "CPython-3.14.11-x64";
pub fn directory_identity(path: &Path) -> Result<String> {
    reject_reparse(path)?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(err)?;
    use std::os::windows::io::AsRawHandle;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err("Не удалось удостоверить владение каталогом".into());
    }
    Ok(format!(
        "{:08x}{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}
pub fn runtime_dir() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA недоступен")?)
            .join("ComfyUI-Runtimes"),
    )
}
pub fn path_programs(name: &str) -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .filter(|p| p.is_file())
        .collect()
}
pub fn git_path() -> Option<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(root) = runtime_dir() {
        paths.push(root.join(PRIVATE_GIT).join("cmd/git.exe"));
    }
    paths.extend(path_programs("git.exe"));
    if let Some(p) = std::env::var_os("ProgramFiles") {
        paths.push(PathBuf::from(p).join("Git/cmd/git.exe"));
    }
    paths.into_iter().find(|p| p.is_file())
}
pub fn require_root(root: &Path) -> Result<()> {
    if !root.is_absolute()
        || !root.join("main.py").is_file()
        || !root.join("comfy").is_dir()
        || !root.join("requirements.txt").is_file()
    {
        return Err(
            "Укажите полный путь к каталогу ComfyUI с main.py, comfy и requirements.txt".into(),
        );
    }
    Ok(())
}

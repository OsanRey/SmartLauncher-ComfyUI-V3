use launcher_contracts::*;
use platform::{python, run};
use std::{path::Path, time::Duration};

const MANIFEST: &str = "manager_requirements.txt";
const PROBE: &str = r#"
import importlib.metadata
import os
import sys
version = importlib.metadata.version("comfyui-manager")
# The official package imports modules from the selected ComfyUI checkout.
sys.path.insert(0, os.getcwd())
import comfyui_manager
assert callable(comfyui_manager.prestartup) and callable(comfyui_manager.start)
print("MANAGER_VERSION=" + version)
"#;

pub fn require_supported(root: &Path) -> Result<()> {
    if !root.join(MANIFEST).is_file() {
        return Err(
            "В этой ревизии нет manager_requirements.txt. Для встроенного Manager обновите ComfyUI"
                .into(),
        );
    }
    Ok(())
}

pub async fn report(root: &Path, ctx: &Context) -> Result<ManagerStatus> {
    ctx.progress("Проверка ComfyUI Manager в Python-окружении");
    let status = if require_supported(root).is_err() {
        ManagerStatus::Unsupported
    } else {
        super::isolated(root, ctx).await?;
        match run(
            python(root),
            &["-I", "-B", "-c", PROBE],
            root,
            ctx,
            Duration::from_secs(30),
        )
        .await
        {
            Ok(out) => match out
                .lines()
                .rev()
                .find_map(|line| line.strip_prefix("MANAGER_VERSION="))
            {
                Some(version) => ManagerStatus::Ready(version.to_owned()),
                None => ManagerStatus::Unavailable("Проверка не вернула версию пакета".into()),
            },
            Err(e) if e == CANCELLED => return Err(e),
            Err(e) => ManagerStatus::Unavailable(e),
        }
    };
    (ctx.output)(Event::Manager(status.clone()));
    if let ManagerStatus::Unavailable(reason) = &status {
        (ctx.output)(Event::Log("ComfyUI Manager".into(), reason.clone()));
    }
    Ok(status)
}

pub async fn require_ready(root: &Path, ctx: &Context) -> Result<()> {
    match report(root,ctx).await?{
        ManagerStatus::Ready(_)=>Ok(()),
        ManagerStatus::Unsupported=>require_supported(root),
        ManagerStatus::Unavailable(_)=>Err("ComfyUI Manager недоступен. В настройках нажмите «Подключить Manager» или выключите его запуск".into()),
    }
}

pub async fn install(root: &Path, ctx: &Context) -> Result<()> {
    install_from(root, &UpdatePackages::Configured, ctx).await
}

pub(super) async fn install_from(
    root: &Path,
    source: &UpdatePackages,
    ctx: &Context,
) -> Result<()> {
    require_supported(root)?;
    super::isolated(root, ctx).await?;
    super::packages::install(
        root,
        &[],
        Some(MANIFEST),
        source,
        None,
        "Установка зависимостей ComfyUI Manager",
        ctx,
    )
    .await?;
    require_ready(root, ctx).await
}

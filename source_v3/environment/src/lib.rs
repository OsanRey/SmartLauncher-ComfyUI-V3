use launcher_contracts::*;
use platform::{git, python, require_root, run};
use std::{os::windows::fs::MetadataExt, path::Path, time::Duration};
pub const ORIGIN: &str = platform::COMFY_ORIGIN;
pub fn stable_tag(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|v| {
        v.split('.').count() == 3 && v.split('.').all(|n| n.parse::<u32>().is_ok())
    })
}
pub async fn latest_stable(root: &Path, ctx: &Context) -> Result<String> {
    let tags = git(
        root,
        &[
            "ls-remote",
            "--sort=version:refname",
            "--refs",
            "--tags",
            "origin",
            "v*",
        ],
        ctx,
    )
    .await?;
    tags.lines()
        .rev()
        .filter_map(|line| line.split_whitespace().nth(1)?.strip_prefix("refs/tags/"))
        .find(|tag| stable_tag(tag))
        .map(str::to_owned)
        .ok_or("Нет стабильного тега ComfyUI".into())
}
pub fn local_venv(root: &Path) -> Result<()> {
    for path in [root.join("venv"), root.join("venv/Scripts"), python(root)] {
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_attributes() & 0x400 != 0 {
                return Err(format!(
                    "Обнаружена внешняя ссылка окружения: {}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}
pub async fn isolated(root: &Path, ctx: &Context) -> Result<()> {
    local_venv(root)?;
    if !root.join("venv/pyvenv.cfg").is_file() {
        return Err("Не найден venv/pyvenv.cfg".into());
    }
    run(python(root),&["-I","-B","-c","import sys, pathlib; assert pathlib.Path(sys.prefix).resolve() == pathlib.Path('venv').resolve() and sys.prefix != sys.base_prefix, 'expected isolated venv'"],root,ctx,Duration::from_secs(30)).await?;
    Ok(())
}
pub async fn inspect(root: &Path, ctx: &Context) -> Result<()> {
    ctx.progress("Проверка структуры ComfyUI и ревизии Git");
    require_root(root)?;
    if !root.join(".git").exists() {
        return Err("Нет репозитория Git в выбранном каталоге".into());
    }
    git(root, &["rev-parse", "--verify", "HEAD"], ctx).await?;
    ctx.progress("Проверка изоляции Python-окружения");
    isolated(root, ctx).await?;
    ctx.progress("Проверка импортов PyTorch и интерфейса ComfyUI");
    run(python(root),&["-I","-B","-c","import sys, torch, torchvision, comfyui_frontend_package; print(sys.version.split()[0], torch.__version__)"],root,ctx,Duration::from_secs(90)).await?;
    Ok(())
}
pub mod packages;

pub async fn manifests(root: &Path, manager_enabled: bool, ctx: &Context) -> Result<()> {
    manifests_from(root, manager_enabled, &UpdatePackages::Configured, ctx).await
}

pub async fn manifests_from(
    root: &Path,
    manager_enabled: bool,
    source: &UpdatePackages,
    ctx: &Context,
) -> Result<()> {
    require_root(root)?;
    ctx.progress("Проверка Python перед установкой зависимостей");
    isolated(root, ctx).await?;
    packages::install(
        root,
        &[],
        Some("requirements.txt"),
        source,
        None,
        "Установка зависимостей из requirements.txt",
        ctx,
    )
    .await?;
    if manager_enabled {
        manager::install_from(root, source, ctx).await?;
    }
    Ok(())
}
pub struct Environment;
impl Module for Environment {
    fn commands(&self) -> &'static [&'static str] {
        &[
            "connect",
            "diagnose",
            "repair-plan",
            "manager-plan",
            "detect",
            "components",
            "git-component",
            "manager-check",
        ]
    }
    fn execute(&self, cmd: &'static str, r: Request, ctx: Context) -> Task {
        Box::pin(async move {
            if matches!(cmd, "repair-plan" | "manager-plan") {
                ctx.progress("Проверка совместимости среды");
                platform::require_root(&r.root)?;
                isolated(&r.root, &ctx).await?;
                git(&r.root, &["rev-parse", "--verify", "HEAD"], &ctx).await?;
                if cmd == "manager-plan" || r.manager_enabled {
                    manager::require_supported(&r.root)?;
                }
            } else if cmd == "diagnose" {
                ctx.progress("Проверка среды и зависимостей");
                let (message, ok) = diagnostics::report(&r.root, &ctx).await;
                (ctx.output)(Event::Log("Диагностика".into(), message.clone()));
                ctx.check()?;
                if !ok {
                    return Err(message);
                }
            } else if cmd == "connect" {
                inspect(&r.root, &ctx).await?;
                manager::report(&r.root, &ctx).await?;
                (ctx.output)(Event::Attached(r.root, None));
            } else if cmd == "manager-check" {
                require_root(&r.root)?;
                let _lock = platform::installation_lock(&r.root)?;
                manager::report(&r.root, &ctx).await?;
            } else if cmd == "git-component" {
                components::ensure_git(&ctx).await?;
            } else {
                components::ensure(&ctx, cmd == "components", false).await?;
                ctx.progress("Проверка драйвера NVIDIA");
                let report = run(
                    "nvidia-smi",
                    &["--query-gpu=name,driver_version", "--format=csv,noheader"],
                    &std::env::temp_dir(),
                    &ctx,
                    Duration::from_secs(20),
                )
                .await;
                ctx.check()?;
                (ctx.output)(Event::Log(
                    "NVIDIA".into(),
                    report.unwrap_or_else(|_| "Не обнаружена".into()),
                ));
            }
            Ok(())
        })
    }
}
pub mod components;
pub mod configuration;
pub mod diagnostics;
pub mod manager;

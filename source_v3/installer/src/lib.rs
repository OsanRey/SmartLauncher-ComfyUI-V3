use launcher_contracts::*;
use platform::{directory_identity, err, git, reject_reparse, run};
use std::{fs, io::Write, path::Path, time::Duration};
pub struct Installer;
impl Module for Installer {
    fn commands(&self) -> &'static [&'static str] {
        &[
            "install",
            "install-with-tools",
            "install-with-mirror",
            "install-with-wheels",
        ]
    }
    fn execute(&self, cmd: &'static str, r: Request, ctx: Context) -> Task {
        Box::pin(install(r, ctx, cmd))
    }
}
const MARKER: &str = ".smart-launcher-install";
const VENV_OWNER: &str = ".smart-launcher-venv-owner";

pub fn pending_cuda(root: &Path) -> Option<bool> {
    let path = root.join(MARKER);
    reject_reparse(&path).ok()?;
    let marker = fs::read_to_string(path).ok()?;
    match marker.lines().next()? {
        "cu130" => Some(true),
        "cpu" => Some(false),
        _ => None,
    }
}
pub fn pending_components(root: &Path) -> Option<ComponentSelection> {
    let path = root.join(MARKER);
    reject_reparse(&path).ok()?;
    let marker = fs::read_to_string(path).ok()?;
    let mut fields = marker.lines().skip(2);
    Some(ComponentSelection {
        tag: fields.next()?.into(),
        torch: fields.next()?.into(),
        skip_manager: fields.next()?.parse().ok()?,
        python: fields.next()?.into(),
    })
}

fn write_new(path: &Path, text: &str) -> Result<()> {
    let mut file = fs::File::create_new(path).map_err(err)?;
    file.write_all(text.as_bytes()).map_err(err)?;
    file.sync_all().map_err(err)
}

pub fn check_destination(r: &Request) -> Result<()> {
    let root = &r.root;
    if !root.is_absolute() || root.file_name().is_none() {
        return Err("Укажите полный путь к новой папке".into());
    }
    if !root.exists() {
        return Ok(());
    }
    let marker = root.join(MARKER);
    reject_reparse(&marker)?;
    if marker.is_file() {
        if pending_cuda(root) != Some(r.cuda) {
            return Err("Продолжите с исходным профилем CPU/CUDA".into());
        }
    } else {
        let exe = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(err)?;
        for item in fs::read_dir(root).map_err(err)? {
            let item = item.map_err(err)?;
            reject_reparse(&item.path())?;
            let beside_exe = exe.parent().is_some_and(|p| platform::same_path(root, p));
            let kind = item.file_type().map_err(err)?;
            if beside_exe
                && ((kind.is_file() && item.file_name() == "Font-Licenses.txt")
                    || (kind.is_dir() && item.file_name() == "wheels-v0.48.2"))
            {
                continue;
            }
            if item.file_type().map_err(err)?.is_dir()
                && item.file_name() == platform::PROFILE_DIR
                && platform::same_path(&item.path(), &platform::config_dir()?)
            {
                continue;
            }
            if !item.file_type().map_err(err)?.is_file()
                || item.path().canonicalize().map_err(err)? != exe
            {
                return Err(
                    "Выберите пустую папку или папку запущенного EXE со штатной поставкой".into(),
                );
            }
        }
    }
    Ok(())
}
async fn install(mut r: Request, ctx: Context, cmd: &str) -> Result<()> {
    check_destination(&r)?;
    if r.components.tag.is_empty() || r.components.torch.is_empty() {
        environment::configuration::preview(&mut r, true, &ctx).await?;
    }
    let root = &r.root;
    let base_python =
        environment::configuration::base_python(&r, &ctx, cmd == "install-with-tools").await?;
    check_destination(&r)?;
    fs::create_dir_all(root).map_err(err)?;
    let marker = root.join(MARKER);
    let profile = if r.cuda { "cu130" } else { "cpu" };
    let ownership = format!(
        "{profile}\n{}\n{}\n{}\n{}\n{}\n",
        directory_identity(root)?,
        r.components.tag,
        r.components.torch,
        r.components.skip_manager,
        base_python.to_str().ok_or("Недопустимый путь Python")?
    );
    let venv = root.join("venv");
    if marker.is_file() {
        if fs::read_to_string(&marker).map_err(err)? != ownership {
            return Err("Журнал установки относится к другой папке, среде или набору компонентов. Сохраните имеющиеся файлы и выберите новую папку установки".into());
        }
    } else {
        write_new(&marker, &ownership)?;
    }
    ctx.progress("Подготовка репозитория ComfyUI");
    platform::init_git(root, &ctx).await?;
    let _lock = platform::installation_lock(root)?;
    environment::local_venv(root)?;
    let owner = venv.join(VENV_OWNER);
    if venv.try_exists().map_err(err)? {
        reject_reparse(&owner)?;
        let expected = format!("{ownership}{}\n", directory_identity(&venv)?);
        if fs::read_to_string(&owner).ok().as_deref() != Some(&expected) {
            return Err("Существующий venv не принадлежит прерванной установке и сохранён. Выберите другую папку".into());
        }
    }
    if git(root, &["remote"], &ctx)
        .await?
        .lines()
        .any(|s| s == "origin")
    {
        if git(
            root,
            &["config", "--local", "--get", "remote.origin.url"],
            &ctx,
        )
        .await?
            != environment::ORIGIN
        {
            return Err("Адрес origin изменился".into());
        }
    } else {
        git(
            root,
            &["remote", "add", "origin", environment::ORIGIN],
            &ctx,
        )
        .await?;
    }
    if git(root, &["rev-parse", "--verify", "HEAD"], &ctx)
        .await
        .is_err()
    {
        let tag = if r.components.tag.is_empty() {
            environment::latest_stable(root, &ctx).await?
        } else {
            r.components.tag.clone()
        };
        ctx.progress(format!("Получение стабильного ComfyUI {tag}"));
        git(
            root,
            &["fetch", "--no-tags", "--depth=2", "origin", "tag", &tag],
            &ctx,
        )
        .await?;
        ctx.activity(Activity {
            can_cancel: false,
            ..Activity::new("Развёртывание файлов ComfyUI")
        });
        let (_guard, cancel) = tokio::sync::watch::channel(false);
        let critical = Context {
            output: ctx.output.clone(),
            cancel,
        };
        ctx.check()?;
        git(
            root,
            &["switch", "--detach", "--no-overwrite-ignore", &tag],
            &critical,
        )
        .await?;
        ctx.check()?;
    }
    if !r.components.tag.is_empty() {
        let actual = git(root, &["rev-parse", "HEAD"], &ctx).await?;
        let expected = git(
            root,
            &["rev-parse", &format!("{}^{{commit}}", r.components.tag)],
            &ctx,
        )
        .await?;
        if actual != expected {
            return Err("Ревизия прерванной установки отличается от выбранной".into());
        }
        let tag = format!("refs/tags/{}", r.components.tag);
        let peeled = format!("{tag}^{{}}");
        let published = git(root, &["ls-remote", "origin", &tag, &peeled], &ctx).await?;
        let commit = published
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, reference)| *reference == peeled)
            .or_else(|| {
                published
                    .lines()
                    .filter_map(|line| line.split_once('\t'))
                    .find(|(_, reference)| *reference == tag)
            })
            .map(|(sha, _)| sha);
        if commit != Some(actual.as_str()) {
            return Err(
                "Точная ревизия установки не совпадает с опубликованным тегом ComfyUI".into(),
            );
        }
    }
    ctx.progress("Создание изолированного Python-окружения");
    if !venv.try_exists().map_err(err)? {
        fs::create_dir(&venv).map_err(err)?;
        write_new(
            &owner,
            &format!("{ownership}{}\n", directory_identity(&venv)?),
        )?;
    }
    run(
        base_python,
        &["-I", "-m", "venv", "venv"],
        root,
        &ctx,
        Duration::from_secs(300),
    )
    .await?;
    let source = if cmd == "install-with-mirror" {
        UpdatePackages::Tencent
    } else {
        r.update_packages.clone()
    };
    environment::packages::validate(&source, &ctx)?;
    if let Err(e) = environment::configuration::install_torch_from(&r, &source, &ctx).await {
        return retry_error(
            "PyTorch и его зависимости. Tencent заменяет источник зависимостей, локальные .whl также заменяют источник PyTorch",
            e,
            &ctx,
        );
    }
    if let Err(e) =
        environment::manifests_from(root, !r.components.skip_manager, &source, &ctx).await
    {
        return retry_error("Зависимости ComfyUI и Manager", e, &ctx);
    }
    environment::configuration::verify(root, &r, &ctx).await?;
    ctx.activity(Activity {
        can_cancel: false,
        ..Activity::new("Сохранение результата установки")
    });
    ctx.check()?;
    fs::remove_file(marker).map_err(err)?;
    (ctx.output)(Event::Attached(r.root, Some(!r.components.skip_manager)));
    Ok(())
}

fn retry_error(phase: &str, error: String, ctx: &Context) -> Result<()> {
    ctx.check()?;
    let text = error.to_ascii_lowercase();
    if [
        "connect",
        "no matching distribution",
        "timed out",
        "timeout",
        "could not find a version",
        "ошибки сети",
        "время ожидания",
        "недоступен",
        "нет полного набора",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        (ctx.output)(Event::OfferMirror);
    }
    Err(format!("{phase}\n{error}"))
}

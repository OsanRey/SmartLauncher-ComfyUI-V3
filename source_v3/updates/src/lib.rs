mod maintenance;
mod worktree;
use launcher_contracts::*;
use platform::{err, git, require_root};
use std::{fs, os::windows::fs::MetadataExt, path::Path};

pub struct Updates;
const TX: &str = ".git/smart-launcher-transaction";
const STAGE: &str = ".git/smart-launcher-staging";
const LEGACY: &str = ".git/smart-launcher-pending";

pub fn pending(root: &Path) -> bool {
    root.join(TX).exists() || root.join(LEGACY).exists()
}

async fn version(root: &Path, rev: &str, branch: &str, ctx: &Context) -> Result<String> {
    if branch.is_empty() {
        let tags = git(
            root,
            &["tag", "--points-at", rev, "--sort=-version:refname"],
            ctx,
        )
        .await?;
        if let Some(tag) = tags.lines().find(|t| environment::stable_tag(t)) {
            return Ok(tag.into());
        }
    }
    let detail = git(root, &["show", "-s", "--format=%cs · %h", rev], ctx).await?;
    Ok(format!(
        "{} · {detail}",
        if branch.is_empty() {
            "Отдельная ревизия"
        } else {
            branch
        }
    ))
}

fn copy_snapshot(from: &Path, to: &Path, ctx: &Context) -> Result<()> {
    ctx.check()?;
    let metadata = fs::symlink_metadata(from).map_err(err)?;
    if metadata.file_attributes() & 0x400 != 0 {
        return Err(format!(
            "Резервная копия venv не поддерживает ссылки: {}",
            from.display()
        ));
    }
    if metadata.is_dir() {
        fs::create_dir(to).map_err(err)?;
        for entry in fs::read_dir(from).map_err(err)? {
            let entry = entry.map_err(err)?;
            copy_snapshot(&entry.path(), &to.join(entry.file_name()), ctx)?;
        }
    } else {
        let mut source = fs::File::open(from).map_err(err)?;
        let mut target = fs::File::create_new(to).map_err(err)?;
        std::io::copy(&mut source, &mut target).map_err(err)?;
        target.sync_all().map_err(err)?;
    }
    Ok(())
}

fn snapshot_size(path: &Path, ctx: &Context) -> Result<u64> {
    ctx.check()?;
    platform::reject_reparse(path)?;
    let meta = fs::metadata(path).map_err(err)?;
    if meta.is_dir() {
        return fs::read_dir(path)
            .map_err(err)?
            .try_fold(65536u64, |total, entry| {
                let size = snapshot_size(&entry.map_err(err)?.path(), ctx)?;
                total
                    .checked_add(size)
                    .ok_or("Слишком большой снимок venv".into())
            });
    }
    meta.len()
        .checked_add(65536)
        .ok_or("Слишком большой снимок venv".into())
}

async fn snapshot(root: &Path, head: &str, target: &str, ctx: &Context) -> Result<()> {
    ctx.progress("Резервное копирование Python-окружения");
    let root = root.to_owned();
    let head = head.to_owned();
    let target = target.to_owned();
    let ctx = ctx.clone();
    tokio::task::spawn_blocking(move || {
        let stage = root.join(STAGE);
        fs::create_dir(&stage).map_err(err)?;
        let result = publish_snapshot(&root, &stage, &head, &target, &ctx);
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    })
    .await
    .map_err(err)?
}

fn publish_snapshot(
    root: &Path,
    stage: &Path,
    head: &str,
    target: &str,
    ctx: &Context,
) -> Result<()> {
    let live = root.join("venv");
    let snapshot = stage.join("venv");
    let identity = if live.try_exists().map_err(err)? {
        let need = snapshot_size(&live, ctx)?.saturating_add(128 * 1024 * 1024);
        if platform::free_space(stage)? < need {
            return Err("Недостаточно места для резервной копии venv и журнала. Освободите место и повторите".into());
        }
        copy_snapshot(&live, &snapshot, ctx)?;
        platform::directory_identity(&snapshot)?
    } else {
        fs::File::create(stage.join("absent-venv"))
            .and_then(|f| f.sync_all())
            .map_err(err)?;
        "absent".into()
    };
    let mut file = fs::File::create(stage.join("revisions")).map_err(err)?;
    use std::io::Write;
    writeln!(file, "{head}\n{target}\n{identity}").map_err(err)?;
    file.sync_all().map_err(err)?;
    drop(file);
    ctx.check()?;
    platform::rename_durable(stage, &root.join(TX))
}

fn cleanup(path: &Path) {
    if path.exists() {
        let _ = fs::remove_dir_all(path);
    }
}

fn commit(root: &Path) -> Result<()> {
    platform::rename_durable(&root.join(TX), &root.join(STAGE))?;
    cleanup(&root.join(STAGE));
    Ok(())
}

fn sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn restore(root: &Path, ctx: &Context) -> Result<()> {
    let tx = root.join(TX);
    if !tx.exists() {
        return Ok(());
    }
    ctx.activity(Activity {
        can_cancel: false,
        ..Activity::new("Возврат рабочей версии и Python-окружения")
    });
    let (_guard, cancel) = tokio::sync::watch::channel(false);
    let ctx = Context {
        output: ctx.output.clone(),
        cancel,
    };
    for name in [
        "revisions",
        "return-branch",
        "venv",
        "absent-venv",
        "failed-venv",
    ] {
        platform::reject_reparse(&tx.join(name))?;
    }
    environment::local_venv(root)?;
    let text = fs::read_to_string(tx.join("revisions")).map_err(err)?;
    let mut lines = text.lines();
    let old = lines
        .next()
        .filter(|v| sha(v))
        .ok_or("Повреждён журнал обновления")?;
    let target = lines
        .next()
        .filter(|v| sha(v))
        .ok_or("Повреждён журнал обновления")?;
    let backup = tx.join("venv");
    let live = root.join("venv");
    let absent = tx.join("absent-venv").is_file();
    match lines.next() {
        Some("absent") | None if absent && !backup.exists() => (),
        Some(id) if !absent => {
            let folder = if backup.exists() { &backup } else { &live };
            if platform::directory_identity(folder).ok().as_deref() != Some(id) {
                return Err(
                    "Снимок venv не совпадает с журналом. Резервные данные сохранены".into(),
                );
            }
        }
        None if backup.is_dir() && !absent => (),
        _ => return Err("Журнал обновления не содержит подтверждённый снимок venv".into()),
    }
    let head = git(root, &["rev-parse", "HEAD"], &ctx).await?;
    if head != old && head != target {
        return Err("HEAD изменился вне лаунчера. Резервная копия сохранена".into());
    }
    let return_branch = tx.join("return-branch");
    if return_branch.exists() {
        let name = fs::read_to_string(return_branch).map_err(err)?;
        let current = git(root, &["branch", "--show-current"], &ctx).await?;
        if (!current.is_empty() && current != name)
            || git(
                root,
                &["rev-parse", "--verify", &format!("refs/heads/{name}")],
                &ctx,
            )
            .await?
                != old
        {
            return Err("Исходная ветка изменилась. Резервная копия сохранена".into());
        }
        if current.is_empty() {
            git(
                root,
                &["switch", "--no-overwrite-ignore", "--", &name],
                &ctx,
            )
            .await?;
        }
    } else if head != old {
        git(root, &["reset", "--keep", old], &ctx).await?;
    }
    if old != target {
        worktree::check(root, &ctx).await.map_err(|e| {
            format!("{e}\nРезервная копия сохранена в .git/smart-launcher-transaction")
        })?;
    }
    if absent && live.exists() {
        platform::rename_durable(&live, &tx.join("failed-venv"))?;
    }
    if backup.exists() {
        if live.exists() {
            platform::rename_durable(&live, &tx.join("failed-venv"))?;
        }
        platform::rename_durable(&backup, &live)?;
    }
    commit(root)
}

async fn finish_transaction<T>(root: &Path, result: Result<T>, ctx: &Context) -> Result<T> {
    match result {
        Ok(value) => {
            ctx.activity(Activity {
                can_cancel: false,
                ..Activity::new("Фиксация изменений и очистка резервной копии")
            });
            commit(root)?;
            Ok(value)
        }
        Err(e) => {
            restore(root, ctx).await.map_err(|rollback| {
                format!("{e}\nНе удалось завершить восстановление: {rollback}")
            })?;
            Err(format!("{e}\nРабочая версия восстановлена"))
        }
    }
}

async fn execute(cmd: &str, r: Request, ctx: Context) -> Result<()> {
    let root = &r.root;
    if !root.is_absolute() {
        return Err("Укажите полный путь к ComfyUI".into());
    }
    if !root.join(".git").is_dir() {
        return Err("Требуется самостоятельный Git-репозиторий".into());
    }
    platform::verify_git(root, &ctx).await?;
    let _lock = platform::installation_lock(root)?;
    if cmd == "version" {
        let branch = git(root, &["branch", "--show-current"], &ctx).await?;
        (ctx.output)(Event::Versions(
            version(root, "HEAD", &branch, &ctx).await?,
            None,
        ));
        return Ok(());
    }
    if pending(root) && matches!(cmd, "check" | "tag-plan") {
        return Err("Требуется восстановление".into());
    }
    if root.join(TX).exists() && cmd != "recover" {
        return Err("Сначала подтвердите восстановление прерванной операции".into());
    }
    restore(root, &ctx).await?;
    if cmd == "recover" {
        return Ok(());
    }
    require_root(root)?;
    ctx.check()?;
    if cmd == "reconfigure" {
        return maintenance::reconfigure(&r, &ctx).await;
    }
    if matches!(cmd, "repair" | "manager-setup") {
        if cmd == "manager-setup" {
            if pending(root) || root.join(".smart-launcher-install").exists() {
                return Err("Сначала завершите установку или восстановление ComfyUI".into());
            }
            environment::manager::require_supported(root)?;
        }
        ctx.progress("Проверка ревизии перед восстановлением зависимостей");
        let head = git(root, &["rev-parse", "HEAD"], &ctx).await?;
        cleanup(&root.join(STAGE));
        snapshot(root, &head, &head, &ctx).await?;
        let result = async {
            if cmd == "manager-setup" {
                environment::manager::install(root, &ctx).await?;
            } else {
                environment::manifests(root, r.manager_enabled, &ctx).await?;
                environment::inspect(root, &ctx).await?;
            }
            ctx.check()
        }
        .await;
        finish_transaction(root, result, &ctx).await?;
        if cmd == "manager-setup" {
            (ctx.output)(Event::Attached(r.root, Some(true)));
            return Ok(());
        }
        if root.join(LEGACY).exists() {
            fs::remove_file(root.join(LEGACY)).map_err(err)?;
        }
        return Ok(());
    }
    if root.join(LEGACY).exists() {
        return Err(
            "Незавершённое обновление старой сборки. Выберите «Восстановить зависимости»".into(),
        );
    }
    ctx.progress("Чтение установленной ревизии");
    let head = git(root, &["rev-parse", "HEAD"], &ctx).await?;
    let branch = git(root, &["branch", "--show-current"], &ctx).await?;
    let current = version(root, &head, &branch, &ctx).await?;
    (ctx.output)(Event::Versions(current.clone(), None));
    ctx.progress("Получение доступных ревизий");
    let origin = platform::verified_origin(root, &ctx).await?;
    (ctx.output)(Event::Log("Источник Git".into(), origin));
    let (target, available) = if branch.is_empty() || matches!(cmd, "tag-plan" | "tag-apply") {
        let tag = if matches!(cmd, "tag-plan" | "tag-apply") {
            if !environment::stable_tag(&r.components.tag) {
                return Err("Укажите стабильный тег vX.Y.Z".into());
            }
            r.components.tag.clone()
        } else {
            environment::latest_stable(root, &ctx).await?
        };
        git(root, &["fetch", "--no-tags", "origin", "tag", &tag], &ctx).await?;
        (
            git(root, &["rev-parse", &format!("{tag}^{{commit}}")], &ctx).await?,
            tag,
        )
    } else {
        let upstream = git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"], &ctx).await?;
        let name = upstream
            .strip_prefix("origin/")
            .ok_or("Требуется upstream в origin")?;
        let refspec = format!("refs/heads/{name}:refs/remotes/origin/{name}");
        git(root, &["fetch", "--no-tags", "origin", &refspec], &ctx).await?;
        let target = git(root, &["rev-parse", "@{upstream}"], &ctx).await?;
        let available = version(root, &target, &upstream, &ctx).await?;
        (target, available)
    };
    (ctx.output)(Event::Versions(current.clone(), Some(available.clone())));
    if cmd == "check" {
        if head != target {
            (ctx.output)(Event::Plan(head, target));
        }
        return Ok(());
    }
    if cmd != "tag-plan" && r.revision != format!("{head} {target}") {
        return Err("План изменился. Повторите проверку и подтвердите новую ревизию".into());
    }
    if head == target {
        return Ok(());
    }
    ctx.progress("Проверка рабочего дерева и истории Git");
    worktree::check(root, &ctx).await?;
    if !git(
        root,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            &head,
            &target,
            "--",
            "models",
            "custom_nodes",
            "user",
            "input",
            "output",
            "workflows",
        ],
        &ctx,
    )
    .await?
    .is_empty()
    {
        return Err("Переход затрагивает пользовательские каталоги".into());
    }
    if cmd == "tag-plan" {
        environment::isolated(root, &ctx).await?;
        git(
            root,
            &["cat-file", "-e", &format!("{target}:requirements.txt")],
            &ctx,
        )
        .await?;
        if r.manager_enabled {
            git(
                root,
                &[
                    "cat-file",
                    "-e",
                    &format!("{target}:manager_requirements.txt"),
                ],
                &ctx,
            )
            .await?;
        }
        (ctx.output)(Event::Plan(head, target));
        return Ok(());
    }
    if cmd == "apply" && branch.is_empty() && environment::stable_tag(&current) {
        ctx.progress("Сверка установленного и целевого релизов с origin");
        verify_releases(root, &current, &head, &available, &target, &ctx).await?;
    } else if cmd != "tag-apply" {
        git(root, &["merge-base", "--is-ancestor", &head, &target], &ctx)
            .await
            .map_err(|e| {
                if e == CANCELLED {
                    e
                } else {
                    "История разошлась или недостаточна для безопасного обновления".to_string()
                }
            })?;
    }
    environment::packages::validate(&r.update_packages, &ctx)?;
    cleanup(&root.join(STAGE));
    snapshot(root, &head, &target, &ctx).await?;
    let result = async {
        if cmd == "tag-apply" && !branch.is_empty() {
            fs::write(root.join(TX).join("return-branch"), branch.as_bytes()).map_err(err)?;
        }
        ctx.check()?;
        ctx.activity(Activity {
            can_cancel: false,
            ..Activity::new("Применение подтверждённой ревизии")
        });
        // Finish the Git transition on ordinary cancellation.
        let (_guard, cancel) = tokio::sync::watch::channel(false);
        let critical = Context {
            output: ctx.output.clone(),
            cancel,
        };
        if branch.is_empty() || cmd == "tag-apply" {
            git(
                root,
                &["switch", "--no-overwrite-ignore", "--detach", &target],
                &critical,
            )
            .await?;
        } else {
            git(
                root,
                &["merge", "--ff-only", "--no-overwrite-ignore", &target],
                &critical,
            )
            .await?;
        }
        environment::manifests_from(root, r.manager_enabled, &r.update_packages, &ctx)
            .await
            .map_err(|e| environment::packages::update_error(&r.update_packages, e))?;
        environment::inspect(root, &ctx).await?;
        ctx.check()?;
        version(
            root,
            &target,
            if cmd == "tag-apply" { "" } else { &branch },
            &ctx,
        )
        .await
    }
    .await;
    let installed = finish_transaction(root, result, &ctx).await?;
    (ctx.output)(Event::Versions(installed.clone(), Some(installed)));
    Ok(())
}

impl Module for Updates {
    fn commands(&self) -> &'static [&'static str] {
        &[
            "check",
            "apply",
            "repair",
            "recover",
            "version",
            "tag-plan",
            "tag-apply",
            "reconfigure",
            "manager-setup",
        ]
    }
    fn execute(&self, cmd: &'static str, r: Request, ctx: Context) -> Task {
        Box::pin(execute(cmd, r, ctx))
    }
}

fn remote_commit<'a>(refs: &'a str, reference: &str) -> Option<&'a str> {
    let lookup = |name: &str| {
        refs.lines().find_map(|line| {
            let (oid, path) = line.split_once('\t')?;
            (path == name && sha(oid)).then_some(oid)
        })
    };
    lookup(&format!("{reference}^{{}}")).or_else(|| lookup(reference))
}

// Maintenance releases can be published on separate branches. Only an exact
// pair of published tags may replace ancestry verification for detached HEAD.
async fn verify_releases(
    root: &Path,
    current: &str,
    head: &str,
    next: &str,
    target: &str,
    ctx: &Context,
) -> Result<()> {
    let numbers = |tag: &str| {
        tag.trim_start_matches('v')
            .split('.')
            .map(str::parse::<u32>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(err)
    };
    if !environment::stable_tag(next) || numbers(next)? <= numbers(current)? {
        return Err(format!(
            "Релиз {next} не новее {current}. Для выбора версии используйте переход на тег в «Системе»."
        ));
    }
    let old = format!("refs/tags/{current}");
    let new = format!("refs/tags/{next}");
    let refs = git(
        root,
        &[
            "ls-remote",
            "origin",
            &old,
            &format!("{old}^{{}}"),
            &new,
            &format!("{new}^{{}}"),
        ],
        ctx,
    )
    .await?;
    for (reference, tag, expected) in [(&old, current, head), (&new, next, target)] {
        if remote_commit(&refs, reference) != Some(expected) {
            return Err(format!(
                "Тег {tag} отсутствует в origin или указывает на другую ревизию. Проверьте источник Git и повторите проверку обновлений."
            ));
        }
    }
    Ok(())
}

/// Read the remote reference without acquiring the installation lock or fetching objects.
pub async fn available(root: &Path, ctx: &Context) -> Result<(String, String, String)> {
    let head = git(root, &["rev-parse", "HEAD"], ctx).await?;
    let branch = git(root, &["branch", "--show-current"], ctx).await?;
    let (reference, label) = if branch.is_empty() {
        let tag = environment::latest_stable(root, ctx).await?;
        (format!("refs/tags/{tag}"), tag)
    } else {
        let upstream = git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"], ctx).await?;
        let name = upstream
            .strip_prefix("origin/")
            .ok_or("Требуется upstream в origin")?;
        (format!("refs/heads/{name}"), upstream)
    };
    let peeled = format!("{reference}^{{}}");
    let refs = git(root, &["ls-remote", "origin", &reference, &peeled], ctx).await?;
    let target = remote_commit(&refs, &reference)
        .ok_or("Целевая ревизия не найдена")?
        .to_owned();
    let label = if branch.is_empty() {
        label
    } else {
        format!("{label} · {}", &target[..8])
    };
    Ok((head, target, label))
}
pub async fn installed(root: &Path, ctx: &Context) -> Result<String> {
    let branch = git(root, &["branch", "--show-current"], ctx).await?;
    version(root, "HEAD", &branch, ctx).await
}

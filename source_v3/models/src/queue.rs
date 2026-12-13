use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use launcher_contracts::{Activity, CANCELLED, Context, Event};
use std::{
    fs,
    os::windows::fs::MetadataExt,
    path::{Component, PathBuf},
};
use tokio::sync::{mpsc, watch};
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum State {
    Waiting,
    Active,
    Done,
    Failed(String),
    Cancelled,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub file: Candidate,
    pub folder: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installation: Option<PathBuf>,
    stage: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected_url: Option<String>,
    pub state: State,
}
#[derive(Clone)]
pub enum History {
    Completed,
    Errors,
    Inactive,
}

#[derive(Clone)]
pub enum Command {
    Add(Candidate, PathBuf),
    AddForInstallation(Candidate, PathBuf, PathBuf),
    Remove(u64),
    Clear,
    ClearHistory(History),
    Cancel(u64),
    Retry(u64),
    Tokens(Tokens),
}
#[derive(Clone)]
pub enum Update {
    List(Vec<Job>),
    Progress(u64, Activity),
    Message(String),
}
fn cleanup(job: &Job) {
    if safe_stage(&job.folder, &job.stage).is_err() {
        return;
    }
    for name in ["payload.part", "validator.json", "publish.json"] {
        let _ = std::fs::remove_file(job.stage.join(name));
    }
    let _ = std::fs::remove_dir(&job.stage);
}
pub(super) fn safe_stage(folder: &Path, stage: &Path) -> Result<()> {
    if stage.parent() != Some(folder)
        || folder.canonicalize().ok().as_deref() != Some(folder)
        || fs::symlink_metadata(stage).is_ok_and(|m| m.file_attributes() & 0x400 != 0)
    {
        return Err("Путь временной папки изменился или ведёт за пределы назначения".into());
    }
    for name in ["payload.part", "validator.json", "publish.json"] {
        if fs::symlink_metadata(stage.join(name)).is_ok_and(|m| m.file_attributes() & 0x400 != 0) {
            return Err("Обнаружена внешняя ссылка во временной папке модели".into());
        }
    }
    Ok(())
}
fn protect(job: &mut Job) -> Result<()> {
    if job.state == State::Done {
        job.protected_url = None;
        job.file.url.clear();
        return Ok(());
    }
    if !job.file.url.is_empty() {
        job.protected_url =
            Some(STANDARD.encode(credentials::dpapi(job.file.url.as_bytes().to_vec(), true)?));
        job.file.url.clear();
    }
    Ok(())
}
fn add(
    jobs: &mut Vec<Job>,
    file: Candidate,
    folder: PathBuf,
    installation: Option<PathBuf>,
) -> Result<()> {
    filename(&file.name)?;
    if !folder.is_absolute() {
        return Err("Укажите полный путь назначения".into());
    }
    std::fs::create_dir_all(&folder).map_err(io)?;
    let folder = folder.canonicalize().map_err(io)?;
    if folder.join(&file.name).try_exists().map_err(io)?
        || jobs.iter().any(|j| {
            j.folder == folder
                && j.file.name.eq_ignore_ascii_case(&file.name)
                && matches!(j.state, State::Waiting | State::Active)
        })
    {
        return Err("Файл уже существует или стоит в очереди".into());
    }
    let id = jobs
        .iter()
        .map(|j| j.id)
        .max()
        .unwrap_or(0)
        .checked_add(1)
        .ok_or("Очередь переполнена")?;
    let stage = tempfile::Builder::new()
        .prefix(".smart-model-")
        .tempdir_in(&folder)
        .map_err(io)?;
    let mut job = Job {
        id,
        file,
        folder,
        installation,
        stage: stage.path().to_owned(),
        protected_url: None,
        state: State::Waiting,
    };
    protect(&mut job)?;
    let _ = stage.keep();
    jobs.push(job);
    Ok(())
}
fn edit(jobs: &mut Vec<Job>, cmd: Command) -> Result<Vec<Job>> {
    let mut removed = vec![];
    match cmd {
        Command::Add(file, folder) => add(jobs, file, folder, None)?,
        Command::AddForInstallation(file, folder, root) => {
            let installation = root.canonicalize().unwrap_or(root);
            add(jobs, file, folder, Some(installation))?;
        }
        Command::Clear | Command::ClearHistory(_) | Command::Remove(_) => jobs.retain(|j| {
            let remove = j.state != State::Active
                && match cmd {
                    Command::Clear => j.state == State::Waiting,
                    Command::ClearHistory(History::Completed) => j.state == State::Done,
                    Command::ClearHistory(History::Errors) => {
                        matches!(j.state, State::Failed(_) | State::Cancelled)
                    }
                    Command::ClearHistory(History::Inactive) => true,
                    Command::Remove(id) => j.id == id,
                    _ => false,
                };
            if remove {
                removed.push(j.clone())
            }
            !remove
        }),
        Command::Retry(id) => {
            if let Some(j) = jobs
                .iter_mut()
                .find(|j| j.id == id && matches!(j.state, State::Failed(_) | State::Cancelled))
            {
                j.state = State::Waiting
            }
        }
        _ => {}
    }
    Ok(removed)
}
fn normal_relative(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn restore_paths(jobs: &mut [Job], profile: &Path) -> Result<bool> {
    let local = profile.parent().and_then(|p| p.canonicalize().ok());
    let legacy_local = fs::read(profile.join("settings.json"))
        .ok()
        .and_then(|buf| serde_json::from_slice::<serde_json::Value>(&buf).ok())
        .is_some_and(|s| s["root"] == ".");
    let mut ids = std::collections::HashSet::new();
    let mut migrated = false;
    for j in jobs {
        if !ids.insert(j.id) {
            return Err("Повторяющийся идентификатор очереди".into());
        }
        filename(&j.file.name)?;
        let stage_name = j
            .stage
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| s.starts_with(".smart-model-"))
            .ok_or("Неверное имя временной папки")?
            .to_owned();
        if j.stage != j.folder.join(&stage_name) {
            return Err("Неверный путь временной папки".into());
        }
        if j.installation.as_deref() == Some(Path::new(".")) {
            let root = local
                .as_ref()
                .ok_or("Недоступен корень переносимой установки")?;
            if !normal_relative(&j.folder) {
                return Err("Недопустимый относительный путь модели".into());
            }
            j.folder = root.join(&j.folder);
            j.stage = j.folder.join(&stage_name);
            j.installation = Some(root.clone());
        } else if let Some((root, old)) =
            local
                .as_ref()
                .zip(j.installation.as_ref())
                .filter(|(root, old)| {
                    legacy_local && j.state != State::Done && *root != *old && old.is_absolute()
                })
            && let Ok(relative) = j.folder.strip_prefix(old)
            && normal_relative(relative)
        {
            let moved = root.join(relative);
            let stage = moved.join(&stage_name);
            // Legacy records contain no portable flag. Require the exact staging directory to
            // be present at the new location before moving a still recoverable job.
            if stage.is_dir() && safe_stage(&moved, &stage).is_ok() {
                j.folder = moved;
                j.stage = stage;
                j.installation = Some(root.clone());
                migrated = true;
            } else if moved.is_dir() && matches!(j.state, State::Waiting | State::Active) {
                j.state = State::Failed("Два возможных каталога после переноса. Проверьте показанный путь перед повтором".into());
                migrated = true;
            }
        }
        if !j.folder.is_absolute() {
            return Err("Недопустимый каталог в очереди".into());
        }
        if j.state == State::Active {
            j.state = State::Waiting;
        }
    }
    Ok(migrated)
}

fn save_queue(path: &Path, jobs: &[Job]) -> Result<()> {
    let local = path
        .parent()
        .and_then(Path::parent)
        .and_then(|p| p.canonicalize().ok());
    let mut stored = jobs.to_vec();
    if let Some(local) = local.as_ref() {
        for job in &mut stored {
            if job.installation.as_ref() == Some(local)
                && let (Ok(folder), Ok(stage)) = (
                    job.folder.strip_prefix(local),
                    job.stage.strip_prefix(local),
                )
                && normal_relative(folder)
                && normal_relative(stage)
            {
                job.folder = folder.to_owned();
                job.stage = stage.to_owned();
                job.installation = Some(PathBuf::from("."));
            }
        }
    }
    save(path, &stored)
}

fn open_queue(profile: &Path, path: &Path, notify: &impl Fn(Update)) -> Result<Vec<Job>> {
    let previous = profile.join("model-queue.previous.json");
    let read = |file: &Path| -> Result<Option<(Vec<Job>, bool)>> {
        let input = match fs::File::open(file) {
            Ok(input) => input,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(e)),
        };
        let mut jobs: Vec<Job> = serde_json::from_reader(std::io::BufReader::new(input))
            .map_err(|_| "Повреждён файл очереди моделей")?;
        let migrated = restore_paths(&mut jobs, profile)?;
        Ok(Some((jobs, migrated)))
    };
    let (mut jobs, mut rewrite) = match read(path) {
        Ok(Some(queue)) => queue,
        primary => {
            let recovered = read(&previous).ok().flatten();
            if primary.is_err() {
                // Preserve the original bytes without exposing legacy signed URLs in a backup.
                let bytes = credentials::dpapi(fs::read(path).map_err(io)?, true)?;
                let mut quarantine = tempfile::Builder::new()
                    .prefix("model-queue-damaged-")
                    .suffix(".dpapi")
                    .tempfile_in(profile)
                    .map_err(io)?;
                use std::io::Write;
                quarantine.write_all(&bytes).map_err(io)?;
                quarantine.as_file().sync_all().map_err(io)?;
                quarantine.keep().map_err(io)?;
                notify(Update::Message(if recovered.is_some() {
                    "Очередь восстановлена из резервной копии. Исходный файл сохранён в профиле в зашифрованном виде".into()
                } else {
                    "Создана новая очередь. Исходный файл сохранён в профиле в зашифрованном виде, частичные загрузки оставлены на месте".into()
                }));
            }
            let rewrite = primary.is_err() || recovered.is_some();
            (recovered.map_or_else(Vec::new, |(jobs, _)| jobs), rewrite)
        }
    };
    for job in &mut jobs {
        rewrite |= !job.file.url.is_empty();
        protect(job)?;
    }
    if rewrite {
        save_queue(path, &jobs)?;
    }
    if rewrite || (path.exists() && !previous.exists()) {
        let _ = save_queue(&previous, &jobs);
    }
    Ok(jobs)
}

pub fn start(
    profile: PathBuf,
    c: Client,
    mut tokens: Tokens,
    notify: impl Fn(Update) + Send + Sync + 'static,
) -> Result<mpsc::UnboundedSender<Command>> {
    let path = profile.join("model-queue.json");
    let notify = std::sync::Arc::new(notify);
    let (send, mut input) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut warned = false;
        let mut jobs = loop {
            let profile = profile.clone();
            let path = path.clone();
            let events = notify.clone();
            let opened =
                tokio::task::spawn_blocking(move || open_queue(&profile, &path, &*events)).await;
            match opened {
                Ok(Ok(jobs)) => break jobs,
                Ok(Err(e)) => {
                    if !warned {
                        notify(Update::Message(format!(
                            "Очередь недоступна, попытки восстановления продолжаются: {e}"
                        )));
                        warned = true;
                    }
                }
                Err(_) => {
                    notify(Update::Message("Не удалось прочитать очередь".into()));
                    return;
                }
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(3)) => (),
                command = input.recv() => match command {
                    None => return,
                    Some(Command::Tokens(next)) => tokens = next,
                    Some(_) => notify(Update::Message("Очередь пока недоступна. Повторите после восстановления".into())),
                },
            }
        };
        if warned {
            notify(Update::Message("Запись очереди восстановлена".into()));
        }
        let previous = profile.join("model-queue.previous.json");
        let persist = move |jobs: &[Job]| -> Result<()> {
            save_queue(&path, jobs)?;
            // The primary is already committed. A failed backup must not undo the operation.
            let _ = save_queue(&previous, jobs);
            Ok(())
        };
        let mut active: Option<(
            u64,
            watch::Sender<bool>,
            tokio::task::JoinHandle<Result<()>>,
        )> = None;
        let mut dirty = false;
        let mut publish = true;
        let mut retry_at = tokio::time::Instant::now();
        let mut pending_cleanup = None;
        loop {
            if dirty && tokio::time::Instant::now() >= retry_at {
                match persist(&jobs) {
                    Ok(()) => {
                        dirty = false;
                        if let Some(job) = pending_cleanup.take() {
                            cleanup(&job);
                        }
                    }
                    Err(_) => retry_at = tokio::time::Instant::now() + Duration::from_secs(3),
                }
            }
            if active.is_none() && !dirty && tokio::time::Instant::now() >= retry_at {
                if let Some(j) = jobs.iter_mut().find(|j| j.state == State::Waiting) {
                    j.state = State::Active;
                    let mut j = j.clone();
                    let events = notify.clone();
                    let (cancel, rx) = watch::channel(false);
                    let c = c.clone();
                    let t = tokens.clone();
                    if let Err(e) = persist(&jobs) {
                        jobs.iter_mut().find(|job| job.id == j.id).unwrap().state = State::Waiting;
                        notify(Update::Message(format!(
                            "Очередь ожидает восстановления записи: {e}"
                        )));
                        retry_at = tokio::time::Instant::now() + Duration::from_secs(3);
                    } else {
                        publish = true;
                        active = Some((
                            j.id,
                            cancel,
                            tokio::spawn(async move {
                                let id = j.id;
                                let ctx = Context {
                                    cancel: rx,
                                    output: std::sync::Arc::new(move |e| {
                                        if let Event::Progress(a) = e {
                                            events(Update::Progress(id, a))
                                        }
                                    }),
                                };
                                let encrypted = j
                                    .protected_url
                                    .as_deref()
                                    .ok_or("Ссылка модели отсутствует")?;
                                let bytes = STANDARD
                                    .decode(encrypted)
                                    .map_err(|_| "Повреждена ссылка модели")?;
                                j.file.url = String::from_utf8(credentials::dpapi(bytes, false)?)
                                    .map_err(|_| "Повреждена ссылка модели")?;
                                transfer::download(&c, &t, &j.file, &j.folder, &j.stage, ctx).await
                            }),
                        ));
                    }
                }
            }
            if publish {
                notify(Update::List(jobs.clone()));
                publish = false;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(retry_at), if dirty || active.is_none()
                    && jobs.iter().any(|j| j.state == State::Waiting) => {}
                result = async { (&mut active.as_mut().unwrap().2).await }, if active.is_some() => {
                    let (id, _, _) = active.take().unwrap();
                    let index = jobs.iter().position(|job| job.id == id).unwrap();
                    jobs[index].state = match result.unwrap_or_else(|_| Err("Сбой задачи загрузки".into())) {
                        Ok(()) => State::Done,
                        Err(e) if e == CANCELLED => State::Cancelled,
                        Err(e) => State::Failed(e),
                    };
                    if jobs[index].state == State::Done {
                        jobs[index].protected_url = None;
                    }
                    publish = true;
                    if let Err(e) = persist(&jobs) {
                        notify(Update::Message(format!("Очередь ожидает восстановления записи: {e}")));
                        dirty = true;
                        if jobs[index].state == State::Done {
                            pending_cleanup = Some(jobs[index].clone());
                        }
                        retry_at = tokio::time::Instant::now() + Duration::from_secs(3);
                    } else if jobs[index].state == State::Done {
                        cleanup(&jobs[index]);
                    }
                }
                cmd = input.recv() => match cmd {
                    None => break,
                    Some(Command::Tokens(t)) => tokens = t,
                    Some(Command::Cancel(id)) => {
                        if let Some((active_id, cancel, _)) = &active && id == *active_id {
                            let _ = cancel.send(true);
                        }
                    }
                    Some(cmd) => {
                        match persist_edit(&persist, &mut jobs, cmd) {
                            Ok(()) => {
                                dirty = false;
                                if let Some(job) = pending_cleanup.take() {
                                    cleanup(&job);
                                }
                                publish = true;
                            }
                            Err(e) => notify(Update::Message(e)),
                        }
                    }
                }
            }
        }
        if let Some((_, cancel, task)) = active {
            let _ = cancel.send(true);
            let _ = task.await;
        }
    });
    Ok(send)
}
fn persist_edit(
    persist: &impl Fn(&[Job]) -> Result<()>,
    jobs: &mut Vec<Job>,
    cmd: Command,
) -> Result<()> {
    let mut next = jobs.clone();
    let removed = edit(&mut next, cmd)?;
    if let Err(e) = persist(&next) {
        for job in next.iter().skip(jobs.len()) {
            cleanup(job);
        }
        return Err(e);
    }
    *jobs = next;
    for job in removed {
        cleanup(&job);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate() -> Candidate {
        Candidate {
            name: "model.bin".into(),
            label: "fixture".into(),
            url: "https://example.test/model.bin?token=test-secret".into(),
            bytes: None,
            sha256: None,
            category: None,
        }
    }

    #[test]
    fn legacy_queue_moves_partial_and_new_queue_persists_portable_paths() {
        let container = tempfile::tempdir().unwrap();
        let old = container.path().join("old");
        let new = container.path().join("new");
        let profile = old.join(".smart-launcher-v3");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("settings.json"), r#"{"root":"."}"#).unwrap();
        let mut jobs = vec![];
        add(
            &mut jobs,
            candidate(),
            old.join("models"),
            Some(old.canonicalize().unwrap()),
        )
        .unwrap();
        jobs[0].state = State::Active;
        fs::write(jobs[0].stage.join("payload.part"), b"partial").unwrap();
        jobs[0].file.url = candidate().url;
        jobs[0].protected_url = None;
        save(&profile.join("model-queue.json"), &jobs).unwrap();
        fs::rename(old, &new).unwrap();
        let profile = new.join(".smart-launcher-v3");
        let path = profile.join("model-queue.json");
        let jobs = open_queue(&profile, &path, &|_| {}).unwrap();
        assert!(jobs[0].state == State::Waiting);
        assert_eq!(
            fs::read(jobs[0].stage.join("payload.part")).unwrap(),
            b"partial"
        );
        let stored = fs::read_to_string(&path).unwrap();
        assert!(!stored.contains("test-secret"));
        let stored: Vec<Job> = serde_json::from_str(&stored).unwrap();
        assert_eq!(stored[0].installation.as_deref(), Some(Path::new(".")));
        assert_eq!(stored[0].folder, Path::new("models"));
    }

    #[test]
    fn corrupt_primary_recovers_copy_or_starts_empty_and_preserves_input() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("model-queue.json");
        let previous = dir.path().join("model-queue.previous.json");
        let mut jobs = vec![];
        add(&mut jobs, candidate(), dir.path().join("models"), None).unwrap();
        save(&previous, &jobs).unwrap();
        for expected in [1, 0] {
            fs::write(&path, "[test-secret").unwrap();
            let result = open_queue(dir.path(), &path, &|_| {}).unwrap();
            assert_eq!(result.len(), expected);
            assert!(fs::read_dir(dir.path()).unwrap().any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("model-queue-damaged-")
            }));
            fs::remove_file(&previous).unwrap();
        }
    }
}

use super::*;
use models::{
    CATEGORIES, Candidate, Tokens,
    queue::{Command, History, State, Update},
};
use slint::{ModelRc, SharedString, VecModel};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
};

fn list<T: 'static + Clone>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}
fn display_path(path: &Path) -> PathBuf {
    let mut parts = path.components();
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return path.into();
    };
    match prefix.kind() {
        Prefix::VerbatimDisk(_) | Prefix::VerbatimUNC(_, _) => {
            let value = path.to_string_lossy();
            if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
                PathBuf::from(format!(r"\\{unc}"))
            } else {
                PathBuf::from(value.strip_prefix(r"\\?\").unwrap_or(&value))
            }
        }
        _ => path.into(),
    }
}

fn relative_folder(root: &Path, folder: &Path) -> PathBuf {
    if !root.is_absolute() || !folder.is_absolute() {
        return folder.into();
    }
    let common = root
        .components()
        .zip(folder.components())
        .take_while(|(a, b)| a.as_os_str().eq_ignore_ascii_case(b.as_os_str()))
        .count();
    // Different drive letters and UNC shares have no relative path.
    if common < 2 {
        return folder.into();
    }
    let mut path = PathBuf::new();
    for _ in root.components().skip(common) {
        path.push("..");
    }
    path.extend(folder.components().skip(common));
    if path.as_os_str().is_empty() {
        path.push(".");
    }
    path
}
fn suggest(ui: &Dashboard, files: &[Candidate]) {
    if let Some(file) = files.get(ui.get_file_index() as usize) {
        let index = file
            .category
            .as_deref()
            .and_then(|cat| CATEGORIES.iter().position(|(_, p)| *p == cat))
            .unwrap_or(0);
        ui.set_category_index(index as i32);
    }
}
pub fn bind(ui: &Dashboard, dir: &Path, log: Rc<RefCell<Journal>>) -> Result<slint::Timer> {
    let token_path = dir.join("model-tokens.json");
    let tokens = Rc::new(RefCell::new(Tokens::read(&token_path).unwrap_or_else(
        |e| {
            ui.set_model_message(e.into());
            Tokens::default()
        },
    )));
    ui.set_categories(list(
        CATEGORIES
            .iter()
            .map(|(name, _)| SharedString::from(*name))
            .collect(),
    ));
    ui.set_category_index(0);
    ui.set_category_folders(list(
        CATEGORIES
            .iter()
            .map(|(_, folder)| SharedString::from(*folder))
            .collect(),
    ));
    let client = models::client()?;
    let (updates, events) = mpsc::channel();
    let queue = models::queue::start(
        dir.into(),
        client.clone(),
        tokens.borrow().clone(),
        move |event| {
            let _ = updates.send(event);
        },
    )?;
    let files = Rc::new(RefCell::new(Vec::<Candidate>::new()));
    let (send, resolved) = mpsc::channel();
    let window = ui.as_weak();
    let choices = files.clone();
    let tokens_dialog = RefCell::new(None::<TokensDialog>);
    ui.on_model_action(move |cmd, id| {
        let Some(ui) = window.upgrade() else { return };
        let result = (|| -> Result<()> {
            let cmd = match cmd.as_str() {
                "resolve" => {
                    ui.set_resolving(true);
                    ui.set_validation_message("".into());
                    let link = ui.get_model_link().to_string();
                    let tokens = tokens.borrow().clone();
                    let client = client.clone();
                    let send = send.clone();
                    tokio::spawn(async move {
                        let _ = send.send(models::resolve(&client, &link, &tokens).await);
                    });
                    return Ok(());
                }
                "open-tokens" => {
                    if let Some(dialog) = tokens_dialog.borrow().as_ref()
                        && dialog.window().is_visible()
                    {
                        return Ok(());
                    }
                    let dialog = TokensDialog::new().map_err(err)?;
                    dialog.set_civitai(tokens.borrow().civitai.as_str().into());
                    dialog.set_huggingface(tokens.borrow().huggingface.as_str().into());
                    let path = token_path.clone();
                    let tokens = tokens.clone();
                    let sender = queue.clone();
                    let weak = dialog.as_weak();
                    dialog.on_save(move || {
                        let Some(dialog) = weak.upgrade() else { return };
                        let new = Tokens {
                            civitai: dialog.get_civitai().trim().into(),
                            huggingface: dialog.get_huggingface().trim().into(),
                        };
                        if let Err(e) = new.write(&path) {
                            dialog.set_message(e.into());
                            return;
                        }
                        *tokens.borrow_mut() = new.clone();
                        let _ = sender.send(Command::Tokens(new));
                        dialog.set_civitai("".into());
                        dialog.set_huggingface("".into());
                        let _ = dialog.hide();
                    });
                    let weak = dialog.as_weak();
                    dialog.on_cancel(move || {
                        if let Some(dialog) = weak.upgrade() {
                            dialog.set_civitai("".into());
                            dialog.set_huggingface("".into());
                            let _ = dialog.hide();
                        }
                    });
                    let weak = dialog.as_weak();
                    dialog.window().on_close_requested(move || {
                        if let Some(dialog) = weak.upgrade() {
                            dialog.set_civitai("".into());
                            dialog.set_huggingface("".into());
                        }
                        slint::CloseRequestResponse::HideWindow
                    });
                    geometry::show_child(&dialog, ui.window())?;
                    *tokens_dialog.borrow_mut() = Some(dialog);
                    return Ok(());
                }
                "folder" => {
                    if let Some(folder) = folder::choose(ui.window()) {
                        ui.set_custom_folder(folder.into())
                    }
                    return Ok(());
                }
                "suggest" => {
                    suggest(&ui, &choices.borrow());
                    return Ok(());
                }
                "add" => {
                    let mut file = choices
                        .borrow()
                        .get(ui.get_file_index() as usize)
                        .ok_or("Выберите файл")?
                        .clone();
                    let root = PathBuf::from(ui.get_folder().trim());
                    platform::require_root(&root)?;
                    let folder = models::destination(
                        &root,
                        ui.get_category_index() as usize,
                        Path::new(ui.get_custom_folder().as_str()),
                    )?;
                    file.category = CATEGORIES
                        .get(ui.get_category_index() as usize)
                        .map(|(_, folder)| (*folder).to_owned());
                    ui.set_model_message("".into());
                    Command::AddForInstallation(file, folder, root)
                }
                "clear" => Command::Clear,
                "clear-done" => Command::ClearHistory(History::Completed),
                "clear-errors" => Command::ClearHistory(History::Errors),
                "clear-inactive" => Command::ClearHistory(History::Inactive),
                action => {
                    let id = id.parse().map_err(|_| "Выберите задачу")?;
                    match action {
                        "Отменить" => Command::Cancel(id),
                        "Убрать" => Command::Remove(id),
                        "Повторить" => Command::Retry(id),
                        _ => return Ok(()),
                    }
                }
            };
            queue.send(cmd).map_err(|_| "Очередь недоступна".into())
        })();
        if let Err(e) = result {
            ui.set_model_message(e.into())
        }
    });
    let window = ui.as_weak();
    ui.on_reveal_file(move |path| {
        if let Err(e) = folder::reveal(Path::new(path.as_str()))
            && let Some(ui) = window.upgrade()
        {
            ui.set_model_message(e.into());
        }
    });
    let window = ui.as_weak();
    ui.on_open_destination(move |path| {
        let path = Path::new(path.as_str());
        if !path.is_dir() {
            if let Some(ui) = window.upgrade() {
                ui.set_model_message("Папка назначения недоступна".into());
            }
        } else if let Err(e) = std::process::Command::new("explorer.exe").arg(path).spawn()
            && let Some(ui) = window.upgrade()
        {
            ui.set_model_message(format!("Не удалось открыть папку: {e}").into());
        }
    });
    let root = PathBuf::from(ui.get_folder().trim());
    let legacy_root = display_path(&root.canonicalize().unwrap_or(root));
    let window = ui.as_weak();
    let timer = slint::Timer::default();
    let mut previous: std::collections::HashMap<u64, State> = Default::default();
    let mut jobs = Vec::<models::queue::Job>::new();
    let mut view_state = None;
    let mut active_progress = None::<(u64, Activity)>;
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(100),
        move || {
            let Some(ui) = window.upgrade() else { return };
            for result in resolved.try_iter() {
                ui.set_resolving(false);
                match result {
                    Ok(items) => {
                        ui.set_model_files(list(
                            items
                                .iter()
                                .map(|f| {
                                    format!(
                                        "{} · {}",
                                        f.label,
                                        f.bytes
                                            .map(model_size)
                                            .unwrap_or_else(|| "размер неизвестен".into())
                                    )
                                    .into()
                                })
                                .collect(),
                        ));
                        *files.borrow_mut() = items;
                        ui.set_file_index(0);
                        suggest(&ui, &files.borrow());
                        ui.set_model_message("".into());
                    }
                    Err(e) => {
                        files.borrow_mut().clear();
                        ui.set_model_files(Default::default());
                        journal(&mut log.borrow_mut(), "Модели", &format!("Ошибка · {e}"));
                        ui.set_validation_message(e.into())
                    }
                }
            }
            let mut list_changed = false;
            let mut progress_changed = false;
            for event in events.try_iter() {
                match event {
                    Update::Progress(id, activity) => {
                        active_progress = Some((id, activity));
                        progress_changed = true;
                    }
                    Update::Message(e) => {
                        journal(&mut log.borrow_mut(), "Модели", &format!("Ошибка · {e}"));
                        ui.set_model_message(e.into())
                    }
                    Update::List(next) => {
                        ui.set_queue_ready(true);
                        for job in &next {
                            if previous
                                .get(&job.id)
                                .is_some_and(|state| *state != job.state)
                            {
                                journal(
                                    &mut log.borrow_mut(),
                                    "Модели",
                                    &format!("{} · {}", job.file.name, state_text(&job.state).0),
                                );
                            }
                        }
                        previous = next.iter().map(|job| (job.id, job.state.clone())).collect();
                        jobs = next;
                        list_changed = true;
                    }
                }
            }
            if list_changed || progress_changed {
                let activity = active_progress.as_ref().and_then(|(id, activity)| {
                    (previous.get(id) == Some(&State::Active)).then_some(activity)
                });
                if let Some(activity) = activity {
                    ui.set_download_progress(
                        format!("{} · {}", activity.stage, indicators(activity)).into(),
                    );
                    ui.set_download_fraction(
                        activity
                            .measurement
                            .as_ref()
                            .and_then(Measurement::fraction)
                            .unwrap_or(-1.),
                    );
                } else {
                    ui.set_download_progress("".into());
                    ui.set_download_fraction(-1.);
                    active_progress = None;
                }
            }
            let view = (ui.get_download_filter(), ui.get_newest_first());
            if list_changed || view_state != Some(view) {
                let mut rows = jobs
                    .iter()
                    .filter(|j| matches_filter(view.0, &j.state))
                    .map(|job| download_row(job, &legacy_root))
                    .collect::<Vec<_>>();
                if view.1 {
                    rows.reverse();
                }
                ui.set_downloads(list(rows));
                view_state = Some(view);
            }
        },
    );
    Ok(timer)
}

fn state_text(state: &State) -> (String, &'static str) {
    let (label, action) = match state {
        State::Waiting => ("Ожидает", ""),
        State::Active => ("Загружается", "Отменить"),
        State::Done => ("Готово", ""),
        State::Cancelled => ("Отменено", "Повторить"),
        State::Failed(e) => return (format!("Ошибка · {e}"), "Повторить"),
    };
    (label.into(), action)
}

fn matches_filter(filter: i32, state: &State) -> bool {
    match filter {
        1 => *state == State::Active,
        2 => *state == State::Waiting,
        3 => *state == State::Done,
        4 => matches!(state, State::Failed(_) | State::Cancelled),
        _ => true,
    }
}

fn download_row(job: &models::queue::Job, legacy_root: &Path) -> DownloadRow {
    let folder = display_path(&job.folder);
    let base = job.installation.as_deref().map(display_path);
    let relative = relative_folder(base.as_deref().unwrap_or(legacy_root), &folder);
    let (state, action) = state_text(&job.state);
    let category = job
        .file
        .category
        .as_deref()
        .or_else(|| folder.file_name().and_then(|name| name.to_str()));
    let category = CATEGORIES
        .iter()
        .find(|(_, key)| Some(*key) == category)
        .map_or("Другая папка", |(name, _)| *name);
    DownloadRow {
        id: job.id.to_string().into(),
        title: job.file.name.as_str().into(),
        state: state.into(),
        action: action.into(),
        category: category.into(),
        size: job
            .file
            .bytes
            .map(model_size)
            .unwrap_or_else(|| "Размер неизвестен".into())
            .into(),
        directory: relative.to_string_lossy().as_ref().into(),
        absolute_directory: folder.to_string_lossy().as_ref().into(),
        file_path: folder
            .join(&job.file.name)
            .to_string_lossy()
            .as_ref()
            .into(),
        completed: job.state == State::Done,
        active: job.state == State::Active,
        failed: matches!(job.state, State::Failed(_) | State::Cancelled),
    }
}

fn model_size(size: u64) -> String {
    let (value, unit) = if size >= 1_000_000_000 {
        (size as f64 / 1_000_000_000., "ГБ")
    } else {
        (size as f64 / 1_000_000., "МБ")
    };
    if size != 0 && value < 0.01 {
        return "< 0,01 МБ".into();
    }
    let digits = if value < 1. { 2 } else { 1 };
    format!("{value:.digits$} {unit}").replace('.', ",")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn model_size_uses_decimal_units_and_keeps_small_files_distinguishable() {
        assert_eq!(model_size(6), "< 0,01 МБ");
        assert_eq!(model_size(520_000), "0,52 МБ");
        assert_eq!(model_size(125_000_000), "125,0 МБ");
        assert_eq!(model_size(1_260_000_000), "1,3 ГБ");
    }
    #[test]
    fn queue_paths_are_relative_when_the_volume_is_shared() {
        let cases = [
            (r"C:\Comfy", r"\\?\C:\Comfy\models\loras", r"models\loras"),
            (r"C:\Comfy", r"C:\Shared Models", r"..\Shared Models"),
            (r"C:\Comfy", r"c:\comfy", "."),
            (r"C:\Comfy", r"\\?\D:\Shared", r"D:\Shared"),
            (
                r"\\?\UNC\host\share\Comfy",
                r"\\host\share\Comfy\models",
                "models",
            ),
            (
                r"\\host\share\Comfy",
                r"\\?\UNC\host\other\Models",
                r"\\host\other\Models",
            ),
        ];
        for (root, folder, expected) in cases {
            assert_eq!(
                relative_folder(&display_path(root.as_ref()), &display_path(folder.as_ref())),
                Path::new(expected)
            );
        }
    }
}

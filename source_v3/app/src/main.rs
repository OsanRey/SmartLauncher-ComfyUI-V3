#![windows_subsystem = "windows"]
use launcher_contracts::*;
use launcher_core::Kernel;
use platform::{Settings, err};
use slint::ComponentHandle;
mod console;
mod folder;
mod geometry;
mod model_ui;
mod preferences;
mod setup;
mod system;
mod typography;
use console::ConsoleBuffer;
use std::{
    cell::RefCell,
    fs::{File, OpenOptions},
    io::Write,
    os::windows::fs::OpenOptionsExt,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
slint::slint! {
    #[edition = "1.19"]
    export { Dashboard, DownloadRow, DetailRow } from "window.slint";
    export { Theme } from "theme.slint";
    export { Configuration } from "configuration.slint";
    export { TokensDialog, ServiceDialog } from "dialogs.slint";
}

fn fields(ui: &Dashboard) -> Result<Settings> {
    let port = ui
        .get_port()
        .parse::<u16>()
        .ok()
        .filter(|v| *v != 0)
        .ok_or("Порт должен быть от 1 до 65535")?;
    let args = preferences::parse_arguments(ui.get_arguments().as_str())?;
    server::validate_connection(port, &args)?;
    Ok(Settings {
        root: ui.get_folder().trim().into(),
        port,
        args,
        cuda: ui.get_cuda(),
        manager_enabled: ui.get_manager_enabled(),
        auto_check: ui.get_auto_check(),
        auto_browser: ui.get_auto_browser(),
        lan: ui.get_lan(),
    })
}
fn label(cmd: &str) -> &str {
    match cmd {
        "install" | "install-with-tools" | "install-with-mirror" | "install-with-wheels" => {
            "Установка"
        }
        "components" | "git-component" => "Компоненты",
        "connect" => "Подключение",
        "manager-check" => "Проверка Manager",
        "manager-setup" => "Подключение Manager",
        "detect" => "Обнаружение компонентов",
        "start" => "Сервер",
        "check" | "tag-plan" => "Проверка обновлений",
        "diagnose" => "Диагностика",
        "reconfigure" => "Замена компонентов",
        "tag-apply" => "Смена версии ComfyUI",
        "apply" => "Обновление",
        "repair" | "recover" => "Восстановление",
        _ => "Лаунчер",
    }
}
fn journal(log: &mut Journal, source: &str, msg: &str) {
    let source = platform::redact(source);
    let msg = platform::redact(msg);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let line = format!("[{t}] {source} · {msg}");
    if let Some(file) = &mut log.file {
        let _ = writeln!(file, "{line}");
    }
    for (index, line) in msg.lines().enumerate() {
        log.push(ConsoleLine {
            text: if index == 0 {
                format!("[Лаунчер · {source}] {line}")
            } else {
                format!("[Лаунчер] {line}")
            },
            replace_id: None,
        });
    }
}
#[derive(Default)]
struct Journal {
    file: Option<File>,
    console: ConsoleBuffer,
    removed: usize,
    changed: bool,
}
impl Journal {
    fn push(&mut self, line: ConsoleLine) {
        self.removed += self.console.push(line);
        self.changed = true;
    }
    fn flush(&mut self, ui: &Dashboard) {
        if std::mem::take(&mut self.changed) {
            let theme = ui.global::<Theme>();
            ui.invoke_update_console(
                self.console.render().into(),
                self.console
                    .styled(theme.get_error(), theme.get_warning(), theme.get_accent()),
                std::mem::take(&mut self.removed) as i32,
            );
        }
    }
}
struct Inbox {
    control: Vec<Event>,
    console: ConsoleBuffer,
}
fn bytes(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{:.1} МиБ", n as f64 / 1_048_576.0)
    } else if n >= 1024 {
        format!("{:.1} КиБ", n as f64 / 1024.0)
    } else {
        format!("{n} Б")
    }
}
fn indicators(activity: &Activity) -> String {
    let mut parts = Vec::new();
    if let Some(detail) = &activity.detail {
        parts.push(detail.clone());
    }
    if let Some(measurement) = &activity.measurement {
        if let Some(percent) = measurement.percent() {
            parts.push(format!("{percent} %"));
        }
        if let Measurement::Bytes {
            done,
            total,
            per_second,
        } = *measurement
        {
            let size = bytes(done);
            parts.push(total.map_or_else(
                || size.clone(),
                |total| format!("{size} / {}", bytes(total)),
            ));
            if let Some(speed) = per_second.filter(|n| *n > 0) {
                parts.push(format!("{}/с", bytes(speed)));
            }
            if let Some(seconds) = measurement.remaining_seconds().filter(|n| *n > 0) {
                parts.push(if seconds >= 60 {
                    format!("осталось ~{} мин {} с", seconds / 60, seconds % 60)
                } else {
                    format!("осталось ~{seconds} с")
                });
            }
        }
    } else if activity.detail.is_none() {
        match activity.state {
            ActivityState::Waiting => parts.push("Ожидание ответа".into()),
            ActivityState::Retrying => parts.push("Повторная попытка".into()),
            _ => {}
        }
    }
    parts.join(" · ")
}
fn display_activity(ui: &Dashboard, activity: &Activity) {
    let fraction = activity
        .measurement
        .as_ref()
        .and_then(Measurement::fraction);
    ui.set_fraction(fraction.unwrap_or(-1.0));
    ui.set_status(activity.stage.as_str().into());
    ui.set_details(indicators(activity).into());
    ui.set_can_cancel(activity.can_cancel);
}
fn set_idle(ui: &Dashboard) {
    ui.set_operation("".into());
    ui.set_details("".into());
    ui.set_fraction(-1.0);
    ui.set_cancel_pending(false);
    ui.set_can_cancel(false);
}
fn status_start(ui: &Dashboard, cmd: &str) {
    set_idle(ui);
    ui.set_tone(0);
    ui.set_busy(true);
    ui.set_operation(label(cmd).into());
    ui.set_status("Подготовка".into());
}
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    typography::initialize()?;
    slint::BackendSelector::new()
        .with_winit_window_attributes_hook(|attributes| {
            // Winit initializes the platform accent while creating each native window.
            // Apply the application's palette on the next event-loop turn.
            let _ = slint::invoke_from_event_loop(|| {
                if let Ok(context) = slint::private_unstable_api::ensure_context() {
                    context.set_accent_color(slint::Color::from_rgb_u8(170, 165, 245));
                }
            });
            attributes.with_theme(Some(slint::winit_030::winit::window::Theme::Dark))
        })
        .select()?;
    let dir = platform::config_dir()?;
    let ui = Dashboard::new()?;
    if let Err(e) = std::fs::create_dir_all(&dir) {
        ui.set_busy(true);
        ui.set_status(format!("Папка рядом с EXE недоступна для записи: {e}").into());
        ui.run()?;
        return Ok(());
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(dir.join("session.lock"));
    if lock.is_err() {
        ui.set_busy(true);
        ui.set_status("Профиль занят другим экземпляром или недоступен для записи".into());
        ui.run()?;
        return Ok(());
    }
    let path = dir.join("events.log");
    if path.metadata().is_ok_and(|m| m.len() > 2_000_000) {
        let _ = std::fs::rename(&path, dir.join("events.previous.log"));
    }
    let log = Rc::new(RefCell::new(Journal {
        file: OpenOptions::new().append(true).create(true).open(path).ok(),
        ..Default::default()
    }));
    let settings = Settings::load(&dir).unwrap_or_else(|e| {
        journal(&mut log.borrow_mut(), "Настройки", &e);
        ui.set_status("Не удалось прочитать настройки · см. консоль".into());
        Settings::default()
    });
    if let Err(e) = settings.migrate_arguments(&dir) {
        journal(&mut log.borrow_mut(), "Настройки", &e);
    }
    let default_root = std::env::current_exe()?
        .parent()
        .ok_or("Не определена папка EXE")?
        .to_owned();
    let neighboring = settings.root.as_os_str().is_empty();
    let root = if neighboring {
        default_root
    } else {
        settings.root.clone()
    };
    ui.set_folder(root.to_string_lossy().as_ref().into());
    ui.set_port(settings.port.to_string().into());
    ui.set_arguments(preferences::format_arguments(&settings.args).into());
    ui.set_cuda(settings.cuda);
    ui.set_manager_enabled(settings.manager_enabled);
    ui.set_auto_check(settings.auto_check);
    ui.set_auto_browser(settings.auto_browser);
    ui.set_lan(settings.lan);
    if neighboring && !dir.join("settings.json").exists() {
        if let Some(cuda) = installer::pending_cuda(&root) {
            ui.set_cuda(cuda);
            ui.set_status(
                "Найдена прерванная установка. Нажмите «Установить», чтобы продолжить".into(),
            );
        } else if platform::require_root(&root).is_ok() && platform::python(&root).is_file() {
            ui.set_status("Рядом с EXE найден ComfyUI".into());
        } else {
            ui.set_status("Для установки предложена папка EXE".into());
        }
    }
    let saved = Rc::new(RefCell::new(Settings {
        root: root.clone(),
        ..settings
    }));
    let running = Rc::new(RefCell::new(None::<Settings>));
    preferences::bind(&ui, &dir, saved.clone(), running.clone(), log.clone());
    let queue = Arc::new(Mutex::new(Inbox {
        control: vec![],
        console: ConsoleBuffer::default(),
    }));
    let send = queue.clone();
    let mut kernel = Kernel::new(Arc::new(move |event| {
        let mut q = send.lock().unwrap();
        match event {
            Event::Console(line) => {
                q.console.push(line);
            }
            Event::Progress(next) => {
                if let Some(Event::Progress(previous)) = q.control.last_mut() {
                    if previous.stage == next.stage
                        && previous.detail == next.detail
                        && previous.state == next.state
                        && previous.can_cancel == next.can_cancel
                    {
                        *previous = next;
                        return;
                    }
                }
                q.control.push(Event::Progress(next));
            }
            e => q.control.push(e),
        }
    }));
    kernel.register(Arc::new(environment::Environment))?;
    kernel.register(Arc::new(installer::Installer))?;
    kernel.register(Arc::new(server::Server))?;
    kernel.register(Arc::new(updates::Updates))?;
    let kernel = Arc::new(kernel);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _entered = rt.enter();
    let _model_timer = match model_ui::bind(&ui, &dir, log.clone()) {
        Ok(timer) => Some(timer),
        Err(e) => {
            ui.set_model_message(e.as_str().into());
            journal(&mut log.borrow_mut(), "Модели", &e);
            None
        }
    };
    let background = Rc::new(system::Background::default());
    let selection = Rc::new(RefCell::new(ComponentSelection::default()));
    let dialog = RefCell::new(None::<Configuration>);
    let url = Rc::new(RefCell::new(String::new()));
    let timer = slint::Timer::default();
    {
        let view = ui.as_weak();

        let url = url.clone();
        let dir = dir.clone();
        let log = log.clone();
        let saved = saved.clone();
        let running = running.clone();
        let background = background.clone();
        let last_stage = RefCell::new(None::<(String, ActivityState)>);
        let service_dialog = RefCell::new(None::<ServiceDialog>);
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(100),
            move || {
                let Some(ui) = view.upgrade() else { return };
                let (events, lines) = {
                    let mut q = queue.lock().unwrap();
                    (
                        std::mem::take(&mut q.control),
                        std::mem::take(&mut q.console),
                    )
                };
                for line in lines.into_rows() {
                    log.borrow_mut().push(line);
                }
                for event in events {
                    match event {
                        Event::OfferMirror => ui.set_offer_mirror(true),
                        Event::Missing(names, resume) => {
                            ui.set_missing(names.into());
                            ui.set_resume_install(resume);
                        }
                        Event::Progress(activity) => {
                            display_activity(&ui, &activity);
                            let stage = (activity.stage.clone(), activity.state);
                            if last_stage.borrow().as_ref() != Some(&stage) {
                                let message = if activity.state == ActivityState::Retrying {
                                    format!("{} · {}", activity.stage, indicators(&activity))
                                } else {
                                    activity.stage.clone()
                                };
                                journal(&mut log.borrow_mut(), "Операция", &message);
                                *last_stage.borrow_mut() = Some(stage);
                            }
                        }
                        Event::Ready(s) => {
                            set_idle(&ui);
                            ui.set_tone(1);
                            ui.set_ready(true);
                            ui.set_can_cancel(true);
                            ui.set_status(format!("ComfyUI готов · {s}").into());
                            ui.set_local_address(s.as_str().into());
                            *url.borrow_mut() = s;
                            if saved.borrow().auto_browser {
                                ui.invoke_action("browser".into());
                            }
                        }
                        Event::Plan(a, b) => {
                            ui.set_revision(ui.get_available_version());
                            ui.set_exact_plan(format!("{a} {b}").into());
                        }
                        Event::Versions(current, available) => {
                            ui.set_current_version(current.into());
                            ui.set_available_version(available.unwrap_or_default().into());
                        }
                        Event::Manager(state) => system::show_manager(&ui, state),
                        Event::Attached(root, manager_enabled) => {
                            if let Some(enabled) = manager_enabled {
                                ui.set_manager_enabled(enabled);
                            }
                            ui.set_folder(root.to_string_lossy().as_ref().into());
                            let mut value = fields(&ui).unwrap_or_else(|_| saved.borrow().clone());
                            value.root = root;
                            value.cuda = ui.get_cuda();
                            value.manager_enabled = ui.get_manager_enabled();
                            if let Err(e) = value.save(&dir) {
                                journal(&mut log.borrow_mut(), "Настройки", &e);
                            } else {
                                *saved.borrow_mut() = value;
                            }
                        }
                        Event::Log(src, s) => {
                            if src == "LAN" && ui.get_ready() && !ui.get_cancel_pending() {
                                ui.set_lan_report(format!("LAN · {s}").into());
                                let urls = s.split_whitespace().take_while(|word| word.starts_with("http://"));
                                ui.set_lan_addresses(Rc::new(slint::VecModel::from_iter(urls.map(slint::SharedString::from))).into());
                            }
                            if src == "Диагностика" {
                                system::show_diagnosis(&ui, &s);
                            }
                            journal(&mut log.borrow_mut(), &src, &s);
                        }
                        Event::Finished(cmd, result) => {
                            ui.set_busy(false);
                            ui.set_ready(false);
                            ui.set_lan_report("".into());
                            ui.set_lan_addresses(Default::default());
                            ui.set_restart_required(false);
                            running.borrow_mut().take();
                            set_idle(&ui);
                            *last_stage.borrow_mut() = None;
                            if cmd == "version" {
                                continue;
                            }
                            let refresh = matches!(
                                cmd.as_str(),
                                "connect"
                                    | "recover"
                                    | "reconfigure"
                                    | "repair"
                                    | "apply"
                                    | "tag-apply"
                                    | "manager-setup"
                            ) || cmd.starts_with("install");
                            if result.is_ok() && matches!(cmd.as_str(),"repair-plan"|"manager-plan"){
                                let (action,plan)=if cmd=="repair-plan"{("repair","Сохранить снимок venv, синхронизировать зависимости и проверить импорты")}else{("manager-setup","Сохранить снимок venv и установить зависимости Manager")};
                                ui.set_confirm_action(action.into());ui.set_confirm_plan(plan.into());
                            }
                            if cmd == "tag-plan" && result.is_ok() && !ui.get_revision().is_empty()
                            {
                                ui.set_confirm_plan(
                                    format!(
                                        "ComfyUI {} → {}. Снимок venv перед переходом.",
                                        ui.get_current_version(),
                                        ui.get_revision()
                                    )
                                    .into(),
                                );
                                ui.set_confirm_action("tag-apply".into());
                                ui.set_revision("".into());
                            }
                            if cmd == "diagnose" {
                                ui.set_env_state(
                                    if result.is_ok()
                                        && environment::diagnostics::state(std::path::Path::new(
                                            ui.get_folder().as_str(),
                                        )) == "ready"
                                    {
                                        "ready"
                                    } else {
                                        "damaged"
                                    }
                                    .into(),
                                );
                            }
                            if cmd == "reconfigure" && result.is_err() {
                                ui.set_cuda(saved.borrow().cuda);
                            }
                            ui.set_tone(match &result {
                                Ok(()) => 1,
                                Err(e)
                                    if e.starts_with(CANCELLED)
                                        && !e.contains("Не удалось завершить восстановление") =>
                                {
                                    2
                                }
                                Err(_) => -1,
                            });
                            let msg = result
                                .map(|_| {
                                    match cmd.as_str() {
                                        "start" => "Остановлен",
                                        "recover" => "Рабочая версия восстановлена",
                                        "check" if ui.get_revision().is_empty() => {
                                            "Установлена актуальная ревизия"
                                        }
                                        "check" => "Доступно обновление",
                                        _ => "Готово",
                                    }
                                    .to_string()
                                })
                                .unwrap_or_else(|e| e);
                            let headline = if ui.get_tone() < 0 {
                                let raw = msg
                                    .strip_suffix("\nРабочая версия восстановлена")
                                    .unwrap_or(&msg);
                                let cause = raw
                                    .lines()
                                    .find(|line| {
                                        line.starts_with("Есть локальные изменения Git") || line.starts_with("ERROR:") || line.starts_with("error:")
                                    })
                                    .or_else(|| {
                                        raw.lines().rev().find(|line| !line.trim().is_empty())
                                    })
                                    .unwrap_or(raw);
                                let recovery = if raw.len() == msg.len() {
                                    ""
                                } else {
                                    " · рабочая версия восстановлена"
                                };
                                format!("{} · Ошибка: {cause}{recovery}", label(&cmd))
                            } else {
                                format!("{} · {msg}", label(&cmd))
                            };
                            ui.set_status(headline.into());
                            let message = if ui.get_tone() < 0 { format!("Ошибка · {msg}") } else { msg };
                            journal(&mut log.borrow_mut(), label(&cmd), &message);
                            if refresh {
                                background.refresh(&ui, false);
                            }
                        }
                        Event::Console(_) => {}
                    }
                }
                if ui.get_confirm_action() != "" && service_dialog.borrow().is_none() {
                    match setup::service(&ui, false) {
                        Ok(dialog) => { *service_dialog.borrow_mut() = Some(dialog); }
                        Err(e) => {
                            ui.set_confirm_action("".into());
                            journal(&mut log.borrow_mut(), "Обслуживание", &e);
                        }
                    }
                } else if ui.get_confirm_action() == "" {
                    service_dialog.borrow_mut().take();
                }
                log.borrow_mut().flush(&ui);
            },
        );
    }
    {
        let view = ui.as_weak();
        let kernel = kernel.clone();
        let background = background.clone();
        let version_dialog = RefCell::new(None::<ServiceDialog>);
        ui.on_action(move |cmd| {
            let Some(ui) = view.upgrade() else { return };
            let cmd = cmd.as_str();
            let cmd = if cmd == "components" && ui.get_missing() == "Git" {
                "git-component"
            } else {
                cmd
            };
            let result = (|| -> Result<()> {
                if cmd == "clear-console" {
                    let mut log = log.borrow_mut();
                    log.console = ConsoleBuffer::default();
                    log.removed = 0;
                    log.changed = true;
                    log.flush(&ui);
                    return Ok(());
                }
                if cmd == "version-dialog" {
                    *version_dialog.borrow_mut() = Some(setup::service(&ui, true)?);
                    return Ok(());
                }
                if ui.get_configuring() && cmd != "browser" {
                    return Ok(());
                }
                if matches!(cmd, "configure-install" | "configure-components") {
                    if !ui.get_hardware_ready() {
                        return Err("Идёт определение оборудования".into());
                    }
                    *dialog.borrow_mut() = Some(setup::open(
                        &ui,
                        cmd == "configure-install",
                        selection.clone(),
                    )?);
                    return Ok(());
                }
                if cmd == "report" {
                    let path = dir.join("diagnostics.txt");
                    std::fs::write(
                        &path,
                        platform::redact(&format!(
                            "Каталог ComfyUI: {}\n{}\nComfyUI {} · доступна {}\n{}",
                            ui.get_folder(),
                            ui.get_hardware(),
                            ui.get_current_version(),
                            ui.get_available_version(),
                            ui.get_diagnosis()
                        )),
                    )
                    .map_err(err)?;
                    ui.set_status(format!("Отчёт сохранён: {}", path.display()).into());
                    return Ok(());
                }
                let cmd = match cmd {
                    "plan-repair" | "plan-manager-setup"
                        if std::path::Path::new(ui.get_folder().as_str())
                            .join(".git/smart-launcher-transaction")
                            .exists() =>
                    {
                        ui.set_confirm_action("recover".into());
                        ui.set_confirm_plan(
                            "Вернуть ревизию и venv из журнала прерванной операции".into(),
                        );
                        return Ok(());
                    }
                    "plan-repair" => "repair-plan",
                    "plan-manager-setup" => "manager-plan",
                    other => other,
                };
                if cmd == "folder" {
                    if let Some(path) = folder::choose(ui.window()) {
                        let mut value = saved.borrow().clone();
                        value.root = path.as_str().into();
                        value.save(&dir)?;
                        *saved.borrow_mut() = value;
                        ui.set_folder(path.into());
                        ui.set_update_source(0);
                        ui.set_missing("".into());
                        ui.set_offer_mirror(false);
                        ui.set_manager_status("".into());
                        ui.set_status("Каталог выбран".into());
                        background.refresh(&ui, false);
                    }
                    return Ok(());
                }
                if cmd == "cancel" {
                    if !ui.get_can_cancel() || ui.get_cancel_pending() {
                        return Ok(());
                    }
                    kernel.cancel();
                    ui.set_cancel_pending(true);
                    ui.set_fraction(-1.0);
                    ui.set_details("".into());
                    if ui.get_ready() {
                        ui.set_operation("Сервер".into());
                        ui.set_status("Остановка ComfyUI".into());
                    } else {
                        ui.set_status("Отмена операции".into());
                    }
                    return Ok(());
                }
                if cmd == "browser" {
                    std::process::Command::new("explorer.exe")
                        .arg(url.borrow().as_str())
                        .spawn()
                        .map_err(err)?;
                    return Ok(());
                }
                let s = if cmd == "start" {
                    fields(&ui)?
                } else {
                    Settings {
                        root: ui.get_folder().trim().into(),
                        cuda: ui.get_cuda(),
                        manager_enabled: ui.get_manager_enabled(),
                        ..Default::default()
                    }
                };
                let update_packages = match (cmd, ui.get_update_source()) {
                    ("apply", 1) => UpdatePackages::Tencent,
                    ("apply", 2) | ("install-with-wheels", _) => {
                        let Some(path) = folder::choose_with_title(
                            ui.window(),
                            "Выберите доверенный набор .whl с SHA256SUMS",
                        ) else {
                            return Ok(());
                        };
                        UpdatePackages::Wheels(path.into())
                    }
                    _ => UpdatePackages::Configured,
                };
                let running_settings = (cmd == "start").then(|| s.clone());
                let r = Request {
                    update_packages,
                    root: s.root,
                    port: s.port,
                    args: s.args,
                    cuda: s.cuda,
                    manager_enabled: s.manager_enabled,
                    revision: ui.get_exact_plan().to_string(),
                    lan: s.lan,
                    components: if matches!(cmd, "tag-plan" | "tag-apply") {
                        ComponentSelection {
                            tag: ui.get_tag().trim().into(),
                            ..Default::default()
                        }
                    } else {
                        selection.borrow().clone()
                    },
                };
                if cmd == "apply" && ui.get_revision().is_empty() {
                    return Err("Сначала проверьте обновления".into());
                }
                if !matches!(cmd, "start" | "diagnose") {
                    background.cancel();
                }
                kernel.start(cmd, r)?;
                if running_settings.is_some() {
                    *running.borrow_mut() = running_settings;
                    ui.set_restart_required(false);
                }
                ui.set_update_source(0);
                if !matches!(cmd, "start" | "diagnose") {
                    ui.set_generation(ui.get_generation().wrapping_add(1));
                }
                ui.set_confirm_action("".into());
                ui.set_offer_mirror(false);
                ui.set_missing("".into());
                status_start(&ui, cmd);
                if matches!(
                    cmd,
                    "connect" | "manager-setup" | "manager-check" | "apply" | "repair"
                ) || cmd.starts_with("install")
                {
                    ui.set_manager_status("".into());
                }
                if !matches!(cmd, "start" | "diagnose") {
                    ui.set_revision("".into());
                }
                if matches!(cmd, "check" | "apply" | "connect") {
                    ui.set_available_version("".into());
                }
                Ok(())
            })();
            if let Err(e) = result {
                ui.set_tone(-1);
                ui.set_status(e.as_str().into());
                journal(&mut log.borrow_mut(), "Лаунчер", &format!("Ошибка · {e}"));
            }
        });
    }
    system::hardware(&ui);
    background.refresh(&ui, ui.get_auto_check());
    ui.run()?;
    kernel.cancel();
    rt.block_on(async {
        while kernel.busy() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    Ok(())
}

use super::*;
use std::path::Path;
use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};

pub fn format_arguments(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
                return arg.clone();
            }
            let mut quoted = String::from("\"");
            let mut slashes = 0;
            for c in arg.chars() {
                if c == '\\' {
                    slashes += 1;
                    continue;
                }
                quoted.extend(std::iter::repeat_n(
                    '\\',
                    if c == '"' { slashes * 2 + 1 } else { slashes },
                ));
                quoted.push(c);
                slashes = 0;
            }
            quoted.extend(std::iter::repeat_n('\\', slashes * 2));
            quoted.push('"');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn parse_arguments(text: &str) -> Result<Vec<String>> {
    if text.contains('\0') {
        return Err("Аргументы содержат недопустимый символ".into());
    }
    let mut quoted = false;
    let mut slashes = 0;
    for c in text.chars() {
        if c == '"' && slashes % 2 == 0 {
            quoted = !quoted;
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
    }
    if quoted {
        return Err("Закройте кавычки в аргументах запуска".into());
    }
    let command: Vec<_> = format!("launcher {text}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut count = 0;
    // The Windows parser allocates both the pointer array and its strings in one block.
    unsafe {
        let argv = CommandLineToArgvW(command.as_ptr(), &mut count);
        if argv.is_null() || count < 1 {
            return Err("Не удалось прочитать аргументы запуска".into());
        }
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .skip(1)
            .map(|&ptr| {
                let len = (0..).find(|&n| *ptr.add(n) == 0).unwrap();
                String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
            })
            .collect();
        LocalFree(argv.cast());
        Ok(args)
    }
}

pub fn bind(
    ui: &Dashboard,
    dir: &Path,
    saved: Rc<RefCell<Settings>>,
    running: Rc<RefCell<Option<Settings>>>,
    log: Rc<RefCell<Journal>>,
) {
    let path = dir.join("ui-settings.json");
    let value = models::load::<serde_json::Value>(&path).unwrap_or_else(|_| {
        journal(
            &mut log.borrow_mut(),
            "Интерфейс",
            "Ошибка чтения ui-settings.json",
        );
        serde_json::Value::Null
    });
    ui.set_compact_nav(value["compact_navigation"].as_bool().unwrap_or(false));
    ui.set_expanded_console(value["expanded_console"].as_bool().unwrap_or(false));
    ui.set_auto_scroll(value["auto_scroll"].as_bool().unwrap_or(true));
    ui.set_newest_first(value["newest_first"].as_bool().unwrap_or(true));
    ui.set_download_filter(value["download_filter"].as_i64().unwrap_or(0).clamp(0, 4) as i32);
    ui.set_overview_width(
        value["overview_width"]
            .as_i64()
            .unwrap_or(300)
            .clamp(250, 440) as i32,
    );
    geometry::restore(ui, &value["window_geometry"]);

    let value = RefCell::new(value.as_object().cloned().unwrap_or_default());
    let preferences_log = log.clone();
    let save_preferences = Rc::new(move |ui: &Dashboard, closing: bool| {
        let mut value = value.borrow_mut();
        let updates = serde_json::json!({
            "compact_navigation": ui.get_compact_nav(),
            "expanded_console": ui.get_expanded_console(),
            "auto_scroll": ui.get_auto_scroll(),
            "newest_first": ui.get_newest_first(),
            "download_filter": ui.get_download_filter(),
            "overview_width": ui.get_overview_width(),
        });
        value.extend(updates.as_object().unwrap().clone());
        if closing && let Some(bounds) = geometry::capture(ui.window()) {
            value.insert("window_geometry".into(), bounds);
        }
        if let Err(e) = models::save(&path, &*value) {
            journal(&mut preferences_log.borrow_mut(), "Интерфейс", &e);
        }
    });
    let weak = ui.as_weak();
    let save = save_preferences.clone();
    ui.on_preferences_changed(move || {
        if let Some(ui) = weak.upgrade() {
            save(&ui, false);
        }
    });
    let dir = dir.to_owned();
    let commit = Rc::new(move |ui: &Dashboard| {
        match super::fields(ui).and_then(|next| {
            next.save(&dir)?;
            if let Some(active) = &*running.borrow() {
                ui.set_restart_required(
                    active.port != next.port
                        || active.lan != next.lan
                        || active.args != next.args
                        || active.manager_enabled != next.manager_enabled,
                );
            }
            *saved.borrow_mut() = next;
            Ok(())
        }) {
            Ok(()) => ui.set_settings_message("Настройки сохранены".into()),
            Err(e) => {
                ui.set_settings_message(e.as_str().into());
                if !e.starts_with("Порт") && !e.starts_with("Закройте") {
                    journal(&mut log.borrow_mut(), "Настройки", &e);
                }
            }
        }
    });
    let timer = Rc::new(slint::Timer::default());
    let weak = ui.as_weak();
    let save = commit.clone();
    let pending = timer.clone();
    ui.on_settings_edited(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_settings_message("Сохранение…".into());
        let weak = weak.clone();
        let save = save.clone();
        pending.start(
            slint::TimerMode::SingleShot,
            Duration::from_millis(330),
            move || {
                if let Some(ui) = weak.upgrade() {
                    save(&ui);
                }
            },
        );
    });
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            save_preferences(&ui, true);
            if timer.running() {
                timer.stop();
                commit(&ui);
            }
        }
        slint::CloseRequestResponse::HideWindow
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_argument_vectors_round_trip_through_the_editor() {
        let original = [
            "--lowvram",
            "--output-directory",
            r#"D:\my files\"#,
            "",
            r#"a\b"c"#,
            "кириллица",
            "x\ty",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            parse_arguments(&format_arguments(&original)).unwrap(),
            original
        );
        assert!(parse_arguments(r#"--output-directory "open"#).is_err());
    }
}

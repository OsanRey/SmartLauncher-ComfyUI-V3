use super::*;
use std::path::PathBuf;

pub fn quiet() -> (tokio::sync::watch::Sender<bool>, Context) {
    let (tx, cancel) = tokio::sync::watch::channel(false);
    (
        tx,
        Context {
            cancel,
            output: Arc::new(|_| {}),
        },
    )
}
pub fn hardware(ui: &Dashboard) {
    let view = ui.as_weak();
    tokio::spawn(async move {
        let (_tx, ctx) = quiet();
        let (report, cuda) = environment::diagnostics::hardware(&ctx).await;
        let _ = view.upgrade_in_event_loop(move |ui| {
            let (summary, nvidia) = report.split_once("\nNVIDIA (").unwrap_or((&report, ""));
            let gpu = nvidia.split_once("): ").map_or("", |(_, value)| value);
            let summary_gpu = gpu
                .lines()
                .next()
                .and_then(|line| {
                    let (name, rest) = line.split_once(',')?;
                    let (memory, _) = rest.trim().split_once(',')?;
                    let memory: f64 = memory.parse().ok()?;
                    Some(format!("{name} · {:.0} ГиБ VRAM", memory / 1024.0))
                })
                .or_else(|| {
                    summary
                        .lines()
                        .find(|line| line.contains(" | "))
                        .map(|line| line.replace(" | ", " · "))
                });
            ui.set_hardware_rows(
                Rc::new(slint::VecModel::from(hardware_rows(summary, gpu))).into(),
            );
            ui.set_hardware(report.into());
            if let Some(gpu) = summary_gpu {
                ui.set_gpu_summary(gpu.into());
            }
            ui.set_cuda_capable(cuda);
            ui.set_hardware_ready(true);
        });
    });
}

fn hardware_rows(summary: &str, nvidia: &str) -> Vec<DetailRow> {
    let mut rows = Vec::new();
    let mut add = |name: &str, value: &str| {
        rows.push(DetailRow {
            name: name.into(),
            value: value.trim().replace("GiB", "ГиБ").into(),
        });
    };
    if let Some((cpu, inventory)) = summary.split_once("\nRAM:") {
        add("Процессор", cpu);
        for line in inventory.lines() {
            if let Some((name, details)) = line.split_once(" | ") {
                let (memory, driver) = details.split_once(" | driver ").unwrap_or((details, ""));
                let known_memory = nvidia.lines().find_map(|line| {
                    let mut fields = line.split(',').map(str::trim);
                    fields
                        .next()?
                        .eq_ignore_ascii_case(name.trim())
                        .then_some(())?;
                    fields.next()?.parse::<f64>().ok()
                });
                add("Видеокарта", name);
                if let Some(mib) = known_memory {
                    add("Видеопамять", &format!("{:.1} ГиБ", mib / 1024.));
                } else {
                    add(
                        "Видеопамять",
                        if memory == "VRAM: n/a" { "—" } else { memory },
                    );
                }
                add("Драйвер", driver);
            } else if !line.trim().is_empty() {
                add("ОЗУ", line);
            }
        }
    } else {
        add("Оборудование", summary);
    }
    rows
}

pub fn show_diagnosis(ui: &Dashboard, message: &str) {
    let version = |component| {
        message
            .lines()
            .find_map(|line| line.strip_prefix(component))
            .filter(|version| *version != "unavailable")
            .unwrap_or("")
    };
    ui.set_python_version(version("Python ").into());
    ui.set_torch_version(version("PyTorch ").into());
    ui.set_diagnosis(message.into());
}
pub fn show_manager(ui: &Dashboard, state: ManagerStatus) {
    ui.set_manager_status(match state {
        ManagerStatus::Unsupported => "Встроенный Manager требует обновления ComfyUI".into(),
        ManagerStatus::Unavailable(_) => "Пакет Manager отсутствует или не импортируется".into(),
        ManagerStatus::Ready(version) => format!("Manager {version} доступен").into(),
    });
}
#[derive(Default)]
pub struct Background(RefCell<Option<tokio::sync::watch::Sender<bool>>>);
impl Background {
    pub fn cancel(&self) {
        if let Some(tx) = self.0.borrow_mut().take() {
            let _ = tx.send(true);
        }
    }
    pub fn refresh(&self, ui: &Dashboard, remote: bool) {
        self.cancel();
        let (tx, ctx) = quiet();
        self.0.replace(Some(tx));
        let root = PathBuf::from(ui.get_folder().as_str());
        let seq = ui.get_generation().wrapping_add(1);
        ui.set_generation(seq);
        ui.set_exact_plan("".into());
        ui.set_revision("".into());
        ui.set_confirm_action("".into());
        ui.set_available_version("".into());
        ui.set_current_version("".into());
        show_diagnosis(ui, "");
        let state = environment::diagnostics::state(&root);
        ui.set_env_state(state.into());
        if state == "absent" {
            return;
        }
        let view = ui.as_weak();
        let local = ctx.clone();
        tokio::spawn(async move {
            let ctx = local;
            let current = updates::installed(&root, &ctx).await.unwrap_or_default();
            let v = view.clone();
            let _ = v.upgrade_in_event_loop(move |ui| {
                if ui.get_generation() == seq {
                    ui.set_current_version(current.into());
                }
            });
            if remote && state == "ready" {
                let result = updates::available(&root, &ctx).await;
                let _ = view.upgrade_in_event_loop(move |ui| {
                    if ui.get_generation() != seq {
                        return;
                    }
                    match result {
                        Ok((head, target, label)) => {
                            ui.set_available_version(label.clone().into());
                            if head != target {
                                ui.set_revision(label.into());
                                ui.set_exact_plan(format!("{head} {target}").into());
                            }
                        }
                        Err(_) => ui.set_available_version("Не удалось проверить".into()),
                    }
                });
            }
        });
        let view = ui.as_weak();
        let root = PathBuf::from(ui.get_folder().as_str());
        let manager_ctx = ctx.clone();
        tokio::spawn(async move {
            let (msg, ok) = environment::diagnostics::report(&root, &ctx).await;
            let _ = view.upgrade_in_event_loop(move |ui| {
                if ui.get_generation() == seq {
                    show_diagnosis(&ui, &msg);
                    if !ok || state == "damaged" {
                        ui.set_env_state("damaged".into());
                    }
                }
            });
        });
        if state == "ready" {
            let view = ui.as_weak();
            let root = PathBuf::from(ui.get_folder().as_str());
            tokio::spawn(async move {
                if platform::verify_git(&root, &manager_ctx).await.is_ok()
                    && let Ok(status) = environment::manager::report(&root, &manager_ctx).await
                {
                    let _ = view.upgrade_in_event_loop(move |ui| {
                        if ui.get_generation() == seq {
                            show_manager(&ui, status);
                        }
                    });
                }
            });
        }
    }
}

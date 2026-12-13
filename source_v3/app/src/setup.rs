use super::*;
use std::path::PathBuf;

pub fn service(ui: &Dashboard, edit_version: bool) -> Result<ServiceDialog> {
    let dialog = ServiceDialog::new().map_err(err)?;
    dialog.set_edit_version(edit_version);
    dialog.set_version(ui.get_tag());
    dialog.set_plan(ui.get_confirm_plan());
    let command = ui.get_confirm_action();
    let weak = dialog.as_weak();
    let owner = ui.as_weak();
    dialog.on_submit(move || {
        let (Some(dialog), Some(ui)) = (weak.upgrade(), owner.upgrade()) else {
            return;
        };
        if ui.get_busy() || ui.get_configuring() {
            return;
        }
        if edit_version {
            ui.set_tag(dialog.get_version());
            ui.invoke_action("tag-plan".into());
        } else if ui.get_confirm_action() == command {
            ui.set_confirm_action("".into());
            ui.invoke_action(command.clone());
        }
        let _ = dialog.hide();
    });
    let owner = ui.as_weak();
    let weak = dialog.as_weak();
    dialog.on_cancel(move || {
        if !edit_version && let Some(ui) = owner.upgrade() {
            ui.set_confirm_action("".into());
        }
        if let Some(dialog) = weak.upgrade() {
            let _ = dialog.hide();
        }
    });
    let owner = ui.as_weak();
    dialog.window().on_close_requested(move || {
        if !edit_version && let Some(ui) = owner.upgrade() {
            ui.set_confirm_action("".into());
        }
        slint::CloseRequestResponse::HideWindow
    });
    geometry::show_child(&dialog, ui.window())?;
    Ok(dialog)
}

pub fn open(
    ui: &Dashboard,
    install: bool,
    selection: Rc<RefCell<ComponentSelection>>,
) -> Result<Configuration> {
    let d = Configuration::new().map_err(err)?;
    d.set_install(install);
    d.set_folder(ui.get_folder());
    d.set_manager(install || ui.get_manager_enabled());
    d.set_capable(ui.get_cuda_capable());
    d.set_cuda(if install {
        ui.get_cuda_capable()
    } else {
        ui.get_cuda()
    });
    let folder = PathBuf::from(ui.get_folder().as_str());
    if let Some(cuda) = installer::pending_cuda(&folder) {
        d.set_cuda(cuda);
    }
    if install && let Some(previous) = installer::pending_components(&folder) {
        d.set_python(previous.python.to_string_lossy().as_ref().into());
        d.set_tag(previous.tag.into());
        d.set_torch(previous.torch.into());
        d.set_manager(!previous.skip_manager);
    }
    d.set_message(ui.get_hardware());
    let owner = ui.as_weak();
    d.window().on_close_requested(move || {
        if let Some(ui) = owner.upgrade() {
            ui.set_configuring(false);
        }
        slint::CloseRequestResponse::HideWindow
    });
    let view = d.as_weak();
    let owner = ui.as_weak();
    d.on_dismiss(move || {
        if let Some(ui) = owner.upgrade() {
            ui.set_configuring(false);
        }
        if let Some(d) = view.upgrade() {
            let _ = d.hide();
        }
    });
    let view = d.as_weak();
    d.on_choose(move || {
        if let Some(d) = view.upgrade() {
            if let Some(path) = folder::choose(d.window()) {
                d.set_folder(path.into());
            }
        }
    });
    let view = d.as_weak();
    let owner = ui.as_weak();
    d.on_submit(move || {
        let (Some(d), Some(ui)) = (view.upgrade(), owner.upgrade()) else {
            return;
        };
        if ui.get_busy() || !ui.get_configuring() {
            return;
        }
        let mut r = Request {
            root: d.get_folder().as_str().into(),
            cuda: d.get_cuda(),
            components: ComponentSelection {
                python: d.get_python().trim().into(),
                torch: d.get_torch().trim().into(),
                tag: d.get_tag().trim().into(),
                skip_manager: !d.get_manager(),
            },
            ..Default::default()
        };
        if !r.root.is_absolute() {
            d.set_message("Укажите полный путь".into());
            return;
        }
        if install && let Err(e) = installer::check_destination(&r) {
            d.set_message(e.into());
            return;
        }
        if !install && let Err(e) = platform::require_root(&r.root) {
            d.set_message(e.into());
            return;
        }
        if d.get_reviewed() {
            *selection.borrow_mut() = r.components;
            ui.set_configuring(false);
            let _ = d.hide();
            ui.set_folder(d.get_folder());
            ui.set_cuda(d.get_cuda());
            ui.invoke_action(if install { "install" } else { "reconfigure" }.into());
            return;
        }
        d.set_checking(true);
        d.set_message("Проверка Python, сборки PyTorch и выбранной версии…".into());
        let target = d.as_weak();
        tokio::spawn(async move {
            let (_tx, ctx) = system::quiet();
            let result = environment::configuration::preview(&mut r, install, &ctx).await;
            let _ = target.upgrade_in_event_loop(move |d| {
                d.set_checking(false);
                match result {
                    Ok(plan) => {
                        d.set_python(r.components.python.to_string_lossy().as_ref().into());
                        d.set_torch(r.components.torch.into());
                        d.set_tag(r.components.tag.into());
                        d.set_message(plan.into());
                        d.set_reviewed(true);
                    }
                    Err(e) => d.set_message(e.into()),
                }
            });
        });
    });
    geometry::show_child(&d, ui.window())?;
    ui.set_configuring(true);
    Ok(d)
}

use crate::geometry;
use windows_sys::Win32::{Foundation::HWND, System::Com::*, UI::Shell::*};

pub fn choose(owner: &slint::Window) -> Option<String> {
    choose_with_title(owner, "Выберите каталог ComfyUI")
}

unsafe extern "system" fn position_dialog(
    dialog: HWND,
    message: u32,
    _: isize,
    owner: isize,
) -> i32 {
    if message == BFFM_INITIALIZED {
        geometry::center_dialog(dialog, owner as HWND);
    }
    0
}

pub fn choose_with_title(owner: &slint::Window, title: &str) -> Option<String> {
    let owner = geometry::hwnd(owner)?;
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    let mut name = [0u16; 260];
    let mut path = vec![0u16; 32768];
    // The shell allocates the returned PIDL with the COM task allocator.
    unsafe {
        let initialized = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) >= 0;
        let info = BROWSEINFOW {
            hwndOwner: owner,
            pszDisplayName: name.as_mut_ptr(),
            lpszTitle: title.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: Some(position_dialog),
            lParam: owner as isize,
            ..Default::default()
        };
        let selected = SHBrowseForFolderW(&info);
        let ok = !selected.is_null()
            && SHGetPathFromIDListEx(selected, path.as_mut_ptr(), path.len() as u32, 0) != 0;
        CoTaskMemFree(selected as _);
        if initialized {
            CoUninitialize();
        }
        ok.then(|| {
            String::from_utf16_lossy(
                &path[..path.iter().position(|v| *v == 0).unwrap_or(path.len())],
            )
        })
    }
}

pub fn reveal(file: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    if !file.is_absolute() || !file.is_file() {
        return Err("Скачанный файл недоступен. Возможно, он был перемещён.".into());
    }
    let wide: Vec<_> = file.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        let initialized = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if initialized < 0 && initialized != windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE {
            return Err("Не удалось подключиться к Проводнику".into());
        }
        let item = ILCreateFromPathW(wide.as_ptr());
        // With cidl == 0 the shell opens the parent and selects the absolute item.
        let opened =
            !item.is_null() && SHOpenFolderAndSelectItems(item, 0, std::ptr::null(), 0) >= 0;
        if !item.is_null() {
            ILFree(item);
        }
        if initialized >= 0 {
            CoUninitialize();
        }
        if opened {
            Ok(())
        } else {
            Err("Не удалось показать файл в Проводнике".into())
        }
    }
}

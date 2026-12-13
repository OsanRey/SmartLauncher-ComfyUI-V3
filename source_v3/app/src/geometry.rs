use serde_json::{Value, json};
use slint::{
    ComponentHandle, PhysicalPosition, Window,
    winit_030::{
        WinitWindowAccessor,
        winit::{
            raw_window_handle::{HasWindowHandle, RawWindowHandle},
            window::Window as WinitWindow,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
        MONITORINFOEXW, MonitorFromRect, MonitorFromWindow,
    },
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

struct Monitor {
    handle: HMONITOR,
    info: MONITORINFOEXW,
}

impl Monitor {
    fn new(handle: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // GetMonitorInfoW fills the extended structure when cbSize includes the device name.
        (unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) } != 0)
            .then_some(Self { handle, info })
    }

    fn work(&self) -> RECT {
        self.info.monitorInfo.rcWork
    }

    fn name(&self) -> String {
        let name = &self.info.szDevice;
        String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(name.len())])
    }

    fn dpi(&self) -> u32 {
        let (mut x, mut y) = (96, 96);
        unsafe { GetDpiForMonitor(self.handle, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        x.max(1)
    }
}

fn matching_monitor(name: &str) -> Option<Monitor> {
    struct Search<'a> {
        name: &'a str,
        found: Option<Monitor>,
    }
    unsafe extern "system" fn visit(handle: HMONITOR, _: HDC, _: *mut RECT, data: isize) -> i32 {
        // EnumDisplayMonitors invokes this callback synchronously with a live Search value.
        let search = unsafe { &mut *(data as *mut Search<'_>) };
        if let Some(monitor) = Monitor::new(handle)
            && monitor.name() == search.name
        {
            search.found = Some(monitor);
            return 0;
        }
        1
    }
    let mut search = Search { name, found: None };
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(visit),
            (&mut search as *mut Search<'_>) as isize,
        )
    };
    search.found
}

fn native_handle(window: &WinitWindow) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
        _ => None,
    }
}

pub fn hwnd(window: &Window) -> Option<HWND> {
    window.with_winit_window(native_handle).flatten()
}

fn bounds(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
}

fn width(rect: RECT) -> i32 {
    rect.right.saturating_sub(rect.left)
}

fn height(rect: RECT) -> i32 {
    rect.bottom.saturating_sub(rect.top)
}

fn fit(x: i32, y: i32, w: i32, h: i32, work: RECT) -> RECT {
    let w = w.clamp(1, width(work).max(1));
    let h = h.clamp(1, height(work).max(1));
    let left = x.clamp(work.left, (work.right - w).max(work.left));
    let top = y.clamp(work.top, (work.bottom - h).max(work.top));
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

fn move_window(hwnd: HWND, rect: RECT) {
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            rect.left,
            rect.top,
            width(rect),
            height(rect),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

pub fn capture(window: &Window) -> Option<Value> {
    let hwnd = hwnd(window)?;
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    if unsafe { GetWindowPlacement(hwnd, &mut placement) } == 0 {
        return None;
    }
    let minimized = unsafe { IsIconic(hwnd) } != 0;
    let maximized = unsafe { IsZoomed(hwnd) } != 0
        || minimized && placement.flags & WPF_RESTORETOMAXIMIZED != 0;
    let monitor = Monitor::new(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })?;
    let work = monitor.work();
    let rect = if minimized || maximized {
        // WINDOWPLACEMENT uses workspace coordinates for the normal bounds of a top-level window.
        let screen = monitor.info.monitorInfo.rcMonitor;
        let dx = work.left - screen.left;
        let dy = work.top - screen.top;
        let r = placement.rcNormalPosition;
        RECT {
            left: r.left + dx,
            top: r.top + dy,
            right: r.right + dx,
            bottom: r.bottom + dy,
        }
    } else {
        bounds(hwnd)?
    };
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(1);
    Some(json!({
        "bounds": [rect.left, rect.top, width(rect), height(rect)],
        "work_origin": [work.left, work.top],
        "monitor": monitor.name(),
        "dpi": dpi,
        "maximized": maximized,
    }))
}

fn restore_bounds(value: &Value) -> Option<(RECT, bool)> {
    let [x, y, w, h]: [i32; 4] = serde_json::from_value(value["bounds"].clone()).ok()?;
    let [left, top]: [i32; 2] = serde_json::from_value(value["work_origin"].clone()).ok()?;
    let dpi = value["dpi"]
        .as_i64()
        .filter(|dpi| (48..=768).contains(dpi))?;
    if w <= 0 || h <= 0 {
        return None;
    }
    let saved = RECT {
        left: x,
        top: y,
        right: x.saturating_add(w),
        bottom: y.saturating_add(h),
    };
    let monitor = value["monitor"]
        .as_str()
        .and_then(matching_monitor)
        .or_else(|| Monitor::new(unsafe { MonitorFromRect(&saved, MONITOR_DEFAULTTONEAREST) }))?;
    let work = monitor.work();
    let target_dpi = i64::from(monitor.dpi());
    let scale = |px: i64| {
        ((px * target_dpi + px.signum() * (dpi / 2)) / dpi)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    let x = work
        .left
        .saturating_add(scale(i64::from(x) - i64::from(left)));
    let y = work
        .top
        .saturating_add(scale(i64::from(y) - i64::from(top)));
    Some((
        fit(x, y, scale(w.into()), scale(h.into()), work),
        value["maximized"].as_bool().unwrap_or(false),
    ))
}

pub fn restore(window: &crate::Dashboard, value: &Value) {
    let restored = restore_bounds(value);
    if let Some((rect, _)) = restored {
        window
            .window()
            .set_position(PhysicalPosition::new(rect.left, rect.top));
    }
    let weak = window.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(ui) = weak.upgrade() else { return };
        let Ok(window) = ui.window().winit_window().await else {
            return;
        };
        let Some(hwnd) = native_handle(&window) else {
            return;
        };
        if let Some((rect, maximized)) = restored {
            move_window(hwnd, rect);
            ui.window().set_maximized(maximized);
        } else if let Some(rect) = bounds(hwnd)
            && let Some(monitor) =
                Monitor::new(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
        {
            move_window(
                hwnd,
                fit(
                    rect.left,
                    rect.top,
                    width(rect),
                    height(rect),
                    monitor.work(),
                ),
            );
        }
    });
}

pub fn center_dialog(dialog: HWND, owner: HWND) {
    let Some(parent) = bounds(owner) else { return };
    let Some(rect) = bounds(dialog) else { return };
    let Some(monitor) = Monitor::new(unsafe { MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST) })
    else {
        return;
    };
    let (w, h) = (width(rect), height(rect));
    let x = parent.left + (width(parent) - w) / 2;
    let y = parent.top + (height(parent) - h) / 2;
    move_window(dialog, fit(x, y, w, h, monitor.work()));
}

pub fn show_child<T: ComponentHandle + 'static>(
    child: &T,
    owner: &Window,
) -> launcher_contracts::Result<()> {
    let owner = hwnd(owner).map(|handle| handle as isize);
    if let Some(rect) = owner.and_then(|handle| bounds(handle as HWND)) {
        child.window().set_position(PhysicalPosition::new(
            rect.left + width(rect) / 2,
            rect.top + height(rect) / 2,
        ));
    }
    child.show().map_err(platform::err)?;
    if let Some(owner) = owner {
        let child = child.as_weak();
        slint::spawn_local(async move {
            if let Some(child) = child.upgrade()
                && let Ok(window) = child.window().winit_window().await
                && let Some(dialog) = native_handle(&window)
            {
                center_dialog(dialog, owner as HWND);
            }
        })
        .map_err(platform::err)?;
    }
    Ok(())
}

use crate::{AppWindow, MainWindow, Preferences};
use shared::config::{self, File, key};
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::monitor::MonitorHandle;
use slint::{ComponentHandle, LogicalSize, PhysicalPosition, PhysicalSize, Timer, TimerMode};
use std::time::Duration;

const REMEMBER_INTERVAL: Duration = Duration::from_millis(500);
const VISIBLE_WIDTH: i32 = 100;
const VISIBLE_HEIGHT: i32 = 48;

// [PUBLIC]
pub fn register(main_window: &MainWindow) -> Timer {
    restore(main_window);

    let weak = main_window.as_weak();
    main_window.on_minimize_window(move || {
        if let Some(w) = weak.upgrade() {
            w.window().with_winit_window(|winit| winit.set_minimized(true));
        }
    });

    let weak = main_window.as_weak();
    main_window.on_close_window(move || {
        if let Some(w) = weak.upgrade() {
            remember(&w);
            let _ = w.hide();
        }
    });

    let weak = main_window.as_weak();
    main_window.global::<AppWindow>().on_reset_size(move || {
        if let Some(w) = weak.upgrade() {
            reset_size(w.window());
        }
    });

    let timer = Timer::default();
    let weak = main_window.as_weak();
    timer.start(TimerMode::Repeated, REMEMBER_INTERVAL, move || {
        if let Some(w) = weak.upgrade() {
            resizable(w.window(), w.global::<Preferences>().get_window_resizing());
            remember(&w);
        }
    });
    timer
}

pub fn resizable(window: &slint::Window, on: bool) {
    window.with_winit_window(|winit| {
        #[cfg(windows)]
        steady_resize(winit);
        if winit.is_resizable() != on {
            winit.set_resizable(on);
        }
    });
}

// [PRIVATE]
fn restore(main_window: &MainWindow) {
    if !main_window.global::<Preferences>().get_save_window_size() {
        return;
    }
    let window = main_window.window();
    if let (Some(width), Some(height)) = (config::get::<f32>(&File::State, key::WINDOW_WIDTH), config::get::<f32>(&File::State, key::WINDOW_HEIGHT)) {
        window.set_size(LogicalSize::new(width, height));
    }
    if let (Some(x), Some(y)) = (config::get::<i32>(&File::State, key::WINDOW_X), config::get::<i32>(&File::State, key::WINDOW_Y)) {
        window.set_position(PhysicalPosition::new(x, y));
    }
    if config::get_or(&File::State, key::WINDOW_MAXIMIZED, false) {
        window.set_maximized(true);
    }

    let weak = main_window.as_weak();
    let _ = slint::spawn_local(async move {
        let Some(w) = weak.upgrade() else { return };
        if w.window().winit_window().await.is_ok() {
            keep_on_screen(w.window());
        }
    });
}

fn keep_on_screen(window: &slint::Window) {
    if window.is_maximized() {
        return;
    }
    let position = window.position();
    let size = window.size();
    let Some((all, primary)) = window.with_winit_window(|winit| {
        let all = winit.available_monitors().map(|m| area(&m)).collect::<Vec<_>>();
        let primary = winit.primary_monitor().or_else(|| winit.current_monitor()).map(|m| area(&m));
        (all, primary)
    }) else {
        return;
    };

    let visible = all.iter().any(|(at, area)| {
        let width = (position.x + size.width as i32).min(at.x + area.width as i32) - position.x.max(at.x);
        let height = (position.y + VISIBLE_HEIGHT).min(at.y + area.height as i32) - position.y.max(at.y);
        width >= VISIBLE_WIDTH && height >= VISIBLE_HEIGHT
    });
    if visible {
        return;
    }
    if let Some(monitor) = primary.or_else(|| all.first().copied()) {
        center(window, size, monitor);
    }
}

fn reset_size(window: &slint::Window) {
    if window.is_maximized() {
        window.set_maximized(false);
    }
    let width = config::default::<f32>(&File::State, key::WINDOW_WIDTH).unwrap_or(1320.0);
    let height = config::default::<f32>(&File::State, key::WINDOW_HEIGHT).unwrap_or(792.0);
    let size = LogicalSize::new(width, height).to_physical(window.scale_factor());
    let monitor = window.with_winit_window(|winit| winit.current_monitor().or_else(|| winit.primary_monitor()).map(|m| area(&m))).flatten();
    match monitor {
        Some(monitor) => center(window, size, monitor),
        None => window.set_size(size),
    }
}

fn area(monitor: &MonitorHandle) -> (PhysicalPosition, PhysicalSize) {
    let (at, size) = (monitor.position(), monitor.size());
    (PhysicalPosition::new(at.x, at.y), PhysicalSize::new(size.width, size.height))
}

fn center(window: &slint::Window, size: PhysicalSize, (at, area): (PhysicalPosition, PhysicalSize)) {
    let fitted = PhysicalSize::new(size.width.min(area.width), size.height.min(area.height));
    if fitted != window.size() {
        window.set_size(fitted);
    }
    window.set_position(PhysicalPosition::new(
        at.x + (area.width - fitted.width) as i32 / 2,
        at.y + (area.height - fitted.height) as i32 / 2,
    ));
}

fn remember(main_window: &MainWindow) {
    let window = main_window.window();
    if !main_window.global::<Preferences>().get_save_window_size() || !window.is_visible() || window.is_minimized() {
        return;
    }
    let maximized = window.is_maximized();
    config::set(&File::State, key::WINDOW_MAXIMIZED, maximized);
    if maximized {
        return;
    }
    let size = window.size().to_logical(window.scale_factor());
    let position = window.position();
    config::set(&File::State, key::WINDOW_WIDTH, size.width.round() as i32);
    config::set(&File::State, key::WINDOW_HEIGHT, size.height.round() as i32);
    config::set(&File::State, key::WINDOW_X, position.x);
    config::set(&File::State, key::WINDOW_Y, position.y);
}

#[cfg(windows)]
fn steady_resize(winit: &slint::winit_030::winit::window::Window) {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    let Ok(handle) = winit.window_handle() else { return };
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        unsafe { SetWindowSubclass(handle.hwnd.get() as _, Some(resize_proc), 0xA0B0, 0) };
    }
}

#[cfg(windows)]
thread_local! {
    static SIZING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(windows)]
unsafe extern "system" fn resize_proc(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::Graphics::Dwm::DwmFlush;
    use windows_sys::Win32::Graphics::Gdi::{RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsZoomed, NCCALCSIZE_PARAMS, WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_NCCALCSIZE, WM_SIZE, WVR_VALIDRECTS};
    match msg {
        WM_ENTERSIZEMOVE => SIZING.set(true),
        WM_EXITSIZEMOVE => SIZING.set(false),
        _ => {}
    }
    let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
    if msg == WM_SIZE && SIZING.get() {
        unsafe {
            RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
            DwmFlush();
        }
        return result;
    }
    if msg != WM_NCCALCSIZE || wparam == 0 || result != 0 || unsafe { IsZoomed(hwnd) } != 0 {
        return result;
    }
    let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
    let client = params.rgrc[0];
    let pixel = windows_sys::Win32::Foundation::RECT { left: client.left, top: client.top, right: client.left + 1, bottom: client.top + 1 };
    params.rgrc[1] = pixel;
    params.rgrc[2] = pixel;
    WVR_VALIDRECTS as isize
}

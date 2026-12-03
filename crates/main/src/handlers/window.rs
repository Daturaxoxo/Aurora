use crate::{MainWindow, Preferences};
use shared::config::{self, File, key};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, LogicalSize, PhysicalPosition, Timer, TimerMode};
use std::time::Duration;

const REMEMBER_INTERVAL: Duration = Duration::from_millis(500);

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

    let timer = Timer::default();
    let weak = main_window.as_weak();
    timer.start(TimerMode::Repeated, REMEMBER_INTERVAL, move || {
        if let Some(w) = weak.upgrade() {
            remember(&w);
        }
    });
    timer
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

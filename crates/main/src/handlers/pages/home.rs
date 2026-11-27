use crate::{MainWindow, Session};
use chrono::{Datelike, Local, Timelike};
use slint::{ComponentHandle, Timer, TimerMode};
use std::time::Duration;

// [PUBLIC]
pub fn register(main_window: &MainWindow) -> Timer {
    update_clock(main_window);
    let weak = main_window.as_weak();
    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(w) = weak.upgrade() {
            update_clock(&w);
        }
    });
    clock
}

// [PRIVATE]
fn update_clock(main_window: &MainWindow) {
    let now = Local::now();
    let session = main_window.global::<Session>();
    if session.get_minute() == now.minute() as i32 && session.get_hour() == now.hour() as i32 {
        return;
    }
    session.set_hour(now.hour() as i32);
    session.set_minute(now.minute() as i32);
    session.set_weekday(now.weekday().num_days_from_monday() as i32);
    session.set_day(now.day() as i32);
    session.set_month(now.month0() as i32);
}

use crate::{MainWindow, Preferences, Session, Strings};
use jiff::ZonedDateTime;
use jiff::civil::Weekday;
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::Duration;

// [PUBLIC]
pub fn register(main_window: &MainWindow) -> Timer {
    let weak = main_window.as_weak();
    main_window.global::<Session>().on_pick_greeting(move || {
        if let Some(w) = weak.upgrade() {
            pick_greeting(&w);
        }
    });

    update_clock(main_window);
    pick_greeting(main_window);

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
    let now = ZonedDateTime::now();
    let session = main_window.global::<Session>();
    if session.get_minute() == now.minute() as i32 && session.get_hour() == now.hour() as i32 {
        return;
    }
    session.set_hour(now.hour() as i32);
    session.set_minute(now.minute() as i32);
    session.set_weekday(now.weekday().since(Weekday::Monday) as i32);
    session.set_day(now.day() as i32);
    session.set_month((now.month() - 1) as i32);

    let period = period(now.hour());
    if session.get_period() != period {
        session.set_period(period);
        pick_greeting(main_window);
    }
}

fn period(hour: i8) -> i32 {
    match hour {
        5..=11 => 0,
        12..=17 => 1,
        18..=22 => 2,
        _ => 3,
    }
}

// i know this code is sloppy/weird, should be improved later on (if you can wapr!!!!! <3<3<3!!!!! -datura)
fn pick_greeting(main_window: &MainWindow) {
    let strings = main_window.global::<Strings>();
    let session = main_window.global::<Session>();
    let has_name = !main_window
        .global::<Preferences>()
        .get_preferred_name()
        .is_empty();
    let greetings = match session.get_period() {
        0 => strings.get_greetings_morning(),
        1 => strings.get_greetings_afternoon(),
        2 => strings.get_greetings_evening(),
        _ => strings.get_greetings_late(),
    };
    let choices: Vec<usize> = greetings
        .iter()
        .enumerate()
        .filter(|(_, greeting)| has_name || !greeting.named)
        .map(|(index, _)| index)
        .collect();
    if choices.is_empty() {
        return;
    }
    let seed = RandomState::new().build_hasher().finish() as usize;
    session.set_greeting(choices[seed % choices.len()] as i32);
}

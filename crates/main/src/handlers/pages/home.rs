use crate::{Activity, MainWindow, Preferences, Session, Strings};
use jiff::civil::Weekday;
use jiff::{ToSpan, ZonedDateTime};
use shared::config::{self, File, key};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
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
    show_activity(main_window);

    let weak = main_window.as_weak();
    let clock = Timer::default();
    clock.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(w) = weak.upgrade() {
            update_clock(&w);
        }
    });
    clock
}

pub fn record_launch(main_window: &MainWindow) {
    let (week, today) = current_week();
    let mut launches = launches(&week);
    launches[today] += 1;
    config::set(&File::State, key::ACTIVITY_WEEK, week);
    config::set(&File::State, key::ACTIVITY_LAUNCHES, launches);
    show_activity(main_window);
}

// [PRIVATE]
fn current_week() -> (String, usize) {
    let today = ZonedDateTime::now().date();
    let weekday = today.weekday().since(Weekday::Monday);
    let monday = today.saturating_sub(weekday.days());
    (monday.to_string(), weekday as usize)
}

fn launches(week: &str) -> [i32; 7] {
    let stored: String = config::get(&File::State, key::ACTIVITY_WEEK).unwrap_or_default();
    if stored != week {
        return [0; 7];
    }
    config::get(&File::State, key::ACTIVITY_LAUNCHES).unwrap_or_default()
}

fn show_activity(main_window: &MainWindow) {
    let launches = launches(&current_week().0);
    let activity = main_window.global::<Activity>();
    activity.set_peak(launches.iter().copied().max().unwrap_or(0));
    activity.set_total(launches.iter().sum());
    activity.set_week(ModelRc::new(VecModel::from(launches.to_vec())));
}

fn update_clock(main_window: &MainWindow) {
    let now = ZonedDateTime::now();
    let session = main_window.global::<Session>();
    if session.get_minute() == now.minute() as i32 && session.get_hour() == now.hour() as i32 {
        return;
    }
    session.set_hour(now.hour() as i32);
    session.set_minute(now.minute() as i32);
    session.set_weekday(now.weekday().since(Weekday::Monday) as i32);
    if session.get_day() != now.day() as i32 {
        session.set_day(now.day() as i32);
        show_activity(main_window);
    }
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

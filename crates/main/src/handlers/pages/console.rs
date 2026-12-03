use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use crate::handlers::shortcuts;
use crate::{Console, ConsoleWindow, LogLevel, LogRow, MainWindow, Menu, Preferences, Theme};
use log::{Level, error};
use shared::logging::{LOG_BUFFER_CAPACITY, LogEntry, for_each_log_since};
use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};
type Slot = Rc<RefCell<Option<ConsoleWindow>>>;

fn row(entry: &LogEntry, clock_24h: bool) -> LogRow {
    let level = match entry.level {
        Level::Error => LogLevel::Error,
        Level::Warn => LogLevel::Warn,
        Level::Info => LogLevel::Info,
        Level::Debug => LogLevel::Debug,
        Level::Trace => LogLevel::Trace,
    };

    LogRow {
        time: entry
            .local
            .strftime(if clock_24h { "%H:%M:%S" } else { "%-I:%M:%S %p" })
            .to_string()
            .into(),
        level,
        source: entry.module.as_str().into(),
        message: entry.message.lines().collect::<Vec<_>>().join("  ").into(),
    }
}

macro_rules! mirror {
    ($from:expr, $to:expr, $($get:ident => $set:ident),* $(,)?) => {
        $(
            let value = $from.$get();
            if $to.$get() != value {
                $to.$set(value);
            }
        )*
    };
}

fn mirror_filters(from: &Console, to: &Console) {
    mirror!(from, to, get_query => set_query, get_source => set_source);
    to.set_levels(from.get_levels());
}

fn mirror_appearance(main: &MainWindow, window: &ConsoleWindow) {
    let (from, to) = (main.global::<Preferences>(), window.global::<Preferences>());
    mirror!(from, to,
        get_font => set_font,
        get_clock_24h => set_clock_24h,
        get_frosted_glass => set_frosted_glass,
        get_window_radius => set_window_radius,
        get_window_border => set_window_border,
        get_border_colour => set_border_colour,
    );

    let (from, to) = (main.global::<Theme>(), window.global::<Theme>());
    mirror!(from, to, get_image => set_image, get_image_frosted => set_image_frosted);
}

fn close(main: &MainWindow, slot: &Slot) {
    let console = main.global::<Console>();
    if console.get_detached()
        && let Some(window) = slot.borrow().as_ref()
    {
        mirror_filters(&window.global::<Console>(), &console);
        let _ = window.hide();
    }
    console.set_detached(false);
    console.set_open(false);
}

fn create(main: &MainWindow, slot: &Slot) -> Option<ConsoleWindow> {
    let window = match ConsoleWindow::new() {
        Ok(window) => window,
        Err(e) => {
            error!("Failed to create the console window: {e}");
            return None;
        }
    };

    let weak = main.as_weak();
    let rc = Rc::downgrade(slot);
    window.global::<Console>().on_close(move || {
        if let (Some(main), Some(slot)) = (weak.upgrade(), rc.upgrade()) {
            close(&main, &slot);
        }
    });

    let weak = main.as_weak();
    let rc = Rc::downgrade(slot);
    window.window().on_close_requested(move || {
        if let (Some(main), Some(slot)) = (weak.upgrade(), rc.upgrade()) {
            close(&main, &slot);
        }
        CloseRequestResponse::HideWindow
    });

    let own = window.as_weak();
    shortcuts::listen(window.window(), main.as_weak(), move |_| {
        own.upgrade().is_some_and(|w| !w.global::<Menu>().get_open())
    });

    Some(window)
}

fn detach(main: &MainWindow, slot: &Slot) {
    if slot.borrow().is_none() {
        let Some(window) = create(main, slot) else {
            return;
        };
        *slot.borrow_mut() = Some(window);
    }

    let slot = slot.borrow();
    let Some(window) = slot.as_ref() else {
        return;
    };

    let console = main.global::<Console>();
    let own = window.global::<Console>();
    own.set_rows(console.get_rows());
    own.set_sources(console.get_sources());
    mirror_filters(&console, &own);
    mirror_appearance(main, window);

    console.set_detached(true);
    console.set_open(true);
    if let Err(e) = window.show() {
        error!("Failed to show the console window: {e}");
        console.set_detached(false);
        console.set_open(false);
    }
}

pub fn register(main_window: &MainWindow) -> Timer {
    let rows = Rc::new(VecModel::<LogRow>::default());
    let slot: Slot = Rc::new(RefCell::new(None));
    let console = main_window.global::<Console>();
    console.set_rows(ModelRc::from(rows.clone()));
    let weak = main_window.as_weak();
    let rc = slot.clone();
    console.on_toggle(move || {
        let Some(main) = weak.upgrade() else {
            return;
        };
        let console = main.global::<Console>();
        if console.get_open() {
            close(&main, &rc);
        } else if main.global::<Preferences>().get_separate_console() {
            detach(&main, &rc);
        } else {
            console.set_open(true);
        }
    });

    let weak = main_window.as_weak();
    let rc = slot.clone();
    console.on_close(move || {
        if let Some(main) = weak.upgrade() {
            close(&main, &rc);
        }
    });

    let weak = main_window.as_weak();
    let rc = slot.clone();
    console.on_pop_out(move || {
        if let Some(main) = weak.upgrade() {
            detach(&main, &rc);
        }
    });

    let rc = slot.clone();
    main_window.window().on_close_requested(move || {
        if let Some(window) = rc.borrow().as_ref() {
            let _ = window.hide();
        }
        CloseRequestResponse::HideWindow
    });

    let weak = main_window.as_weak();
    let mut cursor = 0;
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(200), move || {
        let Some(main) = weak.upgrade() else {
            return;
        };
        let console = main.global::<Console>();
        if !console.get_open() {
            return;
        }

        if console.get_detached()
            && let Some(window) = slot.borrow().as_ref()
        {
            mirror_appearance(&main, window);
        }

        let clock_24h = main.global::<Preferences>().get_clock_24h();
        let mut fresh = Vec::new();
        cursor = for_each_log_since(cursor, |entry| fresh.push(row(entry, clock_24h)));
        if fresh.is_empty() {
            return;
        }

        rows.extend(fresh);
        let overflow = rows.row_count().saturating_sub(LOG_BUFFER_CAPACITY);
        if overflow > 0 {
            let kept: Vec<LogRow> = rows.iter().skip(overflow).collect();
            rows.set_vec(kept);
        }
    });

    timer
}

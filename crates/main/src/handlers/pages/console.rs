use crate::handlers::{language, shortcuts, sounds, window};
use crate::{
    Console, ConsoleWindow, LogLevel, LogRow, MainWindow, Menu, MenuOption, Preferences, Sounds,
    Strings, Theme,
};
use log::{Level, error};
use shared::logging::{LOG_BUFFER_CAPACITY, LogEntry, for_each_log_since};
use slint::{
    CloseRequestResponse, ComponentHandle, FilterModel, Model, ModelRc, Timer, TimerMode, VecModel,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
type Shown = FilterModel<Rc<VecModel<LogRow>>, Box<dyn Fn(&LogRow) -> bool>>;
const LABELS: [&str; 5] = ["ERROR", "WARN", "INFO", "DEBUG", "TRACE"];

fn index(level: LogLevel) -> usize {
    match level {
        LogLevel::Error => 0,
        LogLevel::Warn => 1,
        LogLevel::Info => 2,
        LogLevel::Debug => 3,
        LogLevel::Trace => 4,
    }
}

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
            .strftime(if clock_24h {
                "%H:%M:%S"
            } else {
                "%-I:%M:%S %p"
            })
            .to_string()
            .into(),
        level,
        source: entry.module.as_str().into(),
        message: entry.message.lines().collect::<Vec<_>>().join("  ").into(),
        full: entry.message.as_str().into(),
    }
}

struct Filter {
    query: String,
    levels: [bool; 5],
    source: Option<String>,
}

impl Filter {
    fn accepts(&self, row: &LogRow) -> bool {
        self.levels[index(row.level)]
            && self
                .source
                .as_deref()
                .is_none_or(|source| row.source == source)
            && (self.query.is_empty()
                || row.message.to_lowercase().contains(&self.query)
                || row.source.to_lowercase().contains(&self.query))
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
        get_icon_colour => set_icon_colour,
        get_animations => set_animations,
        get_animation_speed => set_animation_speed,
        get_always_on_top => set_always_on_top,
        get_window_resizing => set_window_resizing,
    );
    window::resizable(window.window(), from.get_window_resizing());

    let (from, to) = (main.global::<Theme>(), window.global::<Theme>());
    mirror!(from, to,
        get_image => set_image,
        get_image_frosted => set_image_frosted,
        get_background_top => set_background_top,
        get_background_bottom => set_background_bottom,
        get_border_top => set_border_top,
        get_border_bottom => set_border_bottom,
        get_shadow => set_shadow,
        get_primary_text => set_primary_text,
        get_secondary_text => set_secondary_text,
        get_surface => set_surface,
        get_backdrop => set_backdrop,
        get_scrim_top => set_scrim_top,
        get_scrim_bottom => set_scrim_bottom,
        get_accent => set_accent,
        get_accent_strong => set_accent_strong,
        get_danger => set_danger,
        get_warning => set_warning,
        get_success => set_success,
        get_favorite => set_favorite,
        get_overhaul => set_overhaul,
        get_adjustment => set_adjustment,
    );

    let loaded = language::loaded();
    if window.global::<Preferences>().get_language() != loaded {
        language::apply(window);
        window.global::<Preferences>().set_language(loaded);
    }
}

struct State {
    main: slint::Weak<MainWindow>,
    window: RefCell<Option<ConsoleWindow>>,
    rows: Rc<VecModel<LogRow>>,
    shown: Rc<Shown>,
    filter: Rc<RefCell<Filter>>,
    names: RefCell<Vec<String>>,
    sources: Rc<VecModel<MenuOption>>,
    clipboard: RefCell<Option<arboard::Clipboard>>,
    language: Cell<i32>,
}

fn bind(
    state: &Rc<State>,
    action: impl Fn(&Rc<State>, &MainWindow) + 'static,
) -> impl Fn() + 'static {
    let weak = Rc::downgrade(state);
    move || {
        if let Some(state) = weak.upgrade()
            && let Some(main) = state.main.upgrade()
        {
            action(&state, &main);
        }
    }
}

impl State {
    fn new(main: &MainWindow) -> Rc<Self> {
        let rows = Rc::new(VecModel::<LogRow>::default());
        let filter = Rc::new(RefCell::new(Filter {
            query: String::new(),
            levels: [true; 5],
            source: None,
        }));
        let rule = filter.clone();
        let accepts: Box<dyn Fn(&LogRow) -> bool> = Box::new(move |row| rule.borrow().accepts(row));

        Rc::new(Self {
            main: main.as_weak(),
            window: RefCell::new(None),
            shown: Rc::new(FilterModel::new(rows.clone(), accepts)),
            rows,
            filter,
            names: RefCell::new(Vec::new()),
            sources: Rc::new(VecModel::default()),
            clipboard: RefCell::new(None),
            language: Cell::new(language::loaded()),
        })
    }

    fn apply(&self, console: &Console) {
        let mut levels = [true; 5];
        for (slot, on) in levels.iter_mut().zip(console.get_levels().iter()) {
            *slot = on;
        }
        let source = usize::try_from(console.get_source())
            .ok()
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| self.names.borrow().get(index).cloned());

        *self.filter.borrow_mut() = Filter {
            query: console.get_query().to_lowercase(),
            levels,
            source,
        };
        self.shown.reset();
    }

    fn apply_detached(&self) {
        if let Some(window) = self.window.borrow().as_ref() {
            self.apply(&window.global::<Console>());
        }
    }

    fn refresh_sources(&self, main: &MainWindow) {
        let names = self.names.borrow();
        let all = MenuOption {
            text: main.global::<Strings>().get_console_all_sources(),
            ..Default::default()
        };
        let options = std::iter::once(all).chain(names.iter().map(|name| MenuOption {
            text: name.as_str().into(),
            ..Default::default()
        }));
        self.sources.set_vec(options.collect::<Vec<_>>());

        let selected = self
            .filter
            .borrow()
            .source
            .as_ref()
            .and_then(|source| names.iter().position(|name| name == source));
        let index = selected.map_or(0, |index| index as i32 + 1);
        main.global::<Console>().set_source(index);
        if let Some(window) = self.window.borrow().as_ref() {
            window.global::<Console>().set_source(index);
        }
    }

    fn clear(&self) {
        self.rows.clear();
    }

    fn copy(&self) {
        let text = self
            .shown
            .iter()
            .map(|row| {
                format!(
                    "[{} {:<5} {}] {}",
                    row.time,
                    LABELS[index(row.level)],
                    row.source,
                    row.full
                )
            })
            .collect::<Vec<_>>()
            .join("\n");

        let mut clipboard = self.clipboard.borrow_mut();
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new()
                .inspect_err(|e| error!("Failed to open the clipboard: {e}"))
                .ok();
        }
        if let Some(clipboard) = clipboard.as_mut()
            && let Err(e) = clipboard.set_text(text)
        {
            error!("Failed to copy console logs: {e}");
        }
    }

    fn push(&self, fresh: Vec<LogRow>, main: &MainWindow) {
        let mut added = false;
        for row in &fresh {
            let mut names = self.names.borrow_mut();
            if let Err(at) = names.binary_search_by(|name| name.as_str().cmp(row.source.as_str())) {
                names.insert(at, row.source.to_string());
                added = true;
            }
        }
        if added {
            self.refresh_sources(main);
        }

        self.rows.extend(fresh);
        let overflow = self.rows.row_count().saturating_sub(LOG_BUFFER_CAPACITY);
        if overflow > 0 {
            self.rows
                .set_vec(self.rows.iter().skip(overflow).collect::<Vec<_>>());
        }
    }

    fn poll(&self, main: &MainWindow, cursor: u64) -> u64 {
        let loaded = language::loaded();
        if self.language.replace(loaded) != loaded {
            self.refresh_sources(main);
        }

        let console = main.global::<Console>();
        if !console.get_open() {
            return cursor;
        }

        if console.get_detached()
            && let Some(window) = self.window.borrow().as_ref()
        {
            mirror_appearance(main, window);
        }

        let clock_24h = main.global::<Preferences>().get_clock_24h();
        let mut fresh = Vec::new();
        let cursor = for_each_log_since(cursor, |entry| fresh.push(row(entry, clock_24h)));
        if !fresh.is_empty() {
            self.push(fresh, main);
        }
        cursor
    }

    fn toggle(self: &Rc<Self>, main: &MainWindow) {
        let console = main.global::<Console>();
        if console.get_open() {
            self.close(main);
        } else if main.global::<Preferences>().get_separate_console() {
            self.detach(main);
        } else {
            console.set_open(true);
        }
    }

    fn close(&self, main: &MainWindow) {
        let console = main.global::<Console>();
        if console.get_detached() {
            self.hide();
            if let Some(window) = self.window.borrow().as_ref() {
                mirror_filters(&window.global::<Console>(), &console);
            }
        }
        console.set_detached(false);
        console.set_open(false);
    }

    fn hide(&self) {
        if let Some(window) = self.window.borrow().as_ref() {
            let _ = window.hide();
        }
    }

    fn create(self: &Rc<Self>, main: &MainWindow) -> Option<ConsoleWindow> {
        let window = ConsoleWindow::new()
            .inspect_err(|e| error!("Failed to create the console window: {e}"))
            .ok()?;
        window.global::<Preferences>().set_language(-1);
        let console = window.global::<Console>();
        console.set_rows(ModelRc::from(self.shown.clone()));
        console.set_sources(ModelRc::from(self.sources.clone()));
        console.on_clear(bind(self, |state, _| state.clear()));
        console.on_copy(bind(self, |state, _| state.copy()));
        console.on_filter_changed(bind(self, |state, _| state.apply_detached()));
        console.on_close(bind(self, |state, main| state.close(main)));
        window
            .global::<Sounds>()
            .on_play(sounds::player_for(main.as_weak()));

        let close = bind(self, |state, main| state.close(main));
        window.window().on_close_requested(move || {
            close();
            CloseRequestResponse::HideWindow
        });

        let own = window.as_weak();
        shortcuts::listen(window.window(), main.as_weak(), move |_| {
            own.upgrade()
                .is_some_and(|w| !w.global::<Menu>().get_open())
        });

        Some(window)
    }

    fn detach(self: &Rc<Self>, main: &MainWindow) {
        if self.window.borrow().is_none() {
            let Some(window) = self.create(main) else {
                return;
            };
            *self.window.borrow_mut() = Some(window);
        }

        let window = self.window.borrow();
        let Some(window) = window.as_ref() else {
            return;
        };

        let console = main.global::<Console>();
        mirror_filters(&console, &window.global::<Console>());
        mirror_appearance(main, window);

        console.set_detached(true);
        console.set_open(true);
        if let Err(e) = window.show() {
            error!("Failed to show the console window: {e}");
            console.set_detached(false);
            console.set_open(false);
        }
    }
}

pub fn register(main_window: &MainWindow) -> Timer {
    let state = State::new(main_window);
    let console = main_window.global::<Console>();
    console.set_rows(ModelRc::from(state.shown.clone()));
    console.set_sources(ModelRc::from(state.sources.clone()));
    state.refresh_sources(main_window);
    state.apply(&console);

    console.on_clear(bind(&state, |state, _| state.clear()));
    console.on_copy(bind(&state, |state, _| state.copy()));
    console.on_filter_changed(bind(&state, |state, main| {
        state.apply(&main.global::<Console>())
    }));
    console.on_toggle(bind(&state, |state, main| state.toggle(main)));
    console.on_close(bind(&state, |state, main| state.close(main)));
    console.on_pop_out(bind(&state, |state, main| state.detach(main)));

    let hide = bind(&state, |state, _| state.hide());
    main_window.window().on_close_requested(move || {
        hide();
        CloseRequestResponse::HideWindow
    });

    let mut cursor = 0;
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(200), move || {
        if let Some(main) = state.main.upgrade() {
            cursor = state.poll(&main, cursor);
        }
    });

    timer
}

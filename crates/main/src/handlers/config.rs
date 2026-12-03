use crate::handlers::colors;
use crate::{Config, HomeLayout, MainWindow, Preferences, Typography};
use shared::config::{self, File, Value, key};
use slint::{Color, ComponentHandle, Model, SharedString, Timer, TimerMode};
use std::cell::RefCell;
use std::time::Duration;
const SAVE_INTERVAL: Duration = Duration::from_millis(250);

struct Field {
    key: &'static str,
    read: fn(&MainWindow) -> Option<Value>,
    write: fn(&MainWindow, Value),
}

struct State {
    fields: Vec<Field>,
    baseline: Vec<Option<Value>>,
    last: Vec<Option<Value>>,
    _timer: Timer,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

macro_rules! bind {
    ($($global:ident { $($key:ident => $prop:ident,)* })*) => {
        pastey::paste! {
            vec![$($(Field {
                key: key::$key,
                read: |w| Stored::encode(w.global::<$global>().[<get_ $prop>](), w, key::$key),
                write: |w, value| {
                    if let Some(value) = Stored::decode(value, w, key::$key) {
                        w.global::<$global>().[<set_ $prop>](value);
                    }
                },
            },)*)*]
        }
    };
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let fields = fields();
    let baseline = fields.iter().map(|field| config::default(&File::Settings, field.key).or_else(|| (field.read)(main_window))).collect();
    for field in &fields {
        if let Some(value) = config::get::<Value>(&File::Settings, field.key) {
            (field.write)(main_window, value);
        }
    }
    let last = fields.iter().map(|field| (field.read)(main_window)).collect();

    let timer = Timer::default();
    let weak = main_window.as_weak();
    timer.start(TimerMode::Repeated, SAVE_INTERVAL, move || {
        if let Some(w) = weak.upgrade() {
            save(&w);
        }
    });

    STATE.with_borrow_mut(|state| *state = Some(State { fields, baseline, last, _timer: timer }));
}

pub fn close(main_window: &MainWindow) {
    save(main_window);
    config::flush();
}

// [PRIVATE]
fn save(main_window: &MainWindow) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        for (i, field) in state.fields.iter().enumerate() {
            let current = (field.read)(main_window);
            if current == state.last[i] {
                continue;
            }
            match &current {
                Some(value) if Some(value) != state.baseline[i].as_ref() => config::set(&File::Settings, field.key, value),
                _ => config::remove(&File::Settings, field.key),
            }
            state.last[i] = current;
        }
    });
}

fn fields() -> Vec<Field> {
    bind! {
        Preferences {
            LANGUAGE => language,
            ALWAYS_ON_TOP => always_on_top,
            WINDOW_RESIZING => window_resizing,
            SAVE_WINDOW_SIZE => save_window_size,
            TRAY_ON_CLOSE => tray_on_close,
            EXIT_AFTER_GAME => exit_after_game,
            CONFIRM_CLOSE_PLAYING => confirm_close_playing,
            CONFIRM_MOD_DELETION => confirm_mod_deletion,
            APP_NOTIFICATION_DURATION => app_notification_duration,
            WINDOWS_NOTIFICATIONS => windows_notifications,
            WINDOWS_NOTIFICATION_DURATION => windows_notification_duration,
            PREFERRED_NAME => preferred_name,
            CLOCK_24H => clock_24h,
            SIDEBAR_COMPACT => sidebar_compact,

            THEME => theme,
            ICON_COLOUR => icon_colour,
            FONT => font,
            BACKGROUND => background,
            MAC_BUTTONS => mac_buttons,
            SHOW_APP_NAME => show_app_name,
            SHOW_APP_VERSION => show_app_version,
            WINDOW_RADIUS => window_radius,
            WINDOW_BORDER => window_border,
            BORDER_COLOUR => border_colour,
            BACKGROUND_WHOLE_WINDOW => background_whole_window,
            FROSTED_GLASS => frosted_glass,
            FROST_BLUR => frost_blur,
            BANNER_CLOCK => banner_clock,
            BANNER_DRIFT => banner_drift,
            HOME_LAYOUT => home_layout,
            ANIMATIONS => animations,
            ANIMATION_SPEED => animation_speed,
            BUTTON_SOUND => button_sound,

            ADVANCED_OPTIONS => advanced_options,
            SEPARATE_CONSOLE => separate_console,
        }
        Config {
            GAME_TOASTS => game_toasts,

            RICH_PRESENCE => rich_presence,
            MINIMAL_PRESENCE => minimal_presence,
            PRESENCE_IDLE => presence_idle,
            PRESENCE_MANAGING => presence_managing,
            PRESENCE_BROWSING => presence_browsing,
            PRESENCE_GAMING => presence_gaming,

            AUTO_UPDATE => auto_update,
            UPDATE_CHANNEL => update_channel,

            ONLINE => online,
            MINIMAL_ALLOWANCE => minimal_allowance,
            USE_PROXIES => use_proxies,
            RETRY_ON_FAILURE => retry_on_failure,
            RETRY_COUNT => retry_count,
            CONNECTION_TIMEOUT => connection_timeout,
            DOWNLOAD_ROUTING => download_routing,
            SPLIT_CONNECTION => split_connection,

            GAME_DIRECTORY => game_directory,
            PATH_FINDING => path_finding,
            LOADER_PROVIDER => loader_provider,
            LOADER_PROXY => loader_proxy,
            MOD_LOADING => mod_loading,
            SKIP_VERSION_CHECKS => skip_version_checks,
            START_METHOD => start_method,

            ROOT_LOADING => root_loading,
            LUA_SCRIPTING => lua_scripting,
            THIRD_PARTY_MODULES => third_party_modules,
            AURORA_PLUGINS => aurora_plugins,
            DEVELOPER_TOOLS => developer_tools,

            TELEMETRY => telemetry,
            SESSION_INFO => session_info,
            CRITICAL_ERRORS => critical_errors,
            APP_DATA => app_data,

            CLEAR_LOGS_ON_EXIT => clear_logs_on_exit,
            DELETE_CACHE_ON_EXIT => delete_cache_on_exit,
        }
    }
}

fn names(w: &MainWindow, k: &str) -> Option<Vec<SharedString>> {
    let names = match k {
        key::FONT => return Some(w.global::<Typography>().get_families().iter().collect()),
        key::LOADER_PROXY => {
            let providers = config::options(&File::Settings, key::LOADER_PROVIDER, None)?;
            let provider = usize::try_from(w.global::<Config>().get_loader_provider()).ok().and_then(|index| providers.get(index).cloned());
            config::options(&File::Settings, k, provider.as_deref())?
        }
        _ => config::options(&File::Settings, k, None)?,
    };
    Some(names.into_iter().map(SharedString::from).collect())
}

trait Stored: Sized {
    fn encode(self, w: &MainWindow, k: &str) -> Option<Value>;
    fn decode(value: Value, w: &MainWindow, k: &str) -> Option<Self>;
}

impl Stored for bool {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(Value::Boolean(self))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value.as_bool()
    }
}

impl Stored for i32 {
    fn encode(self, w: &MainWindow, k: &str) -> Option<Value> {
        match names(w, k) {
            Some(names) => usize::try_from(self).ok().and_then(|index| names.get(index)).map(|name| Value::String(name.to_string())),
            None => Some(Value::Integer(self.into())),
        }
    }
    fn decode(value: Value, w: &MainWindow, k: &str) -> Option<Self> {
        match names(w, k) {
            Some(names) => names.iter().position(|name| Some(name.as_str()) == value.as_str()).and_then(|index| i32::try_from(index).ok()),
            None => value.as_integer().and_then(|value| i32::try_from(value).ok()),
        }
    }
}

impl Stored for f32 {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(if self.fract() == 0.0 && self.abs() < 1e9 { Value::Integer(self as i64) } else { Value::Float(f64::from(self)) })
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value.as_float().or_else(|| value.as_integer().map(|value| value as f64)).map(|value| value as f32).filter(|value| value.is_finite())
    }
}

impl Stored for SharedString {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(Value::String(self.into()))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value.as_str().map(SharedString::from)
    }
}

impl Stored for Color {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(Value::String(colors::hex(self, true)))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value.as_str().and_then(colors::parse)
    }
}

impl Stored for HomeLayout {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(Value::String(if self == HomeLayout::Compact { "compact" } else { "spacious" }.into()))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        match value.as_str()? {
            "compact" => Some(HomeLayout::Compact),
            "spacious" => Some(HomeLayout::Spacious),
            _ => None,
        }
    }
}

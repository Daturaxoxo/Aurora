use crate::handlers::{colors, shortcuts, themes};
use crate::{
    Browser, ColorText, Config, Console, HomeLayout, Hotkey, LANGUAGES, MainWindow, Modules,
    Preferences, Shortcuts, Theme, Typography,
};
use crate::{Games, MenuOption, Strings};
use shared::config::{self, File, Value, key};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::time::Duration;
const SAVE_INTERVAL: Duration = Duration::from_millis(250);

enum Scope {
    Settings,
    State,
    Game,
}

struct Field {
    scope: Scope,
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
    ($($global:ident in $scope:ident { $($key:ident => $prop:ident,)* })*) => {
        pastey::paste! {
            vec![$($(Field {
                scope: Scope::$scope,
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

fn fields() -> Vec<Field> {
    bind! {
        Console in State {
            CONSOLE_LEVELS => levels,
        }
        ColorText in State {
            RECENT_COLOURS => recent,
        }
        Modules in State {
            NOTICE_UAL_MODULES => ual_notice,
        }
        Browser in State {
            BROWSER_HIDE_NSFW => hide_nsfw,
        }
        Preferences in Settings {
            LANGUAGE => language,
            ALWAYS_ON_TOP => always_on_top,
            WINDOW_RESIZING => window_resizing,
            SAVE_WINDOW_SIZE => save_window_size,
            SOFTWARE_RENDERING => software_rendering,
            TRAY_ON_CLOSE => tray_on_close,
            EXIT_AFTER_GAME => exit_after_game,
            CONFIRM_CLOSE_PLAYING => confirm_close_playing,
            CONFIRM_MOD_DELETION => confirm_mod_deletion,
            APP_NOTIFICATIONS => app_notifications,
            APP_NOTIFICATION_DURATION => app_notification_duration,
            TOAST_POSITION => toast_position,
            TOAST_STACKING => toast_stacking,
            TOAST_SOUND => toast_sound,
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
            MAC_REAL_LAYOUT => mac_real_layout,
            MAC_COLOURS => mac_colours,
            SHOW_APP_NAME => show_app_name,
            SHOW_APP_VERSION => show_app_version,
            WINDOW_RADIUS => window_radius,
            WINDOW_BORDER => window_border,
            BORDER_COLOUR => border_colour,
            BACKGROUND_WHOLE_WINDOW => background_whole_window,
            FROSTED_GLASS => frosted_glass,
            FROST_BLUR => frost_blur,
            BLUR_BACKGROUND => blur_background,
            BACKGROUND_BLUR => background_blur,
            BANNER_CLOCK => banner_clock,
            ISLAND_TITLEBAR => island_titlebar,
            HOME_LAYOUT => home_layout,
            ANIMATIONS => animations,
            ANIMATION_SPEED => animation_speed,
            BUTTON_SOUND => button_sound,
            BUTTON_VOLUME => button_volume,

            ADVANCED_OPTIONS => advanced_options,
            SEPARATE_CONSOLE => separate_console,
        }
        Config in Settings {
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
            SPLIT_MULTISERVER => split_multiserver,
            SPLIT_OVERRIDE => split_override,
            SPLIT_CHUNKS => split_chunks,
            SPLIT_TRIGGER => split_trigger,

            PATH_FINDING => path_finding,
            MOD_LOADING => mod_loading,
            SKIP_VERSION_CHECKS => skip_version_checks,
            START_METHOD => start_method,

            ROOT_LOADING => root_loading,
            LUA_SCRIPTING => lua_scripting,
            THIRD_PARTY_MODULES => third_party_modules,

            TELEMETRY => telemetry,
            SESSION_INFO => session_info,
            CRITICAL_ERRORS => critical_errors,

            CLEAR_LOGS_ON_EXIT => clear_logs_on_exit,
            DELETE_CACHE_ON_EXIT => delete_cache_on_exit,
        }
        Config in Game {
            LOADER_PROVIDER => loader_provider,
            LOADER_PROXY => loader_proxy,
            GAME_DIRECTORY => game_directory,
        }
        Shortcuts in Settings {
            HOTKEYS => bindings,
        }
    }
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let weak = main_window.as_weak();
    main_window
        .global::<Games>()
        .on_change_loader(move |index| {
            let Some(w) = weak.upgrade() else { return };
            let config = w.global::<Config>();
            config.set_loader_provider(index);
            config.set_loader_proxy(0);
            loader_options(&w);
        });
    let timer = Timer::default();
    let weak = main_window.as_weak();
    timer.start(TimerMode::Repeated, SAVE_INTERVAL, move || {
        if let Some(w) = weak.upgrade() {
            save(&w, false);
        }
    });

    STATE.with_borrow_mut(|state| {
        *state = Some(State {
            fields: fields(),
            baseline: Vec::new(),
            last: Vec::new(),
            _timer: timer,
        })
    });
    load(main_window, false);
}

pub fn reload_game(main_window: &MainWindow) {
    load(main_window, true);
}

fn load(main_window: &MainWindow, game_only: bool) {
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        state.baseline.resize(state.fields.len(), None);
        state.last.resize(state.fields.len(), None);
        for (i, field) in state.fields.iter().enumerate() {
            let file = place(field);
            if game_only && !matches!(file, File::Game(_)) {
                continue;
            }
            let fallback = match field.key {
                key::LOADER_PROVIDER | key::LOADER_PROXY => names(main_window, field.key)
                    .and_then(|names| names.first().map(|name| Value::String(name.to_string()))),
                _ => config::default::<Value>(&File::Settings, field.key),
            };
            if let Some(value) = config::get::<Value>(&file, field.key).or_else(|| fallback.clone())
            {
                (field.write)(main_window, value);
            }
            let baseline = config::default(&file, field.key)
                .or(fallback)
                .or_else(|| (field.read)(main_window));
            state.baseline[i] = baseline;
            state.last[i] = (field.read)(main_window);
        }
    });
    loader_options(main_window);
}

pub fn save(main_window: &MainWindow, game_only: bool) {
    let theme = main_window.global::<Theme>();
    STATE.with_borrow_mut(|state| {
        let Some(state) = state else { return };
        for (i, field) in state.fields.iter().enumerate() {
            if game_only && !matches!(place(field), File::Game(_)) {
                continue;
            }
            let current = (field.read)(main_window);
            if current == state.last[i] {
                continue;
            }
            let file = place(field);
            let baseline = match field.key {
                key::ICON_COLOUR => theme.get_icon_colour().encode(main_window, field.key),
                key::BORDER_COLOUR => theme.get_window_border().encode(main_window, field.key),
                key::WINDOW_RADIUS => theme.get_window_border_radius().encode(main_window, field.key),
                key::WINDOW_BORDER => theme.get_window_border_thickness().encode(main_window, field.key),
                key::FONT => theme.get_font().encode(main_window, field.key),
                _ => state.baseline[i].clone(),
            };
            match &current {
                Some(value) if Some(value) != baseline.as_ref() => {
                    config::set(&file, field.key, value)
                }
                _ => config::remove(&file, field.key),
            }
            state.last[i] = current;
        }
    });
}

pub fn close(main_window: &MainWindow) {
    themes::flush();
    save(main_window, false);
    config::flush();
}

// [PRIVATE]
fn place(field: &Field) -> File {
    match field.scope {
        Scope::State => File::State,
        Scope::Game => File::game(active_game()),
        Scope::Settings if config::per_game(field.key) => File::game(active_game()),
        Scope::Settings => File::Settings,
    }
}

fn active_game() -> &'static str {
    engine::active_id().unwrap_or("unknown")
}

fn current_loader(w: &MainWindow) -> Option<&'static engine::Loader> {
    engine::active()?
        .loaders()
        .get(w.global::<Config>().get_loader_provider() as usize)
}

pub fn loader_options(w: &MainWindow) {
    use engine::ProxyKind::*;

    let Some(engine) = engine::active() else {
        return;
    };
    let Some(loader) = current_loader(w) else {
        return;
    };

    let games = w.global::<Games>();
    let strings = w.global::<Strings>();
    let providers = engine
        .loaders()
        .iter()
        .map(|loader| MenuOption {
            text: match loader.id {
                "everlight" => "Everlight",
                "ual" => "UAL",
                id => id,
            }
            .into(),
            ..Default::default()
        })
        .collect::<Vec<_>>();
    let proxies = loader
        .proxies
        .iter()
        .map(|&(name, kind)| {
            let (text, hint) = match kind {
                Recommended => (
                    strings.get_settings_proxy_recommended(),
                    strings.get_settings_proxy_recommended_hint(),
                ),
                Crash => (
                    strings.get_settings_proxy_crash(),
                    strings.get_settings_proxy_crash_hint(),
                ),
                Audio => (
                    strings.get_settings_proxy_audio(),
                    strings.get_settings_proxy_audio_hint(),
                ),
                Network => (
                    strings.get_settings_proxy_network(),
                    strings.get_settings_proxy_network_hint(),
                ),
                Display => (
                    strings.get_settings_proxy_display(),
                    strings.get_settings_proxy_display_hint(),
                ),
                Fallback => (
                    strings.get_settings_proxy_fallback(),
                    strings.get_settings_proxy_alternate_hint(),
                ),
                Legacy => (
                    strings.get_settings_proxy_legacy(),
                    strings.get_settings_proxy_alternate_hint(),
                ),
            };
            MenuOption {
                text,
                details: format!("{name}.dll · {hint}").into(),
                ..Default::default()
            }
        })
        .collect::<Vec<_>>();

    games.set_loader_providers(ModelRc::new(VecModel::from(providers)));
    games.set_loader_proxies(ModelRc::new(VecModel::from(proxies)));
    games.set_extended_proxy(
        loader
            .proxies
            .iter()
            .position(|p| p.1 == Display)
            .map_or(-1, |i| i as i32),
    );
}

fn names(w: &MainWindow, k: &str) -> Option<Vec<SharedString>> {
    let names = match k {
        key::THEME => return Some(themes::ids().into_iter().map(Into::into).collect()),
        key::FONT => return Some(w.global::<Typography>().get_families().iter().collect()),
        key::HOTKEYS => match config::default::<Value>(&File::Settings, k)? {
            Value::Table(actions) => return Some(actions.keys().map(SharedString::from).collect()),
            _ => return None,
        },
        key::LANGUAGE => {
            return Some(
                LANGUAGES
                    .iter()
                    .map(|(code, _, _)| SharedString::from(*code))
                    .collect(),
            );
        }
        key::LOADER_PROVIDER => {
            return Some(
                engine::active()?
                    .loaders()
                    .iter()
                    .map(|l| l.id.into())
                    .collect(),
            );
        }
        key::LOADER_PROXY => {
            return Some(
                current_loader(w)?
                    .proxies
                    .iter()
                    .map(|p| p.0.into())
                    .collect(),
            );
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
            Some(names) => usize::try_from(self)
                .ok()
                .and_then(|index| names.get(index))
                .map(|name| Value::String(name.to_string())),
            None => Some(Value::Integer(self.into())),
        }
    }
    fn decode(value: Value, w: &MainWindow, k: &str) -> Option<Self> {
        match names(w, k) {
            Some(names) => names
                .iter()
                .position(|name| Some(name.as_str()) == value.as_str())
                .and_then(|index| i32::try_from(index).ok())
                .or_else(|| matches!(k, key::LOADER_PROVIDER | key::LOADER_PROXY).then_some(0)),
            None => value
                .as_integer()
                .and_then(|value| i32::try_from(value).ok()),
        }
    }
}

impl Stored for f32 {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(if self.fract() == 0.0 && self.abs() < 1e9 {
            Value::Integer(self as i64)
        } else {
            Value::Float(f64::from(self))
        })
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value
            .as_float()
            .or_else(|| value.as_integer().map(|value| value as f64))
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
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
        Some(Value::String(
            if self == HomeLayout::Compact {
                "compact"
            } else {
                "spacious"
            }
            .into(),
        ))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        match value.as_str()? {
            "compact" => Some(HomeLayout::Compact),
            "spacious" => Some(HomeLayout::Spacious),
            _ => None,
        }
    }
}

impl<T: Stored + Clone + 'static> Stored for ModelRc<T> {
    fn encode(self, w: &MainWindow, k: &str) -> Option<Value> {
        let items = self
            .iter()
            .map(|item| item.encode(w, k))
            .collect::<Option<Vec<_>>>()?;
        match names(w, k) {
            Some(slots) => Some(Value::Table(
                slots
                    .iter()
                    .map(|slot| slot.to_string())
                    .zip(items)
                    .collect(),
            )),
            None => Some(Value::Array(items)),
        }
    }
    fn decode(value: Value, w: &MainWindow, k: &str) -> Option<Self> {
        let items = match (value, names(w, k)) {
            (Value::Table(mut table), Some(slots)) => slots
                .iter()
                .map(|slot| {
                    table
                        .remove(slot.as_str())
                        .or_else(|| config::default(&File::Settings, &format!("{k}.{slot}")))
                })
                .map(|item| item.and_then(|item| T::decode(item, w, k)))
                .collect::<Option<Vec<_>>>()?,
            (Value::Array(items), None) => items
                .into_iter()
                .map(|item| T::decode(item, w, k))
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        Some(ModelRc::new(VecModel::from(items)))
    }
}

impl Stored for Hotkey {
    fn encode(self, _: &MainWindow, _: &str) -> Option<Value> {
        Some(Value::String(shortcuts::format(&self)))
    }
    fn decode(value: Value, _: &MainWindow, _: &str) -> Option<Self> {
        value.as_str().map(shortcuts::parse)
    }
}

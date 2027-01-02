use log::*;
use serde::{Serialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
pub use toml::{Table, Value};

const VERSION: i64 = 1;
const SAVE_DELAY: Duration = Duration::from_millis(300);

pub mod key {
    pub const LANGUAGE: &str = "application.language";
    pub const ALWAYS_ON_TOP: &str = "application.always_on_top";
    pub const WINDOW_RESIZING: &str = "application.window_resizing";
    pub const SAVE_WINDOW_SIZE: &str = "application.save_window_size";
    pub const SOFTWARE_RENDERING: &str = "application.software_rendering";
    pub const TRAY_ON_CLOSE: &str = "application.tray_on_close";
    pub const EXIT_AFTER_GAME: &str = "application.exit_after_game";
    pub const CONFIRM_CLOSE_PLAYING: &str = "application.confirm_close_playing";
    pub const CONFIRM_MOD_DELETION: &str = "application.confirm_mod_deletion";
    pub const APP_NOTIFICATIONS: &str = "application.app_notifications";
    pub const APP_NOTIFICATION_DURATION: &str = "application.app_notification_duration";
    pub const TOAST_POSITION: &str = "application.toast_position";
    pub const TOAST_STACKING: &str = "application.toast_stacking";
    pub const TOAST_SOUND: &str = "application.toast_sound";
    pub const WINDOWS_NOTIFICATIONS: &str = "application.windows_notifications";
    pub const WINDOWS_NOTIFICATION_DURATION: &str = "application.windows_notification_duration";
    pub const PREFERRED_NAME: &str = "application.preferred_name";
    pub const CLOCK_24H: &str = "application.clock_24h";
    pub const SIDEBAR_COMPACT: &str = "application.sidebar_compact";
    pub const THEME: &str = "appearance.theme";
    pub const ICON_COLOUR: &str = "appearance.icon_colour";
    pub const FONT: &str = "appearance.font";
    pub const BACKGROUND: &str = "appearance.background";
    pub const MAC_BUTTONS: &str = "appearance.mac_buttons";
    pub const MAC_REAL_LAYOUT: &str = "appearance.mac_real_layout";
    pub const MAC_COLOURS: &str = "appearance.mac_colours";
    pub const SHOW_APP_NAME: &str = "appearance.show_app_name";
    pub const SHOW_APP_VERSION: &str = "appearance.show_app_version";
    pub const WINDOW_RADIUS: &str = "appearance.window_radius";
    pub const WINDOW_BORDER: &str = "appearance.window_border";
    pub const BORDER_COLOUR: &str = "appearance.border_colour";
    pub const BACKGROUND_WHOLE_WINDOW: &str = "appearance.background_whole_window";
    pub const FROSTED_GLASS: &str = "appearance.frosted_glass";
    pub const FROST_BLUR: &str = "appearance.frost_blur";
    pub const BLUR_BACKGROUND: &str = "appearance.blur_background";
    pub const BACKGROUND_BLUR: &str = "appearance.background_blur";
    pub const BANNER_CLOCK: &str = "appearance.banner_clock";
    pub const ISLAND_TITLEBAR: &str = "appearance.island_titlebar";
    pub const HOME_LAYOUT: &str = "appearance.home_layout";
    pub const ANIMATIONS: &str = "appearance.animations";
    pub const ANIMATION_SPEED: &str = "appearance.animation_speed";
    pub const BUTTON_SOUND: &str = "appearance.button_sound";
    pub const BUTTON_VOLUME: &str = "appearance.button_volume";
    pub const ADVANCED_OPTIONS: &str = "advanced.advanced_options";
    pub const SEPARATE_CONSOLE: &str = "advanced.separate_console";
    pub const GAME_TOASTS: &str = "application.game_toasts";
    pub const RICH_PRESENCE: &str = "discord.rich_presence";
    pub const MINIMAL_PRESENCE: &str = "discord.minimal_presence";
    pub const PRESENCE_IDLE: &str = "discord.idle";
    pub const PRESENCE_MANAGING: &str = "discord.managing";
    pub const PRESENCE_BROWSING: &str = "discord.browsing";
    pub const PRESENCE_GAMING: &str = "discord.gaming";
    pub const AUTO_UPDATE: &str = "updates.auto_update";
    pub const UPDATE_CHANNEL: &str = "updates.channel";
    pub const ONLINE: &str = "network.online";
    pub const MINIMAL_ALLOWANCE: &str = "network.minimal_allowance";
    pub const USE_PROXIES: &str = "network.use_proxies";
    pub const RETRY_ON_FAILURE: &str = "network.retry_on_failure";
    pub const RETRY_COUNT: &str = "network.retry_count";
    pub const CONNECTION_TIMEOUT: &str = "network.connection_timeout";
    pub const DOWNLOAD_ROUTING: &str = "network.download_routing";
    pub const SPLIT_CONNECTION: &str = "network.split_connection";
    pub const SPLIT_MULTISERVER: &str = "network.split_multiserver";
    pub const SPLIT_OVERRIDE: &str = "network.split_override";
    pub const SPLIT_CHUNKS: &str = "network.split_chunks";
    pub const SPLIT_TRIGGER: &str = "network.split_trigger";
    pub const DOWNLOAD_SERVERS: &str = "downloads.servers";
    pub const DOWNLOAD_SERVERS_TESTED: &str = "downloads.tested";
    pub const PATH_FINDING: &str = "engine.path_finding";
    pub const LOADER_PROVIDER: &str = "engine.loader_provider";
    pub const LOADER_PROXY: &str = "engine.loader_proxy";
    pub const MOD_LOADING: &str = "engine.mod_loading";
    pub const SKIP_VERSION_CHECKS: &str = "engine.skip_version_checks";
    pub const START_METHOD: &str = "engine.start_method";
    pub const ROOT_LOADING: &str = "security.root_loading";
    pub const LUA_SCRIPTING: &str = "security.lua_scripting";
    pub const THIRD_PARTY_MODULES: &str = "security.third_party_modules";
    pub const TELEMETRY: &str = "privacy.telemetry";
    pub const SESSION_INFO: &str = "privacy.session_info";
    pub const CRITICAL_ERRORS: &str = "privacy.critical_errors";
    pub const CLEAR_LOGS_ON_EXIT: &str = "advanced.clear_logs_on_exit";
    pub const DELETE_CACHE_ON_EXIT: &str = "advanced.delete_cache_on_exit";

    pub const WINDOW_WIDTH: &str = "window.width";
    pub const WINDOW_HEIGHT: &str = "window.height";
    pub const WINDOW_X: &str = "window.x";
    pub const WINDOW_Y: &str = "window.y";
    pub const WINDOW_MAXIMIZED: &str = "window.maximized";

    pub const ACTIVE_GAME: &str = "games.active";
    pub const GAMES_SEEN: &str = "games.seen";
    pub const ACTIVITY_WEEK: &str = "activity.week";
    pub const ACTIVITY_LAUNCHES: &str = "activity.launches";
    pub const INJECTED: &str = "injected";
    pub const CONSOLE_LEVELS: &str = "console.levels";
    pub const RECENT_COLOURS: &str = "colours.recent";
    pub const NOTICE_UAL_MODULES: &str = "notices.ual_modules";

    pub const BROWSER_HIDE_NSFW: &str = "browser.hide_nsfw";

    pub const HOTKEYS: &str = "hotkeys";

    pub const GAME_DIRECTORY: &str = "path";
    pub const LAUNCHER_PATH: &str = "launcher_path";
    pub const LUA_ENABLED: &str = "lua.enabled";
    pub const MODS_LAYOUT: &str = "mods.layout";
    pub const MODULES_ENABLED: &str = "modules.enabled";
    pub const MODULES_FILES: &str = "modules.files";
    pub const ADDONS_INSTALLED: &str = "addons.installed";
    pub const ADDONS_DISABLED: &str = "addons.disabled";
    pub const ADDONS_VARIANTS: &str = "addons.variants";

    pub const LAUNCH_OPTIONS: &str = "options";
    pub const LAUNCH_PROFILES: &str = "profiles";
}

static STORE: LazyLock<Mutex<HashMap<File, Entry>>> = LazyLock::new(Mutex::default);
static OVERRIDES: LazyLock<Mutex<HashMap<(File, String), Value>>> = LazyLock::new(Mutex::default);
static WRITING: Mutex<()> = Mutex::new(());
static FROZEN: AtomicBool = AtomicBool::new(false);
const RESET_FILES: &[&str] = &["settings.toml", "state.toml"];
const RESET_GAME_FILES: &[&str] = &["game.toml", "launch.toml"];
const RESET_FOLDERS: &[&str] = &["themes", "icons"];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum File {
    Settings,
    State,
    Game(String),
    Mods(String),
    Launch(String),
    Profiles(String),
}

struct Bundled {
    schema: Table,
    defaults: Table,
}

struct Entry {
    table: Table,
    dirty: bool,
}

// [PUBLIC]
impl File {
    pub fn game(id: &str) -> Self {
        Self::Game(id.to_string())
    }

    pub fn mods(id: &str) -> Self {
        Self::Mods(id.to_string())
    }

    pub fn launch(id: &str) -> Self {
        Self::Launch(id.to_string())
    }

    pub fn profiles(id: &str) -> Self {
        Self::Profiles(id.to_string())
    }

    pub fn path(&self) -> PathBuf {
        match self {
            Self::Settings => root().join("settings.toml"),
            Self::State => root().join("state.toml"),
            Self::Game(id) => root().join("games").join(folder(id)).join("game.toml"),
            Self::Mods(id) => root().join("games").join(folder(id)).join("mods.toml"),
            Self::Launch(id) => root().join("games").join(folder(id)).join("launch.toml"),
            Self::Profiles(id) => root().join("games").join(folder(id)).join("profiles.toml"),
        }
    }
}

pub fn root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        #[cfg(windows)]
        let base = std::env::var_os("APPDATA").map(PathBuf::from);
        #[cfg(not(windows))]
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
        base.unwrap_or_else(|| {
            warn!("could not find the config folder, using the app folder instead");
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
                .unwrap_or_default()
        })
        .join("Aurora")
    })
    .clone()
}

pub fn preload(file: File) {
    if store().contains_key(&file) {
        return;
    }
    let table = load(&file.path());
    store().entry(file).or_insert(Entry {
        table,
        dirty: false,
    });
}

pub fn get<T: DeserializeOwned>(file: &File, key: &str) -> Option<T> {
    // Prio overrides over normal config
    let stored = overrides()
        .get(&(file.clone(), key.to_string()))
        .cloned()
        .or_else(|| with_entry(file, |entry| lookup(&entry.table, key).cloned()));
    if let Some(value) = stored {
        match value.try_into() {
            Ok(value) => return Some(value),
            Err(e) => warn!(
                "{key} in {} has the wrong type, using the default: {e}",
                file.path().display()
            ),
        }
    }
    lookup(defaults(file), key)
        .cloned()
        .and_then(|value| value.try_into().ok())
}

pub fn stored(file: &File, key: &str) -> bool {
    overrides().contains_key(&(file.clone(), key.to_string()))
        || with_entry(file, |entry| lookup(&entry.table, key).is_some())
}

pub fn default<T: DeserializeOwned>(file: &File, key: &str) -> Option<T> {
    lookup(defaults(file), key)
        .cloned()
        .and_then(|value| value.try_into().ok())
}

pub fn options(file: &File, key: &str, by: Option<&str>) -> Option<Vec<String>> {
    let options = lookup(&bundled(file).schema, key)?
        .as_table()?
        .get("options")?;
    let list = match (options, by) {
        (Value::Table(lists), Some(by)) => lists.get(by)?,
        (Value::Table(_), None) => return None,
        (list, _) => list,
    };
    list.as_array()?
        .iter()
        .map(|name| name.as_str().map(String::from))
        .collect()
}

pub fn per_game(key: &str) -> bool {
    lookup(&bundled(&File::Settings).schema, key)
        .and_then(Value::as_table)
        .and_then(|entry| entry.get("per_game"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn setting<T: DeserializeOwned>(game: &str, key: &str) -> Option<T> {
    if per_game(key) {
        return get(&File::game(game), key).or_else(|| default(&File::Settings, key));
    }
    get(&File::Settings, key)
}

pub fn get_or<T: DeserializeOwned>(file: &File, key: &str, fallback: T) -> T {
    get(file, key).unwrap_or(fallback)
}

pub fn set<T: Serialize>(file: &File, key: &str, value: T) {
    let value = match Value::try_from(value) {
        Ok(value) => value,
        Err(e) => {
            error!("could not store {key} in {}: {e}", file.path().display());
            return;
        }
    };
    let changed = with_entry(file, |entry| {
        if lookup(&entry.table, key) == Some(&value) {
            return false;
        }
        insert(&mut entry.table, key, value);
        entry.dirty = true;
        true
    });
    if changed {
        schedule();
    }
}

pub fn set_override<T: Serialize>(file: &File, key: &str, value: T) {
    match Value::try_from(value) {
        Ok(value) => {
            overrides().insert((file.clone(), key.to_string()), value);
        }
        Err(e) => error!("could not override {key}: {e}"),
    }
}

pub fn remove(file: &File, key: &str) {
    let changed = with_entry(file, |entry| {
        let removed = take(&mut entry.table, key);
        entry.dirty |= removed;
        removed
    });
    if changed {
        schedule();
    }
}

pub fn reset(file: &File) {
    with_entry(file, |entry| {
        entry.table.clear();
        entry
            .table
            .insert("version".into(), Value::Integer(VERSION));
        entry.dirty = true;
    });
    schedule();
}

pub fn snapshot(file: &File) -> Table {
    with_entry(file, |entry| entry.table.clone())
}

pub fn replace(file: &File, mut table: Table) {
    with_entry(file, |entry| {
        table.insert("version".into(), Value::Integer(VERSION));
        entry.table = table;
        entry.dirty = true;
    });
    schedule();
}

pub fn reset_data(keep: &[&str]) -> bool {
    let kept: Vec<(&str, Value)> = keep
        .iter()
        .filter_map(|key| Some((*key, get::<Value>(&File::State, key)?)))
        .collect();
    // Mods in Aurora's folder would go missing if this was reset without moving them
    let loading: Vec<(File, Value)> = fs::read_dir(root().join("games"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|game| {
            let file = File::game(&game.file_name().to_string_lossy());
            let value = get::<Value>(&file, key::MOD_LOADING)?;
            Some((file, value))
        })
        .collect();
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    FROZEN.store(true, Ordering::SeqCst);
    store().clear();

    let root = root();
    let mut ok = true;
    let mut delete = |path: PathBuf| {
        let result = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if let Err(e) = result.or_else(|e| {
            if e.kind() == ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        }) {
            error!("reset: could not delete {}: {e}", path.display());
            ok = false;
        }
    };
    RESET_FILES.iter().for_each(|name| delete(root.join(name)));
    RESET_FOLDERS
        .iter()
        .for_each(|name| delete(root.join(name)));
    if let Ok(games) = fs::read_dir(root.join("games")) {
        for game in games.flatten().filter(|entry| entry.path().is_dir()) {
            RESET_GAME_FILES
                .iter()
                .for_each(|name| delete(game.path().join(name)));
        }
    }

    if !kept.is_empty() {
        let mut table = Table::new();
        table.insert("version".into(), Value::Integer(VERSION));
        kept.into_iter()
            .for_each(|(key, value)| insert(&mut table, key, value));
        if let Err(e) = write(&File::State.path(), &table) {
            error!("reset: could not keep {keep:?}: {e}");
            ok = false;
        }
    }
    for (file, value) in loading {
        let mut table = Table::new();
        table.insert("version".into(), Value::Integer(VERSION));
        insert(&mut table, key::MOD_LOADING, value);
        if let Err(e) = write(&file.path(), &table) {
            error!("reset: could not keep the mod loading method: {e}");
            ok = false;
        }
    }
    info!("reset Aurora's data");
    ok // ok // ok
}

pub fn flush() {
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    if FROZEN.load(Ordering::SeqCst) {
        return;
    }
    let pending: Vec<(File, Table)> = store()
        .iter_mut()
        .filter(|(_, entry)| entry.dirty)
        .map(|(file, entry)| {
            entry.dirty = false;
            (file.clone(), entry.table.clone())
        })
        .collect();
    for (file, table) in pending {
        let path = file.path();
        if let Err(e) = write(&path, &table) {
            error!("failed to save {}: {e}", path.display());
            if let Some(entry) = store().get_mut(&file) {
                entry.dirty = true;
            }
        }
    }
}

// [PRIVATE]
fn store() -> MutexGuard<'static, HashMap<File, Entry>> {
    STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn overrides() -> MutexGuard<'static, HashMap<(File, String), Value>> {
    OVERRIDES.lock().unwrap_or_else(PoisonError::into_inner)
}

fn with_entry<R>(file: &File, f: impl FnOnce(&mut Entry) -> R) -> R {
    let mut store = store();
    let entry = store.entry(file.clone()).or_insert_with(|| Entry {
        table: load(&file.path()),
        dirty: false,
    });
    f(entry)
}

fn defaults(file: &File) -> &'static Table {
    &bundled(file).defaults
}

fn bundled(file: &File) -> &'static Bundled {
    static BUNDLED: LazyLock<[Bundled; 6]> = LazyLock::new(|| {
        [
            parse_bundled("settings", include_str!("../defaults/settings.toml")),
            parse_bundled("state", include_str!("../defaults/state.toml")),
            parse_bundled("game", include_str!("../defaults/game.toml")),
            parse_bundled("mods", include_str!("../defaults/mods.toml")),
            parse_bundled("launch", include_str!("../defaults/launch.toml")),
            parse_bundled("profiles", include_str!("../defaults/profiles.toml")),
        ]
    });
    let index = match file {
        File::Settings => 0,
        File::State => 1,
        File::Game(_) => 2,
        File::Mods(_) => 3,
        File::Launch(_) => 4,
        File::Profiles(_) => 5,
    };
    &BUNDLED[index]
}

fn parse_bundled(name: &str, text: &str) -> Bundled {
    let schema: Table = text
        .parse()
        .unwrap_or_else(|e| panic!("crates/shared/defaults/{name}.toml is not valid TOML: {e}"));
    let defaults = plain(&schema);
    Bundled { schema, defaults }
}

fn plain(table: &Table) -> Table {
    table
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::Table(entry) if entry.contains_key("default") => entry["default"].clone(),
                Value::Table(section) => Value::Table(plain(section)),
                other => other.clone(),
            };
            (name.clone(), value)
        })
        .collect()
}

fn folder(id: &str) -> String {
    let clean: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if clean.is_empty() {
        "unknown".into()
    } else {
        clean
    }
}

fn load(path: &Path) -> Table {
    let mut table = match fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            let text = text
                .trim_start_matches('\u{feff}')
                .trim_matches(|c: char| c.is_whitespace() || c == '\0');
            match text.parse::<Table>() {
                Ok(table) => table,
                Err(e) => {
                    quarantine(path, &e.to_string());
                    Table::new()
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Table::new(),
        Err(e) => {
            error!("failed to read {}, using defaults: {e}", path.display());
            Table::new()
        }
    };
    upgrade(path, &mut table);
    table
}

fn upgrade(path: &Path, table: &mut Table) {
    let version = table
        .get("version")
        .and_then(Value::as_integer)
        .unwrap_or(0);
    if version > VERSION {
        warn!(
            "{} was written by a newer Aurora (version {version}), unknown values are kept as they are",
            path.display()
        );
        return;
    }
    if version < VERSION {
        table.insert("version".into(), Value::Integer(VERSION));
    }
}

fn quarantine(path: &Path, cause: &str) {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let backup = path.with_file_name(format!("{stem}.corrupt-{stamp}.toml"));
    match fs::rename(path, &backup) {
        Ok(()) => warn!(
            "{} is broken ({cause}), kept a copy at {} and started from defaults",
            path.display(),
            backup.display()
        ),
        Err(e) => warn!(
            "{} is broken ({cause}) and could not be moved aside: {e}",
            path.display()
        ),
    }
}

fn write(path: &Path, table: &Table) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = toml::to_string(table).map_err(std::io::Error::other)?;
    let tmp = path.with_extension("toml.tmp");
    let staged = fs::File::create(&tmp).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    if let Err(e) = staged.and_then(|()| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn schedule() {
    static SAVER: OnceLock<mpsc::Sender<()>> = OnceLock::new();
    let sender = SAVER.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new()
            .name("config".into())
            .spawn(move || {
                while receiver.recv().is_ok() {
                    while receiver.recv_timeout(SAVE_DELAY).is_ok() {}
                    flush();
                }
            });
        if let Err(e) = spawned {
            error!("could not start the config saver, changes are saved on exit only: {e}");
        }
        sender
    });
    let _ = sender.send(());
}

fn lookup<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    let (parents, last) = split(key);
    let mut current = table;
    for part in parents {
        current = current.get(part)?.as_table()?;
    }
    current.get(last)
}

fn insert(table: &mut Table, key: &str, value: Value) {
    let (parents, last) = split(key);
    let mut current = table;
    for part in parents {
        let slot = current
            .entry(part)
            .or_insert_with(|| Value::Table(Table::new()));
        if !slot.is_table() {
            warn!("replacing the value at {part} with a section so {key} can be stored");
            *slot = Value::Table(Table::new());
        }
        current = slot.as_table_mut().expect("slot was just made a table");
    }
    current.insert(last.to_string(), value);
}

fn take(table: &mut Table, key: &str) -> bool {
    let (parents, last) = split(key);
    let mut current = table;
    for part in parents {
        match current.get_mut(part).and_then(Value::as_table_mut) {
            Some(next) => current = next,
            None => return false,
        }
    }
    current.remove(last).is_some()
}

fn split(key: &str) -> (Vec<&str>, &str) {
    let mut parts: Vec<&str> = key.split('.').collect();
    let last = parts.pop().unwrap_or_default();
    (parts, last)
}

use anyhow::{Context, Result, anyhow};
use log::*;
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

const LOCK_TIMEOUT: Duration = Duration::from_secs(2);
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(15);
const LEGACY_ERROR_TELEMETRY: &str = "error_telemetry";
const REMOVED_ADDONS: [&str; 2] = ["col_tim", "collectibles"];

pub const LANGS: &[(&str, &str)] = &[
    ("English", "en"),
    ("Türkçe", "tr"),
    ("简体中文", "zh-CN"),
    ("繁體中文", "zh-TW"),
    ("日本語", "jp"),
    ("Español", "es"),
    ("Português (Brasil)", "pt-br"),
    ("Deutsch", "de"),
    ("Tiếng Việt", "vi"),
    ("Nederlands", "nl"),
    ("Pусский", "ru"),
    ("Bahasa Indonesia", "id"),
    ("Italiano", "it"),
    ("French", "fr"),
];

pub fn get_lang_code(name: &str) -> Option<&'static str> {
    LANGS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

pub fn get_lang_name(code: &str) -> Option<&'static str> {
    LANGS.iter().find(|(_, c)| *c == code).map(|(n, _)| *n)
}

pub mod key {
    pub const GAME_PATH: &str = "game_path";
    pub const ENGINE_METHOD: &str = "engine_method";
    pub const START_METHOD: &str = "start_method";
    pub const LANGUAGE: &str = "language";
    pub const DEV_MODE: &str = "dev_mode";
    pub const CENSORSHIP_REMOVE: &str = "csn_rem";
    pub const NO_DRIVE_LINE: &str = "drv_lin";
    pub const HIDE_UID: &str = "uid_rem";
    pub const HIDE_NOTIF_DOTS: &str = "nor_rem";
    pub const UI_MOD_PACK: &str = "ui_pack";
    pub const RESHADE: &str = "rshd";
    pub const OPTISCALER: &str = "optsc";
    pub const UTILITY_MOD_PACK: &str = "util_pack";
    pub const INTERACTIVE_MAP: &str = "interactive_map";
    pub const TRAFFIC_OVERHAUL: &str = "traffic_overhaul";
    pub const HUD_CONTROL: &str = "hud_control";
    pub const READABLE_DIALOGUE: &str = "readable_dialogue";
    pub const MORE_LIKE_AAA: &str = "more_like_aaa";
    pub const SNOWY_SP: &str = "snowy_sp";
    pub const DISCORD_RPC: &str = "discord_rpc";
    pub const EXPORT_CONSOLE: &str = "export_console";
    pub const UI_SCALING: &str = "ui_scaling";
    pub const UI_MINIMIZATION: &str = "ui_min";
    pub const SHOW_NSFW_MODS: &str = "show_nsfw_mods";
    pub const APP_LOCATION: &str = "app_location";
    pub const CUSTOM_ADDONS: &str = "custom_addons";
    pub const CUSTOM_ADDONS_TOGGLED: &str = "custom_addons_toggled";
    pub const GB_NSFW: &str = "gb_show_nsfw";
    pub const MODMNG_NOTES: &str = "mod_notes";
    pub const MODMNG_DISPLAY_NAMES: &str = "mod_display_names";
    pub const MODMNG_VIEW_GRID: &str = "mod_view_grid";
    pub const MODMNG_SORT: &str = "mod_sort";
    pub const MOD_NOTES: &str = "module_notes";
    pub const MOD_DISPLAY_NAMES: &str = "module_display_names";
    pub const SCREENSHOT_FAVORITES: &str = "screenshot_favorites";
    pub const SELECTED_GAME: &str = "selected_game";
    pub const PROTON_ARGS: &str = "proton_args";
    pub const PROTON_VERSION: &str = "proton_version";
    pub const PROTON_CUSTOM_PATHS: &str = "proton_custom_paths";
    pub const PROTON_CUSTOM_PATH: &str = "proton_custom_path";
    pub const QUICK_START_CREATED: &str = "quick_start_created";
    pub const DESKTOP_ENTRY: &str = "desktop_entry";
    pub const DESKTOP_ENTRY_PROMPTED: &str = "desktop_entry_prompted";
    pub const TELEMETRY_OPT_OUT: &str = "telemetry_opt_out";
    pub const IGNORE_CHECKSUM: &str = "ignore_checksum";
    pub const LAUNCH_ARGS: &str = "launch_args";
    pub const LAUNCHER_PATH: &str = "launcher_path";
    pub const LINUX_EPIC_LAUNCHER: &str = "linux_epic_launcher";
    pub const INJECTED_PLUGINS: &str = "injected_plugins";
    pub const ADDON_AUTO_UPDATES: &str = "addon_auto_updates";
    pub const ADDON_VARIANTS: &str = "addon_variants";
    pub const THEME: &str = "theme";
    pub const ICON_PACK: &str = "icon_pack";
    pub const REMEMBER_WINDOW_SIZE: &str = "remember_window_size";
    pub const WINDOW_SIZE: &str = "window_size";
    pub const AUTO_PATHFINDING: &str = "auto_pathfinding";
    pub const SOFTWARE_RENDERING: &str = "software_rendering";
    pub const SEASONAL_EFFECTS: &str = "seasonal_effects";
    pub const STARTUP_GAMES_WARNING: &str = "startup-games-warning";
}

pub fn default_value(k: &str) -> Value {
    match k {
        key::DISCORD_RPC
        | key::UI_MINIMIZATION
        | key::REMEMBER_WINDOW_SIZE
        | key::AUTO_PATHFINDING
        | key::SEASONAL_EFFECTS => {
            json!(true)
        }

        key::DEV_MODE
        | key::NO_DRIVE_LINE
        | key::HIDE_UID
        | key::HIDE_NOTIF_DOTS
        | key::SHOW_NSFW_MODS
        | key::CUSTOM_ADDONS_TOGGLED
        | key::CENSORSHIP_REMOVE
        | key::UI_MOD_PACK
        | key::UTILITY_MOD_PACK
        | key::RESHADE
        | key::OPTISCALER
        | key::INTERACTIVE_MAP
        | key::TRAFFIC_OVERHAUL
        | key::HUD_CONTROL
        | key::READABLE_DIALOGUE
        | key::MORE_LIKE_AAA
        | key::SNOWY_SP
        | key::GB_NSFW
        | key::QUICK_START_CREATED
        | key::DESKTOP_ENTRY
        | key::DESKTOP_ENTRY_PROMPTED
        | key::STARTUP_GAMES_WARNING
        | key::TELEMETRY_OPT_OUT
        | key::IGNORE_CHECKSUM
        | key::SOFTWARE_RENDERING => {
            json!(false)
        }

        key::MODMNG_SORT => json!("folder"),
        key::THEME => json!("christmas-night"),
        key::ICON_PACK => json!("light"),

        key::GAME_PATH
        | key::APP_LOCATION
        | key::SELECTED_GAME
        | key::PROTON_ARGS
        | key::PROTON_VERSION
        | key::LAUNCH_ARGS
        | key::LAUNCHER_PATH
        | key::PROTON_CUSTOM_PATH => json!(""),

        key::ADDON_AUTO_UPDATES | key::ADDON_VARIANTS => json!({}),

        key::CUSTOM_ADDONS
        | key::MODMNG_NOTES
        | key::MODMNG_DISPLAY_NAMES
        | key::MODMNG_VIEW_GRID
        | key::MOD_NOTES
        | key::MOD_DISPLAY_NAMES
        | key::SCREENSHOT_FAVORITES
        | key::INJECTED_PLUGINS
        | key::PROTON_CUSTOM_PATHS => json!([]),

        key::LANGUAGE => json!("en"),

        key::UI_SCALING => json!(1.0),

        // ENGINE_METHOD: [0 = Default (version.dll)] [1 = Alternate (dsound)]
        key::ENGINE_METHOD => json!(0),
        key::START_METHOD => json!(1),
        key::LINUX_EPIC_LAUNCHER => json!("ask"),
        _ => Value::Null,
    }
}

pub fn get_userdata_path() -> PathBuf {
    dirs::config_dir()
        .expect("Could not resolve local data directory")
        .join("Aurora")
        .join("UserData")
}

pub fn config_file_path() -> PathBuf {
    let config_path = get_userdata_path().join("config.json");

    if !config_path.parent().unwrap().exists()
        && let Err(e) = fs::create_dir_all(config_path.parent().unwrap())
    {
        error!("Failed to create config directory: {e}");
    }

    config_path
}

fn lock_file_path() -> PathBuf {
    config_file_path().with_extension("json.lock")
}

#[cfg(target_os = "windows")]
fn try_lock_file(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
}

#[cfg(target_os = "linux")]
fn try_lock_file(path: &Path) -> std::io::Result<File> {
    use std::os::unix::io::AsRawFd;

    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;

    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        Ok(file)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn acquire_cross_process_lock() -> Option<File> {
    lock_with_timeout(&lock_file_path(), LOCK_TIMEOUT)
}

fn lock_with_timeout(path: &Path, timeout: Duration) -> Option<File> {
    let started = Instant::now();

    loop {
        match try_lock_file(path) {
            Ok(file) => return Some(file),
            Err(e) => {
                if started.elapsed() >= timeout {
                    warn!(
                        "Gave up waiting for {} after {timeout:?}: {e}",
                        path.display()
                    );
                    return None;
                }

                thread::sleep(LOCK_RETRY_DELAY);
            }
        }
    }
}

fn sanitize(contents: &str) -> &str {
    let padding = |c: char| c.is_whitespace() || c == '\0';

    contents
        .trim_matches(padding)
        .trim_start_matches('\u{feff}')
        .trim_matches(padding)
}

fn read_raw(path: &Path) -> Result<Option<String>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context(format!("Failed to read {}", path.display())),
    };
    let contents = String::from_utf8_lossy(&bytes);
    let sanitized = sanitize(&contents);

    Ok((!sanitized.is_empty()).then(|| sanitized.to_string()))
}

fn parse_raw(contents: &str, path: &Path) -> Result<Map<String, Value>> {
    let value: Value = serde_json::from_str(contents)
        .with_context(|| format!("Failed to parse {}", path.display()))?;

    match value {
        Value::Object(map) => Ok(map),
        _ => Err(anyhow!("{} does not hold a JSON object", path.display())),
    }
}

fn quarantine(path: &Path, cause: &anyhow::Error) {
    // handles it when the config file becomes corrupted, HOPEFULLY fixing the telemetry no-op issue
    let backup = path.with_extension(format!(
        "json.corrupt-{}",
        chrono::Utc::now().format("%d-%m-%Y-%H-%M-%S")
    ));

    match fs::rename(path, &backup) {
        Ok(()) => warn!(
            "{cause:#}. Aurora kept a copy at {} and will start from defaults",
            backup.display()
        ),
        Err(e) => warn!("{cause:#}. Aurora couldn't move it either: {e}"),
    }
}

fn load_raw() -> Result<Map<String, Value>> {
    load_raw_at(&config_file_path())
}

fn load_raw_at(path: &Path) -> Result<Map<String, Value>> {
    let Some(contents) = read_raw(path)? else {
        return Ok(Map::new());
    };

    let e = match parse_raw(&contents, path) {
        Ok(map) => return Ok(map),
        Err(e) => e,
    };
    thread::sleep(LOCK_RETRY_DELAY);

    match read_raw(path) {
        Ok(None) => Ok(Map::new()),
        Ok(Some(retry)) if retry != contents => parse_raw(&retry, path),
        _ => {
            quarantine(path, &e);
            Ok(Map::new())
        }
    }
}

fn write_atomic(path: &Path, data: &Map<String, Value>) -> Result<()> {
    let json_string =
        serde_json::to_string_pretty(data).context("the config could not be serialized")?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));

    if let Err(e) = write_durable(&tmp, json_string.as_bytes()) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("could not write {}", tmp.display()));
    }

    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("could not replace {}", path.display()));
    }

    #[cfg(target_os = "linux")]
    if let Some(dir) = path.parent()
        && let Ok(dir) = File::open(dir)
    {
        let _ = dir.sync_all();
    }

    Ok(())
}

fn write_durable(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

pub fn get(k: &str) -> Value {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _cross_guard = acquire_cross_process_lock();

    match load_raw() {
        Ok(data) => data.get(k).cloned().unwrap_or_else(|| default_value(k)),
        Err(e) => {
            error!("Falling back to the default value of {k}: {e:#}");
            default_value(k)
        }
    }
}

pub fn modify(f: impl FnOnce(&mut Map<String, Value>)) -> bool {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _cross_guard = acquire_cross_process_lock();

    let mut data = match load_raw() {
        Ok(data) => data,
        Err(e) => {
            error!("Refusing to overwrite the config, it could not be read: {e:#}");
            return false;
        }
    };

    f(&mut data);
    match write_atomic(&config_file_path(), &data) {
        Ok(()) => true,
        Err(e) => {
            error!("Failed to save the config: {e}");
            false
        }
    }
}

pub fn set(k: &str, value: impl Into<Value>) {
    let value = value.into();

    modify(|data| {
        data.insert(k.to_string(), value);
    });
}

pub fn migrate() {
    let existing = get_all_configs();
    let stale = REMOVED_ADDONS.iter().any(|key| existing.contains_key(*key));

    if !stale && !existing.contains_key(LEGACY_ERROR_TELEMETRY) {
        return;
    }

    modify(|data| {
        for key in REMOVED_ADDONS {
            if data.remove(key).is_some() {
                info!("Dropping {key}, its addon no longer exists");
            }
        }

        let Some(legacy) = data.remove(LEGACY_ERROR_TELEMETRY) else {
            return;
        };

        let opted_out = !legacy.as_bool().unwrap_or(true);
        info!("Migrating {LEGACY_ERROR_TELEMETRY}={legacy} to telemetry_opt_out={opted_out}");

        data.entry(key::TELEMETRY_OPT_OUT)
            .or_insert_with(|| json!(opted_out));
    });
}

pub fn get_all_configs() -> Map<String, Value> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let _cross_guard = acquire_cross_process_lock();

    load_raw().unwrap_or_else(|e| {
        error!("Failed to load the config: {e:#}");
        Map::new()
    })
}

mod migration;
mod profile;

pub(crate) use migration::{CopyOutcome, copy_verified};
pub use migration::{ModuleMigration, ProfileMigrationReport, legacy_modules_path, migrate_games};
pub use profile::{
    ConfigChange, ConfigUndo, GAMES, GameProfile, GlobalKey, ProfileKey, ProfilePatch,
    commit_change, game_modules_path, read_global, read_profile, rollback_change, update_profile,
};

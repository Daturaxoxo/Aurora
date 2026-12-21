use std::path::{Component, Path, PathBuf};

use log::{debug, warn};
use serde_json::{Map, Value};
use shared::classes::steam::real_home;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerKind {
    Wine,
    Proton,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroicRunner {
    pub name: String,
    pub bin: PathBuf,
    pub kind: RunnerKind,
    pub env: Vec<(String, String)>,
}

const FLATPAK_ID: &str = "com.heroicgameslauncher.hgl";

pub fn is_installed() -> bool {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("heroic").is_file()));
    if on_path || Path::new("/opt/Heroic/heroic").is_file() {
        return true;
    }
    let mut dirs = vec![PathBuf::from("/var/lib/flatpak/app").join(FLATPAK_ID)];
    if let Some(home) = real_home() {
        dirs.push(home.join(".local/share/flatpak/app").join(FLATPAK_ID));
        dirs.push(home.join(".config").join("heroic"));
        dirs.push(home.join(".var/app").join(FLATPAK_ID).join("config/heroic"));
    }
    let found = dirs.iter().find(|dir| dir.is_dir());
    if let Some(dir) = found {
        debug!("Heroic Games Launcher found at {}", dir.display());
    }
    found.is_some()
}

pub struct HeroicPrefix {
    pub wine: PathBuf,
    pub prefix: PathBuf,
}

pub fn prefix_for_app(app: &str) -> Option<HeroicPrefix> {
    let home = real_home()?;
    let roots = [
        home.join(".config").join("heroic"),
        home.join(".var/app").join(FLATPAK_ID).join("config/heroic"),
    ];
    roots.iter().find_map(|root| app_prefix(root, app, &home))
}

fn app_prefix(root: &Path, app: &str, home: &Path) -> Option<HeroicPrefix> {
    let file = root.join("GamesConfig").join(format!("{app}.json"));
    let settings = match read_json(&file)?.get(app)? {
        Value::Object(settings) => settings.clone(),
        _ => return None,
    };
    debug!("Heroic settings for {app} found in {}", file.display());
    let defaults = default_settings(root);
    let runner = runner_from(&settings, defaults.as_ref(), home)?;
    let configured = expand(Path::new(text(&settings, "winePrefix")?), home);
    let (wine, prefix) = match runner.kind {
        RunnerKind::Wine => (runner.bin, configured),
        RunnerKind::Proton => {
            let dir = runner.bin.parent()?;
            let wine = ["files", "dist"]
                .iter()
                .map(|sub| dir.join(sub).join("bin").join("wine"))
                .find(|wine| wine.is_file())?;
            (wine, configured.join("pfx"))
        }
    };
    Some(HeroicPrefix { wine, prefix })
}

pub fn runner_for(prefix: &Path) -> Option<HeroicRunner> {
    let home = real_home()?;
    let roots = [
        home.join(".config").join("heroic"),
        home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic"),
    ];
    find_runner(prefix, &roots, &home)
}

fn find_runner(prefix: &Path, roots: &[PathBuf], home: &Path) -> Option<HeroicRunner> {
    let wanted = normalize(prefix, home);
    for root in roots {
        let defaults = default_settings(root);
        for settings in game_settings(root) {
            let matches = text(&settings, "winePrefix")
                .is_some_and(|p| normalize(Path::new(p), home) == wanted);
            if matches {
                debug!(
                    "Heroic settings for {} found under {}",
                    prefix.display(),
                    root.display()
                );
                return runner_from(&settings, defaults.as_ref(), home);
            }
        }
        if let Some(defaults) = &defaults
            && let Some(base) = text(defaults, "winePrefix")
            && wanted.parent() == Some(normalize(Path::new(base), home).as_path())
        {
            debug!("{} is in Heroic's default prefix folder", prefix.display());
            return runner_from(defaults, None, home);
        }
    }
    None
}

fn game_settings(root: &Path) -> Vec<Map<String, Value>> {
    let Ok(entries) = std::fs::read_dir(root.join("GamesConfig")) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .filter_map(|file| read_json(file))
        .filter_map(|json| match json {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .flat_map(Map::into_values)
        .filter_map(|value| match value {
            Value::Object(settings) => Some(settings),
            _ => None,
        })
        .collect()
}

fn default_settings(root: &Path) -> Option<Map<String, Value>> {
    match read_json(&root.join("config.json"))?.get("defaultSettings")? {
        Value::Object(settings) => Some(settings.clone()),
        _ => None,
    }
}

fn text<'a>(settings: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    settings.get(key)?.as_str()
}

fn read_json(file: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text)
        .inspect_err(|e| debug!("skipping unreadable Heroic config {}: {e}", file.display()))
        .ok()
}

fn runner_from(
    settings: &Map<String, Value>,
    defaults: Option<&Map<String, Value>>,
    home: &Path,
) -> Option<HeroicRunner> {
    let lookup = |key: &str| settings.get(key).or_else(|| defaults?.get(key));
    let version = lookup("wineVersion")?.as_object()?;
    let bin = expand(Path::new(version.get("bin")?.as_str()?), home);
    let name = version
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("unnamed")
        .to_string();
    let kind = match version.get("type").and_then(Value::as_str) {
        Some("wine") => RunnerKind::Wine,
        Some("proton") => RunnerKind::Proton,
        other => {
            warn!("Heroic runner {name} has unsupported type {other:?}");
            return None;
        }
    };
    if !bin.is_file() {
        warn!(
            "Heroic runner {name} points to {}, which does not exist",
            bin.display()
        );
        return None;
    }

    let flag = |key: &str| lookup(key).and_then(Value::as_bool).unwrap_or(false);
    let mut env = Vec::new();
    match kind {
        RunnerKind::Wine => {
            if flag("enableEsync") {
                env.push(("WINEESYNC".to_string(), "1".to_string()));
            }
            if flag("enableFsync") {
                env.push(("WINEFSYNC".to_string(), "1".to_string()));
            }
        }
        RunnerKind::Proton => {
            if !flag("enableEsync") {
                env.push(("PROTON_NO_ESYNC".to_string(), "1".to_string()));
            }
            if !flag("enableFsync") {
                env.push(("PROTON_NO_FSYNC".to_string(), "1".to_string()));
            }
        }
    }

    Some(HeroicRunner {
        name,
        bin,
        kind,
        env,
    })
}

fn expand(path: &Path, home: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map_or_else(|_| path.to_path_buf(), |rest| home.join(rest))
}

fn normalize(path: &Path, home: &Path) -> PathBuf {
    let path = expand(path, home);
    path.canonicalize().unwrap_or_else(|_| {
        path.components()
            .filter(|c| !matches!(c, Component::CurDir))
            .collect()
    })
}

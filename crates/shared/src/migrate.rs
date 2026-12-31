use crate::config::{self, File, Table, Value, key};
use log::*;
use serde_json::{Map, Value as Json};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
const GAME: &str = "nte";
const LEFTOVERS: &[&str] = &["UserData", "Cache", "Assets", "startup.ico"];
pub const MIGRATED: &str = "v2.migrated";

// [PUBLIC]
pub fn from_v2() {
    let root = config::root();
    let userdata = root.join("UserData");
    if !config::get_or(&File::State, MIGRATED, false) {
        if !userdata.join("config.json").is_file() {
            return;
        }
        info!("found Aurora V2 data");
        match migrate(&userdata, &root) {
            Ok(()) => {
                config::set(&File::State, MIGRATED, true);
                config::flush();
                info!("Aurora V2 data moved over");
            }
            Err(e) => {
                error!("couldn't migrate V2 data, will retry next launch: {e}");
                return;
            }
        }
    }
    remove_leftovers(&root);
}

// [PRIVATE]
fn migrate(userdata: &Path, root: &Path) -> io::Result<()> {
    let text = fs::read_to_string(userdata.join("config.json"))?;
    let v2: Map<String, Json> =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(io::Error::other)?;
    let profile = v2
        .get("games")
        .and_then(|games| games.get(GAME))
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    let field = |name: &str| profile.get(name).or_else(|| v2.get(name)).cloned();

    let mut mods = config::snapshot(&File::mods(GAME));
    for (source, slot) in [("mod_display_names", "name"), ("mod_notes", "note")] {
        let Some(Json::Object(entries)) = field(source) else {
            continue;
        };
        for (path, text) in entries {
            let (Some(folder), Some(text)) = (folder_name(&path), text.as_str()) else {
                continue;
            };
            let entry = mods
                .entry(folder)
                .or_insert_with(|| Value::Table(Table::new()));
            if let Value::Table(entry) = entry {
                entry
                    .entry(slot.to_string())
                    .or_insert_with(|| Value::String(text.to_string()));
            }
        }
    }
    config::replace(&File::mods(GAME), mods);

    if v2.get("software_rendering").and_then(Json::as_bool) == Some(true) {
        config::set(&File::Settings, key::SOFTWARE_RENDERING, true);
    }

    let game = File::game(GAME);
    if let Some(Json::String(path)) = field("game_path")
        && !path.is_empty()
        && config::get::<String>(&game, key::GAME_DIRECTORY)
            .is_none_or(|current| current.is_empty())
    {
        config::set(&game, key::GAME_DIRECTORY, path);
    }
    for (source, target) in [
        ("addon_variants", "addons.variants"),
        ("screenshot_favorites", "screenshots.favorites"),
    ] {
        let mut value = field(source);
        if let Some(Json::Object(map)) = &mut value
            && let Some(variant) = map.remove("optsc")
        {
            map.insert("OptiScaler".into(), variant);
        }
        
        let value = value.filter(|value| {
            value.as_object().is_some_and(|map| !map.is_empty())
                || value.as_array().is_some_and(|list| !list.is_empty())
        });
        match value.map(Value::try_from) {
            Some(Ok(value)) => config::set(&game, target, value),
            Some(Err(e)) => warn!("skipped the V2 {source}, it could not be converted: {e}"),
            None => {}
        }
    }

    copy_folder(&userdata.join("themes"), &root.join("themes"))?;
    copy_folder(&userdata.join("icons"), &root.join("icons"))?;
    let modules = root.join("games").join(GAME).join("modules");
    for legacy in [
        userdata.join("ThirdParty").join("Modules"),
        userdata.join("ThirdParty").join(GAME).join("Modules"),
    ] {
        copy_folder(&legacy, &modules)?;
    }
    config::flush();
    Ok(())
}

fn folder_name(path: &str) -> Option<String> {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(from) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &to.join(&name))?;
        } else {
            copy_verified(&entry.path(), to, &name)?;
        }
    }
    Ok(())
}

fn copy_verified(source: &Path, folder: &Path, name: &str) -> io::Result<()> {
    let bytes = fs::read(source)?;
    fs::create_dir_all(folder)?;
    let mut target = folder.join(name);
    let mut attempt = 1;
    while let Ok(existing) = fs::read(&target) {
        if existing == bytes {
            return Ok(());
        }
        attempt += 1;
        target = folder.join(renamed(name, attempt));
    }
    fs::write(&target, &bytes)?;
    if fs::read(&target)? != bytes {
        let _ = fs::remove_file(&target);
        return Err(io::Error::other(format!(
            "the copy of {} does not match",
            source.display()
        )));
    }
    info!("moved {} to {}", source.display(), target.display());
    Ok(())
}

fn renamed(name: &str, attempt: u32) -> PathBuf {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    match path.extension() {
        Some(extension) => format!("{stem} (v2 {attempt}).{}", extension.to_string_lossy()).into(),
        None => format!("{stem} (v2 {attempt})").into(),
    }
}

fn remove_leftovers(root: &Path) {
    for name in LEFTOVERS {
        let path = root.join(name);
        if !path.exists() {
            continue;
        }
        if cfg!(debug_assertions) {
            debug!("debug build, will not delete V2 file {}", path.display());
            continue;
        }
        let removed = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        match removed {
            Ok(()) => info!("removed Aurora V2 leftover {}", path.display()),
            Err(e) => warn!(
                "couldn't delete V2 file {}, will try again next launch: {e}",
                path.display()
            ),
        }
    }
}

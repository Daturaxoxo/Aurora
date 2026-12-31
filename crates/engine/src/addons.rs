use crate::{Engine, Injected, deployment, launcher, mods, package};

use anyhow::{Context, Result, ensure};
use jwalk::WalkDir;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, key};
use shared::downloads;
use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const CATALOG_DIR: &str = "Addons";
const PLUGINS_DIR: &str = "Plugins";
const MANIFEST_EXTENSION: &str = "auadd";

#[derive(Clone, Default, Debug)]
pub struct Addon {
    pub folder: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub link: String,
    pub image: String,

    pub files: Vec<(String, String)>,
    file_match: Option<String>,
    file_exclude: Option<String>,
    paks: Vec<String>,
    keep: Vec<String>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub version: String,
    pub hash: String,
    pub variant: String,
}

impl Addon {
    fn parse(folder: String, text: &str) -> Self {
        let mut addon = Self {
            folder,
            ..Default::default()
        };
        for line in text.lines() {
            let Some((field, value)) = line.split_once('|') else {
                continue;
            };

            let value = value.trim().to_string();
            match field.trim() {
                "NAME" => addon.name = value,
                "AUTHOR" => addon.author = value,
                "VERSION" => addon.version = value,
                "DESCRIPTION" => addon.description = value,
                "LINK" => addon.link = value,
                "IMAGE" => addon.image = value,
                "FILE" => addon.files = vec![(String::new(), value)],
                "VARIANT" => match value.split_once('|') {
                    Some((label, url)) => {
                        addon.files.push((label.trim().into(), url.trim().into()))
                    }
                    None => warn!("{} has an invalid variant: {value}", addon.folder),
                },
                "FILE_MATCH" => addon.file_match = Some(value.to_lowercase()),
                "FILE_EXCLUDE" => addon.file_exclude = Some(value.to_lowercase()),
                "PAK" => addon.paks.push(value),
                "KEEP" => addon.keep.push(value),
                field => warn!("{} has an unknown field: {field}", addon.folder),
            }
        }

        addon
    }

    pub fn mod_id(&self) -> Option<u32> {
        self.link.rsplit('/').next()?.parse().ok()
    }

    pub fn url(&self, variant: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|(label, _)| label == variant)
            .or(self.files.first())
            .map(|(_, url)| url.as_str())
    }

    pub fn accepts(&self, file_name: &str) -> bool {
        let name = file_name.to_lowercase();
        let contains = |text: &String| name.contains(text);
        self.file_match.as_ref().is_none_or(contains)
            && !self.file_exclude.as_ref().is_some_and(contains)
    }

    fn uses(&self, pak: &Path) -> bool {
        let name = pak.file_stem().unwrap_or_default();
        self.paks.is_empty() || self.paks.iter().any(|pak| name.eq_ignore_ascii_case(pak))
    }
}

pub fn catalog(engine: &dyn Engine) -> Vec<Addon> {
    let mut list: Vec<Addon> = mods::folders(&engine.bin_dir().join(CATALOG_DIR))
        .iter()
        .filter_map(|folder| {
            let manifest = fs::read_dir(folder)
                .ok()?
                .flatten()
                .map(|entry| entry.path())
                .find(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(MANIFEST_EXTENSION))
                })?;
            let text = fs::read_to_string(&manifest)
                .inspect_err(|e| warn!("could not read {}: {e}", manifest.display()))
                .ok()?;
    
            Some(Addon::parse(mods::name(folder), &text))
        })
        .filter(|addon| !addon.name.is_empty())
        .collect();

    list.sort_by_key(|addon| addon.name.to_lowercase());
    list
}

pub fn installed(id: &str) -> BTreeMap<String, Record> {
    config::get(&File::game(id), key::ADDONS_INSTALLED).unwrap_or_default()
}

pub fn disabled(id: &str) -> Vec<String> {
    config::get(&File::game(id), key::ADDONS_DISABLED).unwrap_or_default()
}

pub fn set_enabled(id: &str, folder: &str, enabled: bool) {
    let mut disabled = disabled(id);
    disabled.retain(|item| item != folder);
    if !enabled {
        disabled.push(folder.into());
    }
    config::set(&File::game(id), key::ADDONS_DISABLED, disabled);
}

/// Installs a downloaded file, the folder it's in is used for temporary files
pub fn install(engine: &dyn Engine, addon: &Addon, file: &Path, record: Record) -> Result<PathBuf> {
    let dir = engine.addons().context("no addon support")?.addons_dir();
    let files = file.with_file_name("files");
    fs::create_dir_all(&files)?;
    if downloads::is_archive(file) {
        downloads::extract(file, &files)?;
    } else {
        fs::rename(file, files.join(mods::name(file)))?;
    }
    let source = pick(engine, addon, &files)?;

    let target = dir.join(&addon.folder);
    let previous = installed(engine.id()).remove(&addon.folder);
    if previous.is_some_and(|previous| previous.variant == record.variant) {
        for name in &addon.keep {
            let settings = target.join(name);
            if settings.exists() {
                fs::copy(&settings, source.join(name))
                    .with_context(|| format!("could not keep {name}"))?;
            }
        }
    }

    fs::create_dir_all(&dir)?;
    let replaced = file.with_file_name("replaced");
    if target.exists() {
        fs::rename(&target, &replaced).context("could not replace the old version")?;
    }
    if let Err(e) = fs::rename(&source, &target) {
        if replaced.exists() {
            let _ = fs::rename(&replaced, &target);
        }
        return Err(e).context("could not move the addon into place");
    }

    config::set(&File::game(engine.id()), &record_key(&addon.folder), record);
    info!("installed the addon {} to {}", addon.name, target.display());
    Ok(target)
}

pub fn remove(engine: &dyn Engine, folder: &str) -> Result<()> {
    let dir = engine.addons().context("no addon support")?.addons_dir();
    match fs::remove_dir_all(dir.join(folder)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    config::remove(&File::game(engine.id()), &record_key(folder));
    set_enabled(engine.id(), folder, true);
    info!("removed the addon {folder}");
    
    Ok(())
}

pub(crate) fn deploy(engine: &dyn Engine, package: &Path) -> Result<()> {
    let Some(addons) = engine.addons() else {
        return Ok(());
    };
    
    let id = engine.id();
    let target = engine
        .mod_manager()
        .and_then(|manager| manager.storage())
        .with_context(|| format!("{engine} has no addon folder"))?
        .addons;
    if target.exists() {
        deployment::remove_folder(id, &target)?;
    }

    let disabled = disabled(id);
    for folder in installed(id).into_keys() {
        if disabled.contains(&folder) {
            continue;
        }
        
        let source = addons.addons_dir().join(&folder);
        if !source.is_dir() {
            warn!("Skipping missing addon {}", source.display());
            continue;
        }

        let copied = if paks(engine, &source).is_empty() {
            mods::copy_dir(id, &source, &package.join(PLUGINS_DIR))
        } else {
            launcher::add_injected(id, Injected::Folder(target.clone()));
            mods::copy_dir(id, &source, &target)
        };
        copied.with_context(|| format!("failed to add the addon {folder}"))?;
        info!("Added the addon {folder} for {engine}");
    }

    Ok(())
}

pub(crate) fn save_settings(id: &str) {
    let Some(engine) = crate::get(id) else {
        return;
    };
    let (Some(addons), Some(bin)) = (engine.addons(), engine.package_install_dir()) else {
        return;
    };
    
    let plugins = bin.join(package::INSTALL_FOLDER).join(PLUGINS_DIR);
    let installed = installed(id);
    for addon in catalog(engine) {
        if !installed.contains_key(&addon.folder) {
            continue;
        }
        
        for name in &addon.keep {
            let live = plugins.join(name);
            let saved = addons.addons_dir().join(&addon.folder).join(name);
            if modified(&live) > modified(&saved)
                && let Err(e) = fs::copy(&live, &saved)
            {
                warn!("could not save {}: {e}", live.display());
            }
        }
    }
}

fn record_key(folder: &str) -> String {
    format!("{}.{folder}", key::ADDONS_INSTALLED)
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn paks(engine: &dyn Engine, dir: &Path) -> Vec<PathBuf> {
    let Some(manager) = engine.mod_manager() else {
        return Vec::new();
    };
    
    let naming = manager.naming();
    WalkDir::new(dir)
        .into_iter()
        .flatten()
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.path())
        .filter(|path| mods::is_mod_file(path, &naming))
        .collect()
}

fn pick(engine: &dyn Engine, addon: &Addon, files: &Path) -> Result<PathBuf> {
    let mut paks = paks(engine, files);
    if paks.is_empty() {
        let source = package::single_folder(files)?.unwrap_or_else(|| files.into());
        let has_plugin = fs::read_dir(&source)?.flatten().any(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("asi"))
        });
        ensure!(has_plugin, "the download has no paks or plugins");
        return Ok(source);
    }

    paks.retain(|pak| addon.uses(pak));
    ensure!(
        !paks.is_empty(),
        "the download has none of the addon's paks"
    );
    let source = files.with_file_name("paks");
    fs::create_dir_all(&source)?;
    for pak in paks {
        fs::rename(&pak, source.join(mods::name(&pak)))?;
    }
    
    Ok(source)
}

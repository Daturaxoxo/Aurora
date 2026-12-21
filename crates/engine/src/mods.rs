use crate::{ModManager, ModNaming};

use anyhow::{Context, Result};
use jwalk::WalkDir;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, Value, key};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) const AURORA_MOD_DIR: &str = "AuroraMods";
const ID_FILE: &str = ".aurora-id";
const V2_GROUP_PREFIX: &str = "AU GRP - ";

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub enum Entry {
    Mod(Mod),
    Group(Group),
    Invalid(Value),
}

#[derive(Default, Serialize, Deserialize)]
pub struct PakMods {
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
pub struct Mod {
    pub id: String,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub enabled: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub entries: Vec<Entry>,
}

impl PakMods {
    pub fn load(game: &str, manager: &dyn ModManager) -> Result<Self> {
        let mut found = scan(manager)?;
        let mut mods = config::get(&File::game(game), key::MODS_LAYOUT)
            .map(|entries| Self { entries })
            .or_else(|| {
                let path = manager.layout_backup()?;
                let text = fs::read_to_string(&path).ok()?;
                toml::from_str(&text)
                    .inspect_err(|e| warn!("could not read {}: {e}", path.display()))
                    .ok()
            })
            .unwrap_or_default();
        sync(&mut mods.entries, &mut found);
        mods.entries.extend(found.into_iter().map(Entry::Mod));
        Ok(mods)
    }

    pub fn save(&self, game: &str, manager: &dyn ModManager) {
        config::set(&File::game(game), key::MODS_LAYOUT, &self.entries);
        let backup = || -> Result<()> {
            let path = manager.layout_backup().context("no backup location")?;
            fs::write(path, toml::to_string(self)?)?;
            Ok(())
        };
        if let Err(e) = backup() {
            warn!("could not back up the mod layout: {e:#}");
        }
    }

    pub fn move_entry(&mut self, from: &[usize], to: &[usize]) -> Option<()> {
        let (&from_i, from_parent) = from.split_last()?;
        let (&to_i, to_parent) = to.split_last()?;

        let source = children(&mut self.entries, from_parent)?;
        if from_i >= source.len() {
            return None;
        }
        let entry = source.remove(from_i);

        if let Some(target) = children(&mut self.entries, to_parent) {
            target.insert(to_i.min(target.len()), entry);
            return Some(());
        }
        children(&mut self.entries, from_parent)?.insert(from_i, entry);
        None
    }
}

fn scan(manager: &dyn ModManager) -> Result<Vec<Mod>> {
    let naming = manager.naming();
    let mut ids = HashSet::new();
    Ok(manager
        .mod_dirs()
        .context("no mod folders")?
        .iter()
        .flat_map(|dir| folders(dir))
        .filter_map(|path| {
            let enabled = is_enabled(&path, &naming)?;
            let id = unique_id(&path, &mut ids);
            Some(Mod {
                id,
                path: Some(path),
                enabled,
            })
        })
        .collect())
}

fn is_enabled(path: &Path, naming: &ModNaming) -> Option<bool> {
    let mut enabled = false;
    for entry in WalkDir::new(path).into_iter().flatten() {
        let file = entry.file_name().to_string_lossy().to_lowercase();
        for ext in naming.toggle_extensions.iter() {
            if file.ends_with(&format!(".{ext}{}", naming.disabled_suffix)) {
                return Some(false);
            }
            if file.ends_with(&format!(".{ext}")) {
                enabled = true;
            }
        }
    }
    enabled.then_some(true)
}

fn unique_id(path: &Path, ids: &mut HashSet<String>) -> String {
    let file = path.join(ID_FILE);
    if let Ok(saved) = fs::read_to_string(&file) {
        let saved = saved.trim();
        if !saved.is_empty() && ids.insert(saved.into()) {
            return saved.into();
        }
    }
    let id = format!("{:016x}", fastrand::u64(..));
    if let Err(e) = fs::write(&file, &id) {
        warn!("could not save the mod ID to {}: {e}", file.display());
    }
    ids.insert(id.clone());
    id
}

fn sync(entries: &mut [Entry], found: &mut Vec<Mod>) {
    for entry in entries {
        match entry {
            Entry::Mod(saved) => {
                if let Some(i) = found.iter().position(|m| m.id == saved.id) {
                    *saved = found.remove(i);
                }
            }
            Entry::Group(g) => sync(&mut g.entries, found),
            Entry::Invalid(v) => warn!("ignoring an invalid mod layout entry: {v}"),
        }
    }
}

fn children<'a>(entries: &'a mut Vec<Entry>, path: &[usize]) -> Option<&'a mut Vec<Entry>> {
    path.iter()
        .try_fold(entries, |list, &i| match list.get_mut(i)? {
            Entry::Group(g) => Some(&mut g.entries),
            _ => None,
        })
}

fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    out.sort();
    out
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn migrate_v2(game: &str, manager: &dyn ModManager) -> Result<()> {
    let mut groups = Vec::new();
    for dir in manager.mod_dirs().context("no mod folders")? {
        for folder in folders(&dir) {
            let folder_name = name(&folder);
            let Some(group) = folder_name.strip_prefix(V2_GROUP_PREFIX) else {
                continue;
            };
            let mut moved = Vec::new();
            for source in folders(&folder) {
                let base = name(&source);
                let mut target = dir.join(&base);
                for n in 2.. {
                    if !target.exists() {
                        break;
                    }
                    target = dir.join(format!("{base} ({n})"));
                }
                match fs::rename(&source, &target) {
                    Ok(()) => moved.push(target),
                    Err(e) => warn!("could not move {}: {e}", source.display()),
                }
            }
            if fs::remove_dir(&folder).is_ok() || !moved.is_empty() {
                groups.push((group.to_string(), moved));
            }
        }
    }

    let mut mods = PakMods::load(game, manager)?;
    for (name, moved) in groups {
        let entries = mods
            .entries
            .extract_if(.., |e| {
                matches!(e, Entry::Mod(m) if m.path.as_ref().is_some_and(|p| moved.contains(p)))
            })
            .collect();
        mods.entries.push(Entry::Group(Group { name, entries }));
    }
    mods.save(game, manager);

    let file = File::mods(game);
    let mut details = config::snapshot(&file);
    for found in scan(manager)? {
        let folder = found.path.as_deref().map(name).unwrap_or_default();
        if details.get(&folder).is_some_and(Value::is_table)
            && let Some(entry) = details.remove(&folder)
        {
            details.insert(found.id, entry);
        }
    }
    config::replace(&file, details);
    Ok(())
}

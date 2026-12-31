use crate::storage::SOURCE_FILE;
use crate::{ModManager, ModNaming, deployment};
pub use deployment::write as write_file;

use anyhow::{Context, Result, bail, ensure};
use jwalk::WalkDir;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, Value, key};
use shared::downloads;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// New mods are installed to the first one
pub const MOD_DIRS: &[&str] = &["AuroraMods", "~mods"];
pub const ADDONS_DIR: &str = "AuroraAddons";
pub const PROFILES_DIR: &str = "AuroraProfiles";
pub const LAYOUT_FILE: &str = "AuroraLayout.toml";
pub const INSTALLING_PREFIX: &str = "AuroraInstalling-";
pub const REPLACED_PREFIX: &str = "AuroraReplaced-";
const ID_FILE: &str = ".aurora-id";
pub const ICON_FILE: &str = "icon.png";
const V2_GROUP_PREFIX: &str = "AU GRP - ";

#[derive(Clone, Serialize, Deserialize)]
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

#[derive(Clone, Serialize, Deserialize)]
pub struct Mod {
    pub id: String,
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(skip)]
    pub enabled: bool,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    pub entries: Vec<Entry>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub name: String,
    pub note: String,
    pub character: String,
    pub icon: String,
    pub tags: Vec<String>,
}

impl Details {
    pub fn load(game: &str, id: &str) -> Self {
        config::get(&File::mods(game), id).unwrap_or_default()
    }

    pub fn save(&self, game: &str, id: &str) {
        config::set(&File::mods(game), id, self);
    }
}

impl Mod {
    pub fn title(&self, naming: &ModNaming) -> String {
        let folder = self.path.as_deref().map(name).unwrap_or_default();
        naming
            .ignored_suffixes
            .iter()
            .find_map(|suffix| folder.strip_suffix(suffix))
            .unwrap_or(&folder)
            .to_string()
    }

    pub fn files(&self) -> Vec<(PathBuf, u64)> {
        self.path
            .iter()
            .flat_map(WalkDir::new)
            .flatten()
            .filter(|entry| entry.file_type().is_file())
            .filter_map(|entry| Some((entry.path(), entry.metadata().ok()?.len())))
            .collect()
    }

    pub fn set_enabled(&mut self, manager: &dyn ModManager, enabled: bool) -> Result<()> {
        let naming = manager.naming();
        for (path, _) in self.files() {
            let file = name(&path);
            let lower = file.to_lowercase();
            let active = lower.strip_suffix(naming.disabled_suffix);
            let toggles = naming
                .toggle_extensions
                .iter()
                .any(|ext| active.unwrap_or(&lower).ends_with(&format!(".{ext}")));
            if !toggles || active.is_none() == enabled {
                continue;
            }
            let renamed = if enabled {
                file[..file.len() - naming.disabled_suffix.len()].to_string()
            } else {
                format!("{file}{}", naming.disabled_suffix)
            };
            deployment::rename(manager.id(), &path, &path.with_file_name(renamed))
                .with_context(|| format!("could not rename {file}"))?;
        }
        self.enabled = enabled;
        Ok(())
    }

    pub fn set_icon(&self, manager: &dyn ModManager, file: Option<&Path>) -> Result<()> {
        let folder = self.path.as_ref().context("the mod's folder is missing")?;
        let target = folder.join(ICON_FILE);
        match file {
            Some(file) => deployment::copy(manager.id(), file, &target),
            None => deployment::remove_file(manager.id(), &target),
        }
    }
}

impl PakMods {
    pub fn folder(manager: &dyn ModManager) -> Result<PathBuf> {
        let dirs = manager.mod_dirs().context("no mod folders")?;
        let dir = dirs.into_iter().next().context("no mod folders")?;
        if !dir.exists() {
            deployment::directory(manager.id(), &dir)?;
        }
        
        Ok(dir)
    }

    pub fn sources(manager: &dyn ModManager, paths: Vec<PathBuf>) -> Vec<Vec<PathBuf>> {
        let naming = manager.naming();
        let mut mods = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
        for path in paths {
            let key = if path.is_file() && is_mod_file(&path, &naming) {
                path.with_extension("")
            } else {
                path.clone()
            };
            mods.entry(key).or_default().push(path);
        }
        mods.into_values().collect()
    }

    pub fn existing(manager: &dyn ModManager, files: &[PathBuf]) -> Option<PathBuf> {
        let folder = folder_name(files.first()?)?;
        manager
            .mod_dirs()?
            .iter()
            .map(|dir| dir.join(&folder))
            .find(|path| path.exists())
    }

    pub fn install(
        manager: &dyn ModManager,
        sources: &[Vec<PathBuf>],
        replace: bool,
    ) -> Vec<Result<PathBuf>> {
        sources
            .iter()
            .map(|files| {
                install_mod(manager, files, replace)
                    .with_context(|| format!("could not install {}", files[0].display()))
            })
            .collect()
    }

    pub fn install_url(
        manager: &dyn ModManager,
        url: &str,
        file_name: &str,
        replace: bool,
    ) -> Result<PathBuf> {
        ensure!(downloads::online(), "offline, can't download {file_name}");
        
        let file_name = Path::new(file_name)
            .file_name()
            .context("invalid file name")?;
        let file = config::root().join("downloads").join(file_name);
        downloads::fetch(url, &file, |_, _| {})?;
        
        let installed = install_mod(manager, std::slice::from_ref(&file), replace);
        let _ = fs::remove_file(&file);
        
        installed
    }

    pub fn load(game: &str, manager: &dyn ModManager) -> Result<Self> {
        let dirs = manager.mod_dirs().context("no mod folders")?;
        let mut found = scan(&dirs, manager);
        let mut mods = config::get(&File::game(game), key::MODS_LAYOUT)
            .map(|entries| Self { entries })
            .or_else(|| Self::read(&manager.layout_backup()?))
            .unwrap_or_default();
        dedupe(&mut mods.entries, &mut HashSet::new());
        sync(&mut mods.entries, &mut found);
        mods.entries.extend(found.into_iter().map(Entry::Mod));
        Ok(mods)
    }

    pub fn save(&self, game: &str, manager: &dyn ModManager) {
        config::set(&File::game(game), key::MODS_LAYOUT, &self.entries);
        let backup = || -> Result<()> {
            let path = manager.layout_backup().context("no backup location")?;
            deployment::write(manager.id(), &path, toml::to_string(self)?)
        };
        if let Err(e) = backup() {
            warn!("could not back up the mod layout: {e:#}");
        }
    }

    fn read(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        toml::from_str(&text)
            .inspect_err(|e| warn!("could not read {}: {e}", path.display()))
            .ok()
    }

    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.entries.iter().filter_map(|entry| match entry {
            Entry::Group(group) => Some(group),
            _ => None,
        })
    }

    pub fn group_mut(&mut self, index: usize) -> Option<&mut Group> {
        let index = self.group_index(index)?;
        match &mut self.entries[index] {
            Entry::Group(group) => Some(group),
            _ => None,
        }
    }

    fn group_index(&self, index: usize) -> Option<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| matches!(entry, Entry::Group(_)))
            .nth(index)
            .map(|(i, _)| i)
    }

    pub fn ungroup(&mut self, index: usize) {
        if let Some(index) = self.group_index(index)
            && let Entry::Group(group) = self.entries.remove(index)
        {
            self.entries.splice(index..index, group.entries);
        }
    }

    pub fn get(&self, id: &str) -> Option<&Mod> {
        list(&self.entries).into_iter().find(|m| m.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Mod> {
        let path = locate(&self.entries, id)?;
        let (&index, parent) = path.split_last()?;
        match children(&mut self.entries, parent)?.get_mut(index)? {
            Entry::Mod(found) => Some(found),
            _ => None,
        }
    }

    pub fn delete(&mut self, manager: &dyn ModManager, id: &str) -> Result<()> {
        let folder = self.get(id).and_then(|m| m.path.clone());
        let folder = folder.context("the mod's folder is missing")?;
        deployment::remove_folder(manager.id(), &folder)
            .with_context(|| format!("could not delete {}", folder.display()))?;
        if let Some(path) = locate(&self.entries, id)
            && let Some((&index, parent)) = path.split_last()
            && let Some(entries) = children(&mut self.entries, parent)
        {
            entries.remove(index);
        }
        Ok(())
    }

    pub fn move_to_group(&mut self, ids: &[String], group: Option<usize>) {
        for id in ids {
            let mut to = Vec::new();
            if let Some(group) = group {
                let Some(index) = self.group_index(group) else {
                    return;
                };
                to.push(index);
            }
            to.push(usize::MAX);
            if let Some(from) = locate(&self.entries, id) {
                self.move_entry(&from, &to);
            }
        }
    }

    pub fn place(&mut self, ids: &[String], target: &str, mut after: bool) {
        let mut target = target;
        for id in ids {
            if id != target
                && let (Some(from), Some(mut to)) =
                    (locate(&self.entries, id), locate(&self.entries, target))
            {
                if let Some(last) = to.last_mut() {
                    *last += after as usize;
                }
                self.move_entry(&from, &to);
                (target, after) = (id, true);
            }
        }
    }

    pub fn move_entry(&mut self, from: &[usize], to: &[usize]) -> Option<()> {
        if to.len() > from.len() && to.starts_with(from) {
            return None;
        }
        let (&from_i, from_parent) = from.split_last()?;
        let mut to = to.to_vec();
        let depth = from_parent.len();
        if to.len() > depth && to.starts_with(from_parent) && to[depth] > from_i {
            to[depth] -= 1;
        }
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

pub fn list(entries: &[Entry]) -> Vec<&Mod> {
    entries
        .iter()
        .flat_map(|entry| match entry {
            Entry::Mod(m) if m.path.is_some() => vec![m],
            Entry::Group(group) => list(&group.entries),
            _ => Vec::new(),
        })
        .collect()
}

pub(crate) fn exclude(entries: &mut Vec<Entry>, ids: &[String]) {
    entries.retain_mut(|entry| match entry {
        Entry::Mod(found) => !ids.contains(&found.id),
        Entry::Group(group) => {
            let empty = group.entries.is_empty();
            exclude(&mut group.entries, ids);
            empty || !group.entries.is_empty()
        }
        Entry::Invalid(_) => true,
    });
}

fn locate(entries: &[Entry], id: &str) -> Option<Vec<usize>> {
    entries.iter().enumerate().find_map(|(i, entry)| {
        let mut path = match entry {
            Entry::Mod(m) if m.id == id => Vec::new(),
            Entry::Group(group) => locate(&group.entries, id)?,
            _ => return None,
        };
        path.insert(0, i);
        Some(path)
    })
}

fn folder_name(source: &Path) -> Option<String> {
    let name = if source.is_dir() {
        source.file_name()
    } else {
        source.file_stem()
    };
    let name = name?.to_string_lossy();
    let name = name.trim_end_matches([' ', '.']);
    (!name.is_empty()).then(|| name.to_string())
}

pub(crate) fn copy_dir(id: &str, from: &Path, to: &Path) -> Result<()> {
    deployment::directory(id, to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy_dir(id, &from, &to)?;
        } else {
            deployment::copy(id, &from, &to)?;
        }
    }
    Ok(())
}

pub(crate) fn extract(id: &str, archive: &Path, target: &Path) -> Result<()> {
    let temp = config::root()
        .join("downloads")
        .join(format!("{:016x}", fastrand::u64(..)));
    fs::create_dir_all(&temp)?;
    let result = downloads::extract(archive, &temp)
        .map_err(Into::into)
        .and_then(|()| copy_dir(id, &temp, target));
    let _ = fs::remove_dir_all(&temp);
    result
}

fn install_mod(manager: &dyn ModManager, files: &[PathBuf], replace: bool) -> Result<PathBuf> {
    let id = manager.id();
    let dir = PakMods::folder(manager)?;
    let folder = folder_name(&files[0]).context("invalid file name")?;

    let existing = PakMods::existing(manager, files).filter(|_| replace);
    let target = existing
        .clone()
        .unwrap_or_else(|| dir.join(unique(&folder, |name| dir.join(name).exists())));
    let staging = dir.with_file_name(format!("{INSTALLING_PREFIX}{folder}"));
    let replaced = dir.with_file_name(format!("{REPLACED_PREFIX}{folder}"));
    for leftover in [&staging, &replaced] {
        if leftover.exists() {
            deployment::remove_folder(id, leftover)?;
        }
    }

    let result = fill(manager, &staging, files).and_then(|()| {
        if existing.is_some() {
            for file in [ID_FILE, ICON_FILE, SOURCE_FILE] {
                let _ = deployment::copy(id, &target.join(file), &staging.join(file));
            }
            deployment::rename(id, &target, &replaced)
                .context("could not replace the old version")?;
        }
        deployment::rename(id, &staging, &target).context("could not move the mod into place")
    });
    if let Err(e) = result {
        let _ = deployment::remove_folder(id, &staging);
        if replaced.exists() {
            let _ = deployment::rename(id, &replaced, &target);
        }
        return Err(e);
    }
    let _ = deployment::remove_folder(id, &replaced);

    info!("installed {}", target.display());
    Ok(target)
}

fn fill(manager: &dyn ModManager, staging: &Path, files: &[PathBuf]) -> Result<()> {
    let id = manager.id();
    let naming = manager.naming();
    deployment::directory(id, staging)?;
    
    for file in files {
        if file.is_dir() {
            copy_dir(id, file, staging)?;
        } else if is_mod_file(file, &naming) {
            deployment::copy(id, file, &staging.join(name(file)))?;
        } else if downloads::is_archive(file) {
            extract(id, file, staging)?;
        } else {
            bail!("unsupported file type");
        }
    }
    for file in [ID_FILE, SOURCE_FILE] {
        deployment::remove_file(id, &staging.join(file))?;
    }
    is_enabled(staging, &naming).context("no mod files found")?;
    
    Ok(())
}

pub fn is_mod_file(path: &Path, naming: &ModNaming) -> bool {
    let file = name(path).to_lowercase();
    let file = file.strip_suffix(naming.disabled_suffix).unwrap_or(&file);
    naming
        .extensions
        .iter()
        .any(|ext| file.ends_with(&format!(".{ext}")))
}

pub(crate) fn scan(dirs: &[PathBuf], manager: &dyn ModManager) -> Vec<Mod> {
    let naming = manager.naming();
    let mut ids = HashSet::new();
    dirs.iter()
        .flat_map(|dir| folders(dir))
        .filter_map(|path| {
            let enabled = is_enabled(&path, &naming)?;
            let id = unique_id(manager.id(), &path, &mut ids);
            Some(Mod {
                id,
                path: Some(path),
                enabled,
            })
        })
        .collect()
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

pub(crate) fn saved_id(path: &Path) -> Option<String> {
    let saved = fs::read_to_string(path.join(ID_FILE)).ok()?;
    let saved = saved.trim();
    (!saved.is_empty()).then(|| saved.into())
}

fn unique_id(game: &str, path: &Path, ids: &mut HashSet<String>) -> String {
    if let Some(saved) = saved_id(path)
        && ids.insert(saved.clone())
    {
        return saved;
    }
    
    let file = path.join(ID_FILE);
    let id = format!("{:016x}", fastrand::u64(..));
    if let Err(e) = deployment::write(game, &file, &id) {
        warn!("could not save the mod ID to {}: {e:#}", file.display());
    }
    ids.insert(id.clone());
    id
}

fn dedupe(entries: &mut Vec<Entry>, seen: &mut HashSet<String>) {
    entries.reverse();
    entries.retain_mut(|entry| match entry {
        Entry::Mod(found) => seen.insert(found.id.clone()),
        Entry::Group(group) => {
            dedupe(&mut group.entries, seen);
            true
        }
        Entry::Invalid(_) => true,
    });
    entries.reverse();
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

pub(crate) fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.ends_with(ADDONS_DIR))
        .collect();
    out.sort();
    out
}

pub(crate) fn unique(name: &str, taken: impl Fn(&str) -> bool) -> String {
    std::iter::once(name.to_string())
        .chain((2..).map(|n| format!("{name} ({n})")))
        .find(|name| !taken(name))
        .unwrap_or_default()
}

pub(crate) fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn migrate_v2(game: &str, manager: &dyn ModManager) -> Result<()> {
    let dirs = manager.mod_dirs().context("no mod folders")?;
    let file = File::mods(game);
    let details = config::snapshot(&file);
    let outdated = dirs.iter().flat_map(|dir| folders(dir)).any(|folder| {
        let name = name(&folder);
        name.starts_with(V2_GROUP_PREFIX) || details.get(&name).is_some_and(Value::is_table)
    });
    if !outdated {
        return Ok(());
    }
    deployment::ready()?;

    let mut groups = Vec::new();
    for dir in &dirs {
        for folder in folders(dir) {
            let folder_name = name(&folder);
            let Some(group) = folder_name.strip_prefix(V2_GROUP_PREFIX) else {
                continue;
            };
            let mut moved = Vec::new();
            for source in folders(&folder) {
                let target = dir.join(unique(&name(&source), |name| dir.join(name).exists()));
                match deployment::rename(game, &source, &target) {
                    Ok(()) => moved.push(target),
                    Err(e) => warn!("could not move {}: {e:#}", source.display()),
                }
            }
            let empty = fs::read_dir(&folder).is_ok_and(|mut entries| entries.next().is_none());
            let removed = empty && deployment::remove_folder(game, &folder).is_ok();
            if removed || !moved.is_empty() {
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
        mods.entries.push(Entry::Group(Group {
            name,
            entries,
            ..Default::default()
        }));
    }
    mods.save(game, manager);

    let mut details = config::snapshot(&file);
    for found in scan(&dirs, manager) {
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

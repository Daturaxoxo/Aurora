use crate::mods::{self, Details, Entry, Mod, PakMods};
use crate::storage::Storage;
use crate::{ModManager, deployment};

use anyhow::{Context, Result, ensure};
use jwalk::WalkDir;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, Table};
use shared::downloads;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const BACKUP_FILE: &str = "profiles.toml";
const PACK_FILE: &str = "profile.toml";

#[derive(Default, Serialize, Deserialize)]
pub struct Profiles {
    pub active: usize,
    pub list: Vec<Profile>,
}

#[derive(Serialize, Deserialize)]
pub struct Profile {
    id: String,
    pub name: String,
    pub description: String,
    pub created: SystemTime,
    pub used: Option<SystemTime>,
    #[serde(default)]
    layout: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
pub struct Export {
    pub name: String,
    pub description: String,
    layout: Vec<Entry>,
    pub mods: BTreeMap<String, Details>,
}

impl Export {
    pub fn read(file: &Path) -> Option<Self> {
        let text = downloads::read_zipped(file, PACK_FILE).ok()?;
        toml::from_str(&text)
            .inspect_err(|e| warn!("could not read the profile {}: {e}", file.display()))
            .ok()
    }
}

impl Profiles {
    pub fn load(game: &str, manager: &dyn ModManager) -> Result<Self> {
        let valid = |profiles: &Self| profiles.active < profiles.list.len();
        let saved = config::snapshot(&File::profiles(game)).try_into().ok();
        if let Some(profiles) = saved.filter(valid) {
            return Ok(profiles);
        }
        let backup = fs::read_to_string(root(manager)?.join(BACKUP_FILE))
            .ok()
            .and_then(|text| toml::from_str(&text).ok());
        let profiles = backup.filter(valid).unwrap_or_else(|| {
            let mut profiles = Self::default();
            profiles.add("Default", "");
            profiles.list[0].used = Some(SystemTime::now());
            profiles
        });
        profiles.save(game, manager)?;
        
        Ok(profiles)
    }

    pub(crate) fn save(&self, game: &str, manager: &dyn ModManager) -> Result<()> {
        config::replace(&File::profiles(game), Table::try_from(self)?);
        config::flush();

        let backup = || -> Result<()> {
            let dir = root(manager)?;
            deployment::directory(game, &dir)?;
            deployment::write(game, &dir.join(BACKUP_FILE), toml::to_string(self)?)
        };
        if let Err(e) = backup() {
            warn!("could not back up the mod profiles: {e:#}");
        }

        Ok(())
    }

    pub fn mods(&self, manager: &dyn ModManager, index: usize) -> Result<Vec<Mod>> {
        Ok(mods::scan(&self.dirs(manager, index)?, manager))
    }

    pub fn switch(&mut self, game: &str, manager: &dyn ModManager, index: usize) -> Result<()> {
        ensure!(index < self.list.len(), "unknown profile");
     
        if index == self.active {
            return Ok(());
        }
        let old = self.active;
        let layout = self.layout(game, manager, old)?;
        let live = self.dirs(manager, old)?;
        let next = self.dirs(manager, index)?;
        self.active = index;
        let parked = self.dirs(manager, old)?;

        let mut moves = plan(game, &live, &parked)?;
        moves.extend(plan(game, &next, &live)?);
        move_all(game, &moves)?;
        self.list[old].layout = layout;
        self.list[index].used = Some(SystemTime::now());
        let entries = std::mem::take(&mut self.list[index].layout);
        PakMods { entries }.save(game, manager);
        self.save(game, manager)?;
        info!("switched to the mod profile {}", self.list[index].name);
     
        Ok(())
    }

    /// Creates a profile with a copy of another one's mods, or without any
    pub fn create(
        &mut self,
        game: &str,
        manager: &dyn ModManager,
        name: &str,
        description: &str,
        source: Option<usize>,
    ) -> Result<usize> {
        let index = self.add(name, description);
        if let Some(source) = source {
            self.list[index].layout = self.layout(game, manager, source)?;
        }
        let copy = || -> Result<()> {
            deployment::directory(game, &self.dir(manager, index)?)?;
            let Some(source) = source else { return Ok(()) };
            let targets = self.dirs(manager, index)?;
            for (from, to) in self.dirs(manager, source)?.iter().zip(targets) {
                if from.is_dir() {
                    link_dir(manager, from, &to)?;
                }
            }
            Ok(())
        };
        self.finish(game, manager, index, copy())?;
       
        Ok(index)
    }

    pub fn edit(
        &mut self,
        game: &str,
        manager: &dyn ModManager,
        index: usize,
        name: &str,
        description: &str,
    ) -> Result<()> {
        ensure!(index < self.list.len(), "unknown profile");
        self.list[index].name = self.unique_name(name, Some(index));
        self.list[index].description = description.trim().into();
        self.save(game, manager)
    }

    pub fn delete(&mut self, game: &str, manager: &dyn ModManager, index: usize) -> Result<()> {
        ensure!(index > 0, "the default profile can't be deleted");
        ensure!(index < self.list.len(), "unknown profile");
        
        if index == self.active {
            self.switch(game, manager, 0)?;
        }
        let mut entries = self.layout(game, manager, 0)?;
        let owned: Vec<String> = self
            .mods(manager, 0)?
            .into_iter()
            .map(|found| found.id)
            .collect();
        let skipped: Vec<PathBuf> = self
            .mods(manager, index)?
            .into_iter()
            .filter(|found| owned.contains(&found.id))
            .filter_map(|found| found.path)
            .collect();
        mods::exclude(&mut self.list[index].layout, &owned);
        entries.append(&mut self.list[index].layout);

        let targets = self.dirs(manager, 0)?;
        for (source, target) in self.dirs(manager, index)?.iter().zip(&targets) {
            if !source.exists() {
                continue;
            }
            deployment::directory(game, target)?;
            for entry in fs::read_dir(source)? {
                let path = entry?.path();
                if skipped.contains(&path) {
                    continue;
                }
                let name = mods::unique(&mods::name(&path), |name| target.join(name).exists());
                deployment::rename(game, &path, &target.join(name))
                    .with_context(|| format!("could not move {}", path.display()))?;
            }
        }

        if self.active == 0 {
            PakMods { entries }.save(game, manager);
        } else {
            self.list[0].layout = entries;
        }

        let dir = self.dir(manager, index)?;
        if dir.exists() {
            deployment::remove_folder(game, &dir)?;
        }
        self.list.remove(index);
        if self.active > index {
            self.active -= 1;
        }
        
        self.save(game, manager)
    }

    pub fn export(
        &self,
        game: &str,
        manager: &dyn ModManager,
        index: usize,
        ids: &[String],
        file: &Path,
    ) -> Result<()> {
        let dirs = self.dirs(manager, index)?;
        let root = dirs
            .first()
            .and_then(|dir| dir.parent())
            .context("no mod folders")?;
        let mut pack = Export {
            name: self.list[index].name.clone(),
            description: self.list[index].description.clone(),
            layout: self.layout(game, manager, index)?,
            mods: BTreeMap::new(),
        };
        let mut files = Vec::new();
        for found in self.mods(manager, index)? {
            let Some(path) = found.path.as_ref().filter(|_| ids.contains(&found.id)) else {
                continue;
            };
            for entry in WalkDir::new(path).skip_hidden(false) {
                let entry = entry?;
                if entry.file_type().is_file() {
                    files.push(entry.path());
                }
            }
            let mut details = Details::load(game, &found.id);
            if details.name.is_empty() {
                details.name = found.title(&manager.naming());
            }
            pack.mods.insert(found.id, details);
        }

        let info = toml::to_string(&pack)?;
        downloads::compress(file, root, &files, (PACK_FILE, &info))
            .inspect_err(|_| drop(fs::remove_file(file)))
            .with_context(|| format!("could not write {}", file.display()))
    }

    pub fn import(
        &mut self,
        game: &str,
        manager: &dyn ModManager,
        file: &Path,
        name: &str,
        ids: &[String],
    ) -> Result<()> {
        let pack = Export::read(file).context("this isn't an Aurora mod profile")?;
        let index = self.add(name, &pack.description);
        self.list[index].layout = pack.layout;
        let extract = || -> Result<()> {
            mods::extract(game, file, &self.dir(manager, index)?)?;
            self.adopt(game, manager, index)?;
            for found in self.mods(manager, index)? {
                if let Some(path) = found.path.filter(|_| !ids.contains(&found.id)) {
                    deployment::remove_folder(game, &path)?;
                }
            }
            Ok(())
        };
        self.finish(game, manager, index, extract())?;

        for (id, details) in pack.mods {
            if ids.contains(&id) && config::get::<Details>(&File::mods(game), &id).is_none() {
                details.save(game, &id);
            }
        }
        Ok(())
    }

    fn add(&mut self, name: &str, description: &str) -> usize {
        self.list.push(Profile {
            id: format!("{:016x}", fastrand::u64(..)),
            name: self.unique_name(name, None),
            description: description.trim().into(),
            created: SystemTime::now(),
            used: None,
            layout: Vec::new(),
        });
        self.list.len() - 1
    }

    fn finish(
        &self,
        game: &str,
        manager: &dyn ModManager,
        index: usize,
        result: Result<()>,
    ) -> Result<()> {
        result
            .and_then(|()| self.save(game, manager))
            .inspect_err(|_| {
                if let Ok(dir) = self.dir(manager, index) {
                    let _ = deployment::remove_folder(game, &dir);
                }
            })
    }

    fn unique_name(&self, name: &str, own: Option<usize>) -> String {
        mods::unique(name.trim(), |name| {
            self.list.iter().enumerate().any(|(i, profile)| {
                Some(i) != own && profile.name.to_lowercase() == name.to_lowercase()
            })
        })
    }

    fn dir(&self, manager: &dyn ModManager, index: usize) -> Result<PathBuf> {
        Ok(root(manager)?.join(&self.list[index].id))
    }

    fn dirs(&self, manager: &dyn ModManager, index: usize) -> Result<Vec<PathBuf>> {
        let storage = manager.storage().context("no mod folders")?;
        Ok(self.dirs_in(&storage, index))
    }

    pub(crate) fn dirs_in(&self, storage: &Storage, index: usize) -> Vec<PathBuf> {
        if index == self.active {
            return storage.dirs.clone();
        }
        let parked = storage.profiles.join(&self.list[index].id);
        storage
            .dirs
            .iter()
            .map(|dir| parked.join(mods::name(dir)))
            .collect()
    }

    /// Profiles exported with another loading method have different mod folders
    fn adopt(&self, game: &str, manager: &dyn ModManager, index: usize) -> Result<()> {
        let dirs = self.dirs(manager, index)?;
        for folder in mods::folders(&self.dir(manager, index)?) {
            if dirs.contains(&folder) {
                continue;
            }
            deployment::directory(game, &dirs[0])?;
            for path in mods::folders(&folder) {
                let name = mods::unique(&mods::name(&path), |name| dirs[0].join(name).exists());
                deployment::rename(game, &path, &dirs[0].join(name))?;
            }
            deployment::remove_folder(game, &folder)?;
        }
        Ok(())
    }

    fn layout(&self, game: &str, manager: &dyn ModManager, index: usize) -> Result<Vec<Entry>> {
        if index == self.active {
            return Ok(PakMods::load(game, manager)?.entries);
        }
        Ok(self.list[index].layout.clone())
    }
}

fn root(manager: &dyn ModManager) -> Result<PathBuf> {
    manager.profiles_dir().context("no profiles folder")
}

fn link_dir(manager: &dyn ModManager, from: &Path, to: &Path) -> Result<()> {
    let id = manager.id();
    deployment::directory(id, to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == mods::ADDONS_DIR {
            continue;
        }
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            link_dir(manager, &from, &to)?;
        } else if !mods::is_mod_file(&from, &manager.naming())
            || deployment::link(id, &from, &to).is_err()
        {
            deployment::copy(id, &from, &to)?;
        }
    }
    Ok(())
}

fn plan(game: &str, from: &[PathBuf], to: &[PathBuf]) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut moves = Vec::new();
    for (from, to) in from.iter().zip(to).filter(|(from, _)| from.exists()) {
        deployment::directory(game, to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if entry.file_name() == mods::ADDONS_DIR {
                continue;
            }
            moves.push((entry.path(), to.join(entry.file_name())));
        }
    }
    Ok(moves)
}

fn move_all(game: &str, moves: &[(PathBuf, PathBuf)]) -> Result<()> {
    for (i, (from, to)) in moves.iter().enumerate() {
        if let Err(e) = deployment::rename(game, from, to) {
            for (from, to) in moves[..i].iter().rev() {
                let _ = deployment::rename(game, to, from);
            }
            return Err(e).with_context(|| {
                format!(
                    "could not move {}, close the game and any window that has it open",
                    from.display()
                )
            });
        }
    }
    Ok(())
}

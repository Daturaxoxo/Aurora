use crate::mods::{self, ADDONS_DIR, LAYOUT_FILE, MOD_DIRS, PROFILES_DIR, PakMods};
use crate::monitor::{self, GameStatus};
use crate::profiles::Profiles;
use crate::{ModManager, deployment};

use anyhow::{Context, Result, bail, ensure};
use jwalk::WalkDir;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, key};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const SOURCE_FILE: &str = ".aurora_source.toml";
const STAGING_DIR: &str = "AuroraMigration";
const ASSET_LOADER: &str = "asset-loader";
const SIGNATURE: &str = "signature";

static MOVING: AtomicBool = AtomicBool::new(false);

/// Source of a mod, inside the game's files
#[derive(Serialize, Deserialize)]
struct Source {
    folder: String,
    name: String,
}

pub struct Progress {
    pub current: usize,
    pub total: usize,
    pub name: String,
    pub value: f32,
    pub finishing: bool,
}

struct Item {
    name: String,
    from: PathBuf,
    staged: PathBuf,
    to: PathBuf,
    source: Option<Source>,
    files: Vec<(PathBuf, u64)>,
}

pub struct Storage {
    pub dirs: Vec<PathBuf>,
    pub addons: PathBuf,
    pub profiles: PathBuf,
    pub layout: PathBuf,
}

impl Storage {
    pub(crate) fn game(paks: &Path) -> Self {
        Self {
            dirs: MOD_DIRS.iter().map(|dir| paks.join(dir)).collect(),
            addons: paks.join(ADDONS_DIR),
            profiles: paks.with_file_name(PROFILES_DIR),
            layout: paks.join(LAYOUT_FILE),
        }
    }

    pub(crate) fn aurora(id: &str) -> Self {
        let data = config::root().join("games").join(id);
        let mods = config::root().join("Mods").join(id);
        Self {
            addons: mods.join(ADDONS_DIR),
            dirs: vec![mods],
            profiles: data.join(PROFILES_DIR),
            layout: data.join(LAYOUT_FILE),
        }
    }
}

pub fn asset_loader(id: &str) -> bool {
    config::setting::<String>(id, key::MOD_LOADING).as_deref() == Some(ASSET_LOADER)
}

pub(crate) fn moving() -> bool {
    MOVING.load(Ordering::SeqCst)
}

/// Moves every mod to where the chosen loading method needs them and switches
/// to it, returns false if it was cancelled
pub fn migrate(
    manager: &dyn ModManager,
    to_aurora: bool,
    cancelled: &AtomicBool,
    progress: impl Fn(Progress),
) -> Result<bool> {
    ensure!(
        !MOVING.swap(true, Ordering::SeqCst),
        "mods are already being moved"
    );
    
    let result = run(manager, to_aurora, cancelled, progress);
    MOVING.store(false, Ordering::SeqCst);
    
    result
}

fn run(
    manager: &dyn ModManager,
    to_aurora: bool,
    cancelled: &AtomicBool,
    progress: impl Fn(Progress),
) -> Result<bool> {
    let game = manager.id();
    if asset_loader(game) == to_aurora {
        return Ok(true);
    }
    
    ensure!(
        monitor::status(manager) == GameStatus::Idle && !monitor::is_running(manager)?,
        "close {} first",
        manager.name()
    );
    deployment::ready()?;
    mods::migrate_v2(game, manager)?;

    let paks = manager.paks_dir().context("the game's folder is missing")?;
    let (from, to) = if to_aurora {
        (Storage::game(&paks), Storage::aurora(game))
    } else {
        (Storage::aurora(game), Storage::game(&paks))
    };
    let staging = to.profiles.join(STAGING_DIR);
    deployment::remove_folder(game, &staging)?;

    let layout = PakMods::load(game, manager)?;
    let profiles = Profiles::load(game, manager)?;
    let items = plan(manager, &profiles, &from, &to, to_aurora)?;

    let copied = copy(game, &items, cancelled, &progress);
    if !matches!(copied, Ok(true)) {
        discard(game, &staging);
        return copied;
    }
    if let Some(last) = items.last() {
        progress(Progress {
            current: items.len(),
            total: items.len(),
            name: last.name.clone(),
            value: 1.0,
            finishing: true,
        });
    }
    let placed = place(game, &items);
    discard(game, &staging);
    placed?;

    let method = if to_aurora { ASSET_LOADER } else { SIGNATURE };
    config::set(&File::game(game), key::MOD_LOADING, method);
    config::flush();
    layout.save(game, manager);
    profiles.save(game, manager)?;
    info!("moved {} mods, {game} now uses {method}", items.len());

    let mut left = 0;
    for item in &items {
        if let Err(e) = deployment::remove_folder(game, &item.from) {
            warn!("could not delete {}: {e:#}", item.from.display());
            left += 1;
        }

    }
    ensure!(
        left == 0,
        "the mods were moved, but {left} could not be deleted from their old folder"
    );
    Ok(true)
}

fn plan(
    manager: &dyn ModManager,
    profiles: &Profiles,
    from: &Storage,
    to: &Storage,
    to_aurora: bool,
) -> Result<Vec<Item>> {
    let staging = to.profiles.join(STAGING_DIR);
    let mut items = Vec::new();
    let mut taken = HashSet::new();
    for index in 0..profiles.list.len() {
        let targets = profiles.dirs_in(to, index);
        for found in mods::scan(&profiles.dirs_in(from, index), manager) {
            let Some(path) = found.path.clone() else {
                continue;
            };
            let source = if to_aurora {
                Some(Source {
                    folder: path.parent().map(mods::name).unwrap_or_default(),
                    name: mods::name(&path),
                })
            } else {
                read_source(&path)
            };
            let dir = source
                .as_ref()
                .and_then(|source| targets.iter().find(|dir| mods::name(dir) == source.folder))
                .unwrap_or(&targets[0]);
            let folder = source
                .as_ref()
                .map(|source| mods::name(Path::new(&source.name)))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| mods::name(&path));
            let key = |name: &str| dir.join(name).to_string_lossy().to_lowercase();
            let folder = mods::unique(&folder, |name| {
                let target = dir.join(name);
                // The same mod can be left over from a migration that was interrupted
                let leftover = mods::saved_id(&target).as_ref() == Some(&found.id);
                taken.contains(&key(name)) || (target.exists() && !leftover)
            });
            taken.insert(key(&folder));

            items.push(Item {
                name: found.title(&manager.naming()),
                staged: staging.join(items.len().to_string()),
                to: dir.join(folder),
                source: source.filter(|_| to_aurora),
                files: files(&path)?,
                from: path,
            });
        }
    }
    
    Ok(items)
}

fn read_source(folder: &Path) -> Option<Source> {
    let file = folder.join(SOURCE_FILE);
    toml::from_str(&fs::read_to_string(&file).ok()?)
        .inspect_err(|e| warn!("could not read {}: {e}", file.display()))
        .ok()
}

fn files(folder: &Path) -> Result<Vec<(PathBuf, u64)>> {
    let mut files = Vec::new();
    for entry in WalkDir::new(folder).skip_hidden(false) {
        let entry = entry?;
        if entry.file_type().is_file() {
            files.push((entry.path(), entry.metadata()?.len()));
        } else if !entry.file_type().is_dir() {
            bail!("{} is a link, it can't be moved", entry.path().display());
        }
    }
    Ok(files)
}

fn copy(
    game: &str,
    items: &[Item],
    cancelled: &AtomicBool,
    progress: &impl Fn(Progress),
) -> Result<bool> {
    let size: u64 = items
        .iter()
        .flat_map(|item| &item.files)
        .map(|(_, size)| size)
        .sum();
    let mut done = 0;
    for (item, current) in items.iter().zip(1..) {
        let report = |done: u64| {
            progress(Progress {
                current,
                total: items.len(),
                name: item.name.clone(),
                value: done as f32 / size.max(1) as f32,
                finishing: false,
            })
        };
        report(done);
        deployment::directory(game, &item.staged)?;
        for (file, size) in &item.files {
            if cancelled.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let relative = file.strip_prefix(&item.from)?;
            if relative == Path::new(SOURCE_FILE) {
                continue;
            }
            let target = item.staged.join(relative);
            if let Some(parent) = target.parent().filter(|dir| *dir != item.staged) {
                deployment::directory(game, parent)?;
            }
            deployment::copy(game, file, &target)
                .with_context(|| format!("could not copy {}", file.display()))?;
            done += size;
            report(done);
        }
        if let Some(source) = &item.source {
            let file = item.staged.join(SOURCE_FILE);
            deployment::write(game, &file, toml::to_string(source)?)?;
        }
    }
    
    Ok(!cancelled.load(Ordering::SeqCst))
}

fn place(game: &str, items: &[Item]) -> Result<()> {
    for (i, item) in items.iter().enumerate() {
        let placed = || -> Result<()> {
            deployment::directory(game, item.to.parent().context("no mod folder")?)?;
            deployment::remove_folder(game, &item.to)?;
            deployment::rename(game, &item.staged, &item.to)
        };
        if let Err(e) = placed() {
            for item in &items[..i] {
                discard(game, &item.to);
            }
            return Err(e).with_context(|| format!("could not move {}", item.name));
        }
    }
    
    Ok(())
}

fn discard(game: &str, folder: &Path) {
    if let Err(e) = deployment::remove_folder(game, folder) {
        warn!("could not delete {}: {e:#}", folder.display());
    }
}

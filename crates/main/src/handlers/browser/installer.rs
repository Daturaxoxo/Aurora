use super::addons::Latest;
use super::api::{Details, RemoteFile, batch, game, is_removed, list, listing, remote_file};
use crate::DownloadState;
use anyhow::{Context, Result, ensure};
use engine::Engine;
use engine::addons::{self, Addon, Record};
use engine::mods::{self, PakMods};
use engine::package;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config;
use shared::downloads::{self, Control};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

// i made it a consts up here in case we want to change in the future, though i doubt it. remove if you think its unnecessary -d
const SOURCE_FILE: &str = ".aurora-source.json";

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    pub mod_id: u32,
    pub file_id: u32,
    pub file_name: String,
    pub added: i64,
    pub md5: String,
    pub version: String,
    pub name: String,
    pub author: String,
    pub category: String,
    pub subcategory: String,
    pub thumbnail: String,
    pub banner: String,
    pub updated: i64,
    pub nsfw: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub id: String,
    pub path: PathBuf,
    pub source: Source,
}

#[derive(Clone, Debug)]
pub enum Status {
    Current,
    Update(RemoteFile),
    Choose,
    Removed,
}

#[derive(Clone, Debug)]
pub enum Target {
    Mod { replace: Option<Installed> },
    Addon(Addon, Latest),
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub game: &'static str,
    pub target: Target,
    pub url: String,
    pub source: Source,
    pub state: DownloadState,
    pub received: u64,
    pub total: u64,
    pub speed: u64,
    pub error: String,
    pub path: Option<PathBuf>,
}

#[derive(Clone)]
struct Entry {
    job: Job,
    engine: &'static dyn Engine,
    control: Arc<Control>,
}

pub static INSTALLING: Mutex<()> = Mutex::new(());
static QUEUE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static LISTENER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn installed(engine: &dyn Engine) -> Result<Vec<Installed>> {
    let manager = engine.mod_manager().context("no mod manager")?;
    let list = PakMods::load(engine.id(), manager)?;
    Ok(mods::list(&list.entries)
        .into_iter()
        .filter_map(|found| {
            let path = found.path.clone()?;
            let source = source(&path)?;
            Some(Installed {
                id: found.id.clone(),
                path,
                source,
            })
        })
        .collect())
}

pub fn source(folder: &Path) -> Option<Source> {
    let file = folder.join(SOURCE_FILE);
    serde_json::from_slice(&fs::read(&file).ok()?)
        .inspect_err(|e| warn!("could not read {}: {e}", file.display()))
        .ok()
        .filter(|source: &Source| source.mod_id != 0)
}

pub fn save_source(game: &str, found: &mut Installed, new: Source) {
    let _installing = INSTALLING.lock().unwrap();
    if found.source == new || source(&found.path).as_ref() != Some(&found.source) {
        return;
    }
    if let Err(e) = write_source(game, &found.path, &new) {
        warn!(
            "could not save the source of {}: {e:#}",
            found.path.display()
        );
    }
    found.source = new;
}

fn write_source(game: &str, folder: &Path, source: &Source) -> Result<()> {
    mods::write_file(
        game,
        &folder.join(SOURCE_FILE),
        serde_json::to_vec_pretty(source)?,
    )
}

pub fn check_updates(engine: &dyn Engine) -> Result<Vec<(Installed, Status)>> {
    let fields = "_idRow,_sName,_sVersion,_aFiles,_aSubmitter,_aCategory,_aSuperCategory,\
                  _aPreviewMedia,_tsDateAdded,_tsDateUpdated,_bIsTrashed,_bIsWithheld,_bIsPrivate";
    let installed = installed(engine)?;
    let mut ids: Vec<u32> = installed.iter().map(|found| found.source.mod_id).collect();
    ids.sort_unstable();
    ids.dedup();

    let mut remote = HashMap::new();
    for record in batch(&ids, fields, true).context("could not check for mod updates")? {
        if !is_removed(&record) {
            let files: Vec<_> = list(&record["_aFiles"]).map(remote_file).collect();
            let listing = listing(&record);
            remote.insert(listing.id, (listing, files));
        }
    }
    Ok(installed
        .into_iter()
        .map(|mut found| {
            let Some((listing, files)) = remote.get(&found.source.mod_id) else {
                return (found, Status::Removed);
            };
            let status = status(&found.source, files);
            let mut new = Source {
                name: listing.name.clone(),
                author: listing.author.clone(),
                category: listing.category.clone(),
                updated: listing.updated,
                ..found.source.clone()
            };
            if let Some(picture) = listing.pictures.first() {
                new.thumbnail = picture.medium.clone();
                new.banner = picture.full.clone();
            }
            if let Some(file) = files.iter().find(|file| file.id == new.file_id) {
                new.added = file.added;
                if new.version.is_empty() {
                    new.version = file.version.clone();
                }
            }
            if new.version.is_empty() && matches!(status, Status::Current) {
                new.version = listing.version.clone();
            }
            save_source(engine.id(), &mut found, new);
            (found, status)
        })
        .collect())
}

pub fn on_change(listener: impl Fn() + Send + Sync + 'static) {
    let _ = LISTENER.set(Box::new(listener));
}

pub fn jobs() -> Vec<Job> {
    QUEUE
        .lock()
        .unwrap()
        .iter()
        .map(|entry| entry.job.clone())
        .collect()
}

pub fn install(
    engine: &'static dyn Engine,
    details: &Details,
    file_id: u32,
    replace: Option<Installed>,
) -> Result<u64> {
    let game = game(engine).context("no GameBanana support")?;
    ensure!(downloads::online(), "online connections are turned off");
    ensure!(
        details.game == game,
        "this mod is not for {}",
        engine.name()
    );
    ensure!(!details.removed, "this mod was removed from GameBanana");
    let file = details
        .files
        .iter()
        .find(|file| file.id == file_id)
        .context("this file is not part of the mod")?;
    ensure!(file.installable, "{} is not a supported file", file.name);
    if replace.is_none() {
        ensure!(
            !installed(engine)?
                .iter()
                .any(|found| found.source.file_id == file_id),
            "this file is already installed"
        );
    }

    let listing = &details.listing;
    let picture = listing.pictures.first().cloned().unwrap_or_default();
    let source = Source {
        mod_id: listing.id,
        file_id,
        file_name: file.name.clone(),
        added: file.added,
        md5: file.md5.clone(),
        version: if file.version.is_empty() {
            listing.version.clone()
        } else {
            file.version.clone()
        },
        name: listing.name.clone(),
        author: listing.author.clone(),
        category: listing.category.clone(),
        subcategory: listing.subcategory.clone(),
        thumbnail: picture.medium,
        banner: picture.full,
        updated: listing.updated,
        nsfw: Some(listing.nsfw),
    };
    let url = file_url(file_id);
    enqueue(engine, Target::Mod { replace }, url, source, file.size)
}

pub fn install_addon(engine: &'static dyn Engine, addon: Addon, latest: Latest) -> Result<u64> {
    ensure!(downloads::online(), "online connections are turned off");
    let source = Source {
        file_name: latest.file_name.clone(),
        md5: latest.hash.clone(),
        version: latest.version.clone(),
        name: addon.name.clone(),
        author: addon.author.clone(),
        thumbnail: addon.image.clone(),
        ..Default::default()
    };
    let (url, size) = (latest.url.clone(), latest.size);
    enqueue(engine, Target::Addon(addon, latest), url, source, size)
}

pub(super) fn file_url(file_id: u32) -> String {
    format!("https://gamebanana.com/dl/{file_id}?toolid=22803")
}

fn enqueue(
    engine: &'static dyn Engine,
    target: Target,
    url: String,
    source: Source,
    size: u64,
) -> Result<u64> {
    static NEXT: AtomicU64 = AtomicU64::new(1);

    let job = Job {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        game: engine.id(),
        target,
        url,
        source,
        state: DownloadState::Queued,
        received: 0,
        total: size,
        speed: 0,
        error: String::new(),
        path: None,
    };
    let id = job.id;
    {
        let mut queue = QUEUE.lock().unwrap();
        ensure!(
            !queue.iter().any(|entry| {
                entry.engine.id() == engine.id()
                    && entry.job.url == job.url
                    && !matches!(
                        entry.job.state,
                        DownloadState::Completed | DownloadState::Failed
                    )
            }),
            "this file is already being installed"
        );
        queue.push(Entry {
            job,
            engine,
            control: Arc::default(),
        });
    }
    advance();
    
    Ok(id)
}

pub fn pause(id: u64) {
    edit(id, |entry| {
        if entry.job.state == DownloadState::Downloading {
            entry.control.pause(true);
            entry.job.state = DownloadState::Paused;
            entry.job.speed = 0;
        }
    });
}

pub fn resume(id: u64) {
    edit(id, |entry| {
        if entry.job.state == DownloadState::Paused {
            entry.control.pause(false);
            entry.job.state = DownloadState::Downloading;
        }
    });
}

pub fn retry(id: u64) {
    edit(id, |entry| {
        if entry.job.state == DownloadState::Failed {
            entry.control = Arc::default();
            entry.job.state = DownloadState::Queued;
            entry.job.received = 0;
            entry.job.error.clear();
        }
    });
}

pub fn cancel(id: u64) {
    QUEUE.lock().unwrap().retain(|entry| {
        if entry.job.id != id || entry.job.state == DownloadState::Installing {
            return true;
        }
        entry.control.cancel();
        false
    });
    advance();
}

pub fn clear_finished() {
    QUEUE.lock().unwrap().retain(|entry| {
        !matches!(
            entry.job.state,
            DownloadState::Completed | DownloadState::Failed
        )
    });
    advance();
}

fn edit<R>(id: u64, change: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    let result = QUEUE
        .lock()
        .unwrap()
        .iter_mut()
        .find(|entry| entry.job.id == id)
        .map(change);
    advance();
    result
}

fn advance() {
    let mut started = Vec::new();
    {
        let mut queue = QUEUE.lock().unwrap();
        let active = queue
            .iter()
            .filter(|entry| {
                matches!(
                    entry.job.state,
                    DownloadState::Downloading | DownloadState::Installing
                )
            })
            .count();
        let waiting = queue
            .iter_mut()
            .filter(|entry| entry.job.state == DownloadState::Queued);
        for entry in waiting.take(2usize.saturating_sub(active)) {
            entry.job.state = DownloadState::Downloading;
            started.push(entry.job.id);
        }
    }
    for id in started {
        std::thread::spawn(move || run(id));
    }
    if let Some(listener) = LISTENER.get() {
        listener();
    }
}

fn run(id: u64) {
    let Some(entry) = edit(id, |entry| entry.clone()) else {
        return;
    };
    let dir = config::root()
        .join("downloads")
        .join(format!("{:016x}", fastrand::u64(..)));
    let result = download(&entry, &dir).and_then(|file| apply(&entry, &file));
    if let Err(e) = fs::remove_dir_all(&dir)
        && e.kind() != io::ErrorKind::NotFound
    {
        warn!("could not remove {}: {e}", dir.display());
    }

    edit(id, |entry| match result {
        Ok(path) => {
            entry.job.state = DownloadState::Completed;
            entry.job.path = Some(path);
        }
        Err(e) => {
            warn!("could not install {}: {e:#}", entry.job.source.file_name);
            entry.job.state = DownloadState::Failed;
            entry.job.speed = 0;
            entry.job.error = format!("{e:#}");
        }
    });
}

fn download(entry: &Entry, dir: &Path) -> Result<PathBuf> {
    let source = &entry.job.source;
    let path = dir.join(safe_name(&source.file_name)?);
    let mut measured = (Instant::now(), 0);
    downloads::fetch_controlled(&entry.job.url, &path, &entry.control, |received, total| {
        let elapsed = measured.0.elapsed().as_secs_f64();
        edit(entry.job.id, |entry| {
            entry.job.received = received;
            entry.job.total = total.unwrap_or(entry.job.total);
            if elapsed >= 0.5 && entry.job.state == DownloadState::Downloading {
                entry.job.speed = (received.saturating_sub(measured.1) as f64 / elapsed) as u64;
            }
        });
        if elapsed >= 0.5 {
            measured = (Instant::now(), received);
        }
    })
    .context("the download failed")?;

    let actual = package::md5(&path)?;
    ensure!(
        source.md5.is_empty() || source.md5.eq_ignore_ascii_case(&actual),
        "the downloaded file is damaged (expected {}, got {actual})",
        source.md5
    );
    Ok(path)
}

fn apply(entry: &Entry, file: &Path) -> Result<PathBuf> {
    let _installing = INSTALLING.lock().unwrap();
    edit(entry.job.id, |entry| {
        entry.job.state = DownloadState::Installing;
        entry.job.speed = 0;
    })
    .context("the download was cancelled")?;
    let replace = match &entry.job.target {
        Target::Mod { replace } => replace.as_ref(),
        Target::Addon(addon, latest) => {
            let record = Record {
                version: latest.version.clone(),
                hash: latest.hash.clone(),
                variant: latest.variant.clone(),
            };
            return addons::install(entry.engine, addon, file, record);
        }
    };
    let game = entry.engine.id();
    let manager = entry.engine.mod_manager().context("no mod manager")?;
    let mut files = vec![file.to_path_buf()];
    let mut enabled = true;
    if let Some(old) = replace {
        let named = file
            .with_file_name("replace")
            .join(old.path.file_name().context("invalid mod folder")?);
        fs::create_dir_all(&named)?;
        files.insert(0, named);
        ensure!(
            PakMods::existing(manager, &files).as_ref() == Some(&old.path),
            "the installed mod was moved or deleted"
        );
        enabled = PakMods::load(game, manager)?
            .get(&old.id)
            .is_none_or(|found| found.enabled);
    }
    let path = PakMods::install(manager, &[files], replace.is_some())
        .pop()
        .context("nothing was installed")??;

    write_source(game, &path, &entry.job.source)
        .context("could not save where the mod came from")?;
    if let Some(old) = replace.filter(|_| !enabled)
        && let Some(found) = PakMods::load(game, manager)?.get_mut(&old.id)
    {
        found.set_enabled(manager, false)?;
    }
    Ok(path)
}

fn status(source: &Source, files: &[RemoteFile]) -> Status {
    let mine = files.iter().find(|file| file.id == source.file_id);
    let added = mine.map_or(source.added, |file| file.added);
    let newer: Vec<&RemoteFile> = files
        .iter()
        .filter(|file| {
            !file.archived
                && file.id != source.file_id
                && file.added >= added
                && file.installable
                && !file.md5.eq_ignore_ascii_case(&source.md5)
        })
        .collect();

    let latest = |matches: &dyn Fn(&RemoteFile) -> bool| {
        newer
            .iter()
            .filter(|file| matches(file))
            .max_by_key(|file| file.added)
    };
    if let Some(file) = latest(&|file| file.name.eq_ignore_ascii_case(&source.file_name)) {
        return Status::Update((*file).clone());
    }
    if mine.is_some_and(|file| !file.archived) {
        return Status::Current;
    }
    let stem = unversioned(&source.file_name);
    if let Some(file) = latest(&|file| !stem.is_empty() && unversioned(&file.name) == stem) {
        return Status::Update((*file).clone());
    }
    match newer.as_slice() {
        [] if mine.is_some() => Status::Current,
        [] => Status::Removed,
        [file] => Status::Update((*file).clone()),
        _ => Status::Choose,
    }
}

fn unversioned(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    stem.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .map(|word| word.trim_end_matches(|c: char| c.is_ascii_digit()))
        .filter(|word| !matches!(*word, "" | "v" | "ver" | "version"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn safe_name(name: &str) -> Result<String> {
    let clean = name.replace(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c), "_");
    let clean = clean.trim_matches(['.', ' ']);
    ensure!(!clean.is_empty(), "invalid file name {name:?}");
    Ok(clean.to_string())
}

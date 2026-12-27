use anyhow::{Context, Result, bail, ensure};
use engine::Engine;
use engine::mods::{self, PakMods};
use log::*;
use md5::{Digest, Md5};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared::config::{self, File};
use shared::downloads::{self, Control};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

const API: &str = "https://gamebanana.com/apiv11";
const TOOL_ID: u32 = 22803;
const GAMES: &[Game] = &[
    Game {
        engine: "nte",
        id: 23012,
        characters: 37906,
    },
    Game {
        engine: "sp",
        id: 24145,
        characters: 52707,
    },
];
const PER_PAGE: u32 = 30;
const MAX_BATCH: usize = 50;
const MIN_SEARCH: usize = 3;
const REQUEST_GAP: Duration = Duration::from_millis(100);
const IMAGE_WORKERS: usize = 6;
const MAX_ACTIVE: usize = 2;

const LIST_TTL: Duration = Duration::from_mins(10);
const CATEGORY_TTL: Duration = Duration::from_hours(24);
const CACHE_TTL: Duration = Duration::from_hours(24 * 14);

const V2_SOURCE_FILE: &str = ".aurora-source.json";
const INSTALLABLE: &[&str] = &["zip", "rar", "7z", "pak"];

pub struct Game {
    engine: &'static str,
    id: u32,
    characters: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Sort {
    NewAndUpdated,
    Newest,
    Oldest,
    RecentlyUpdated,
    MostLiked,
    MostDownloaded,
    MostViewed,
    MostCommented,
    Alphabetical,
}

impl Sort {
    fn alias(self) -> &'static str {
        match self {
            Self::NewAndUpdated => "Generic_NewAndUpdated",
            Self::Newest => "Generic_Newest",
            Self::Oldest => "Generic_Oldest",
            Self::RecentlyUpdated => "Generic_LatestUpdated",
            Self::MostLiked => "Generic_MostLiked",
            Self::MostDownloaded => "Generic_MostDownloaded",
            Self::MostViewed => "Generic_MostViewed",
            Self::MostCommented => "Generic_MostCommented",
            Self::Alphabetical => "Generic_Alphabetically",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
pub struct Query {
    pub text: String,
    pub category: Option<u32>,
    pub author: Option<u32>,
    pub featured: bool,
    pub sort: Option<Sort>,
    pub page: u32,
}

#[derive(Clone, Default, Debug)]
pub struct Page {
    pub mods: Vec<Listing>,
    pub total: u32,
    pub last: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Author {
    pub id: u32,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Default, Debug)]
pub struct Picture {
    pub full: String,
    pub medium: String,
    pub small: String,
}

#[derive(Clone, Default, Debug)]
pub struct Listing {
    pub id: u32,
    pub name: String,
    pub author: Author,
    pub version: String,
    pub category: String,
    pub subcategory: String,
    pub pictures: Vec<Picture>,
    pub likes: u32,
    pub views: u32,
    pub downloads: Option<u32>,
    pub added: i64,
    pub updated: i64,
    pub nsfw: bool,
    pub featured: bool,
    pub obsolete: bool,
    pub url: String,
}

#[derive(Clone, Default, Debug)]
pub struct RemoteFile {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub version: String,
    pub size: u64,
    pub downloads: u32,
    pub added: i64,
    pub md5: String,
    pub archived: bool,
    pub installable: bool,
    pub warning: Option<String>,
}

#[derive(Clone, Default, Debug)]
pub struct Details {
    pub listing: Listing,
    pub game: u32,
    pub summary: String,
    pub description: String,
    pub tags: Vec<String>,
    pub ratings: Vec<String>,
    pub credits: Vec<(String, Vec<String>)>,
    pub files: Vec<RemoteFile>,
    pub removed: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Change {
    pub title: String,
    pub version: String,
    pub added: i64,
    pub text: String,
    pub entries: Vec<String>,
}

#[derive(Clone, Default, Debug)]
pub struct Category {
    pub id: u32,
    pub name: String,
    pub icon: String,
    pub count: u32,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Source {
    #[serde(rename = "mod")]
    pub mod_id: u32,
    #[serde(rename = "file")]
    pub file_id: u32,
    pub file_name: String,
    pub added: i64,
    pub md5: String,
    pub version: String,
    pub name: String,
    pub author: String,
    pub category: String,
    pub thumbnail: String,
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
    Choose(Vec<RemoteFile>),
    Removed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobState {
    Queued,
    Downloading,
    Paused,
    Installing,
    Completed,
    Failed,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub id: u64,
    pub game: &'static str,
    pub source: Source,
    pub state: JobState,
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
    replace: Option<Installed>,
}

static QUEUE: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static LISTENER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn game(engine: &dyn Engine) -> Option<&'static Game> {
    GAMES.iter().find(|game| game.engine == engine.id())
}

pub fn browse(game: &Game, query: &Query, fresh: bool) -> Result<Page> {
    let page = json(&browse_url(game.id, query), LIST_TTL, fresh)
        .context("could not load mods from GameBanana")?;
    let meta = &page["_aMetadata"];
    Ok(Page {
        total: number(meta, "_nRecordCount"),
        last: meta["_bIsComplete"] == true || page["_aRecords"][0].is_null(),
        mods: page["_aRecords"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|record| record["_sModelName"] == "Mod")
            .map(listing)
            .filter(|listing| listing.id != 0)
            .collect(),
    })
}

pub fn download_counts(mods: &[u32]) -> Result<HashMap<u32, u32>> {
    let mut counts = HashMap::new();
    for ids in mods.chunks(MAX_BATCH) {
        for record in batch(ids, "_idRow,_nDownloadCount", false)? {
            counts.insert(
                number(&record, "_idRow"),
                number(&record, "_nDownloadCount"),
            );
        }
    }
    Ok(counts)
}

pub fn categories(game: &Game, characters: bool, fresh: bool) -> Result<Vec<Category>> {
    let parent = if characters {
        format!("_idCategoryRow={}", game.characters)
    } else {
        format!("_idGameRow={}", game.id)
    };
    let url = format!("{API}/Mod/Categories?{parent}&_sSort=a_to_z&_bShowEmpty=true");
    let page =
        json(&url, CATEGORY_TTL, fresh).context("could not load the categories from GameBanana")?;
    Ok(page
        .as_array()
        .into_iter()
        .flatten()
        .map(|category| Category {
            id: number(category, "_idRow"),
            name: text(category, "_sName"),
            icon: text(category, "_sIconUrl"),
            count: number(category, "_nItemCount"),
        })
        .collect())
}

pub fn details(mod_id: u32, fresh: bool) -> Result<Details> {
    let page = json(&format!("{API}/Mod/{mod_id}/ProfilePage"), LIST_TTL, fresh)
        .with_context(|| format!("could not load GameBanana mod {mod_id}"))?;

    let mut listing = listing(&page);
    listing.downloads = Some(number(&page, "_nDownloadCount"));
    let (category, parent) = (&page["_aCategory"], &page["_aSuperCategory"]);
    if parent["_sName"].is_string() {
        listing.category = text(parent, "_sName");
        listing.subcategory = text(category, "_sName");
    } else {
        listing.category = text(category, "_sName");
    }

    Ok(Details {
        game: number(&page["_aGame"], "_idRow"),
        summary: plain(&text(&page, "_sDescription")),
        description: plain(&text(&page, "_sText")),
        tags: page["_aTags"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|tag| match tag.as_str() {
                Some(tag) => tag.to_string(),
                None => format!("{}: {}", text(tag, "_sTitle"), text(tag, "_sValue"))
                    .trim_matches([':', ' '])
                    .to_string(),
            })
            .filter(|tag| !tag.is_empty())
            .collect(),
        ratings: page["_aContentRatings"]
            .as_object()
            .into_iter()
            .flat_map(|ratings| ratings.values())
            .filter_map(|rating| Some(rating.as_str()?.to_string()))
            .collect(),
        credits: page["_aCredits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|group| {
                let people = group["_aAuthors"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|person| text(person, "_sName"))
                    .collect();
                (text(group, "_sGroupName"), people)
            })
            .collect(),
        files: [&page["_aFiles"], &page["_aArchivedFiles"]]
            .into_iter()
            .filter_map(Value::as_array)
            .flatten()
            .map(remote_file)
            .collect(),
        removed: is_removed(&page),
        listing,
    })
}

pub fn changelog(mod_id: u32, fresh: bool) -> Result<Vec<Change>> {
    let url = format!("{API}/Mod/{mod_id}/Updates?_nPage=1&_nPerpage=20");
    let page = json(&url, LIST_TTL, fresh)
        .with_context(|| format!("could not load the changelog of GameBanana mod {mod_id}"))?;
    Ok(page["_aRecords"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|update| Change {
            title: text(update, "_sName"),
            version: text(update, "_sVersion"),
            added: number(update, "_tsDateAdded"),
            text: plain(&text(update, "_sText")),
            entries: update["_aChangeLog"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| plain(&text(entry, "text")))
                .filter(|entry| !entry.is_empty())
                .collect(),
        })
        .collect())
}

pub fn picture(url: &str) -> Result<PathBuf> {
    let extension = Path::new(url)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .filter(|ext| ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "img".into());
    let path = cache_file(url, &extension);
    if !path.exists() {
        store(&path, &downloads::read(url)?)?;
    }
    Ok(path)
}

pub fn pictures(urls: &[String], ready: impl Fn(usize, Result<PathBuf>) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..IMAGE_WORKERS.min(urls.len()) {
            scope.spawn(|| {
                while let index = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(url) = urls.get(index)
                {
                    ready(index, picture(url));
                }
            });
        }
    });
}

pub fn installed(engine: &dyn Engine) -> Result<Vec<Installed>> {
    let manager = engine.mod_manager().context("no mod manager")?;
    let list = PakMods::load(engine.id(), manager)?;
    Ok(mods::list(&list.entries)
        .into_iter()
        .filter_map(|found| {
            let path = found.path.clone()?;
            let source = source(engine.id(), &found.id, &path)?;
            Some(Installed {
                id: found.id.clone(),
                path,
                source,
            })
        })
        .collect())
}

pub fn check_updates(engine: &dyn Engine) -> Result<Vec<(Installed, Status)>> {
    let fields = "_idRow,_aFiles,_bIsTrashed,_bIsWithheld,_bIsPrivate";
    let installed = installed(engine)?;
    let mut ids: Vec<u32> = installed.iter().map(|found| found.source.mod_id).collect();
    ids.sort_unstable();
    ids.dedup();

    let mut remote = HashMap::new();
    for ids in ids.chunks(MAX_BATCH) {
        for record in batch(ids, fields, true).context("could not check for mod updates")? {
            if !is_removed(&record) {
                let files: Vec<_> = record["_aFiles"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(remote_file)
                    .collect();
                remote.insert(number::<u32>(&record, "_idRow"), files);
            }
        }
    }
    Ok(installed
        .into_iter()
        .map(|found| {
            let status = remote
                .get(&found.source.mod_id)
                .map_or(Status::Removed, |files| status(&found.source, files));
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
    static NEXT: AtomicU64 = AtomicU64::new(1);

    let game = game(engine).context("no GameBanana support")?;
    ensure!(downloads::online(), "online connections are turned off");
    ensure!(
        details.game == game.id,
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
    let job = Job {
        id: NEXT.fetch_add(1, Ordering::Relaxed),
        game: engine.id(),
        source: Source {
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
            author: listing.author.name.clone(),
            category: listing.category.clone(),
            thumbnail: listing
                .pictures
                .first()
                .map(|picture| picture.medium.clone())
                .unwrap_or_default(),
        },
        state: JobState::Queued,
        received: 0,
        total: file.size,
        speed: 0,
        error: String::new(),
        path: None,
    };
    let id = job.id;
    {
        let mut queue = QUEUE.lock().unwrap();
        ensure!(
            !queue.iter().any(|entry| {
                entry.job.game == job.game
                    && entry.job.source.file_id == file_id
                    && !matches!(entry.job.state, JobState::Completed | JobState::Failed)
            }),
            "this file is already being installed"
        );
        queue.push(Entry {
            job,
            engine,
            control: Arc::default(),
            replace,
        });
    }
    advance();
    Ok(id)
}

pub fn pause(id: u64) {
    edit(id, |entry| {
        if entry.job.state == JobState::Downloading {
            entry.control.pause(true);
            entry.job.state = JobState::Paused;
            entry.job.speed = 0;
        }
    });
    advance();
}

pub fn resume(id: u64) {
    edit(id, |entry| {
        if entry.job.state == JobState::Paused {
            entry.control.pause(false);
            entry.job.state = JobState::Downloading;
        }
    });
    advance();
}

pub fn retry(id: u64) {
    edit(id, |entry| {
        if entry.job.state == JobState::Failed {
            entry.control = Arc::default();
            entry.job.state = JobState::Queued;
            entry.job.received = 0;
            entry.job.error.clear();
        }
    });
    advance();
}

pub fn cancel(id: u64) {
    QUEUE.lock().unwrap().retain(|entry| {
        if entry.job.id != id || entry.job.state == JobState::Installing {
            return true;
        }
        entry.control.cancel();
        false
    });
    advance();
}

pub fn clear_finished() {
    QUEUE
        .lock()
        .unwrap()
        .retain(|entry| !matches!(entry.job.state, JobState::Completed | JobState::Failed));
    advance();
}

fn edit<R>(id: u64, change: impl FnOnce(&mut Entry) -> R) -> Option<R> {
    QUEUE
        .lock()
        .unwrap()
        .iter_mut()
        .find(|entry| entry.job.id == id)
        .map(change)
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
                    JobState::Downloading | JobState::Installing
                )
            })
            .count();
        let waiting = queue
            .iter_mut()
            .filter(|entry| entry.job.state == JobState::Queued);
        for entry in waiting.take(MAX_ACTIVE.saturating_sub(active)) {
            entry.job.state = JobState::Downloading;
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
            entry.job.state = JobState::Completed;
            entry.job.path = Some(path);
        }
        Err(e) => {
            warn!("could not install {}: {e:#}", entry.job.source.file_name);
            entry.job.state = JobState::Failed;
            entry.job.speed = 0;
            entry.job.error = format!("{e:#}");
        }
    });
    advance();
}

fn download(entry: &Entry, dir: &Path) -> Result<PathBuf> {
    let source = &entry.job.source;
    let path = dir.join(safe_name(&source.file_name)?);
    let url = format!(
        "https://gamebanana.com/dl/{}?toolid={TOOL_ID}",
        source.file_id
    );
    let mut measured = (Instant::now(), 0);
    downloads::fetch_controlled(&url, &path, &entry.control, |received, total| {
        let elapsed = measured.0.elapsed().as_secs_f64();
        edit(entry.job.id, |entry| {
            entry.job.received = received;
            entry.job.total = total.unwrap_or(entry.job.total);
            if elapsed >= 0.5 && entry.job.state == JobState::Downloading {
                entry.job.speed = (received.saturating_sub(measured.1) as f64 / elapsed) as u64;
            }
        });
        if elapsed >= 0.5 {
            measured = (Instant::now(), received);
        }
        if let Some(listener) = LISTENER.get() {
            listener();
        }
    })
    .context("the download failed")?;

    let mut hasher = Md5::new();
    io::copy(&mut fs::File::open(&path)?, &mut hasher)?;
    let actual = format!("{:x}", hasher.finalize());
    ensure!(
        source.md5.is_empty() || source.md5.eq_ignore_ascii_case(&actual),
        "the downloaded file is damaged (expected {}, got {actual})",
        source.md5
    );
    Ok(path)
}

fn apply(entry: &Entry, file: &Path) -> Result<PathBuf> {
    static INSTALLING: Mutex<()> = Mutex::new(());

    let _installing = INSTALLING.lock().unwrap();
    edit(entry.job.id, |entry| {
        entry.job.state = JobState::Installing;
        entry.job.speed = 0;
    })
    .context("the download was cancelled")?;
    if let Some(listener) = LISTENER.get() {
        listener();
    }

    let game = entry.job.game;
    let manager = entry.engine.mod_manager().context("no mod manager")?;
    let mut files = vec![file.to_path_buf()];
    let mut enabled = true;
    if let Some(old) = &entry.replace {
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
    let path = PakMods::install(manager, &[files], entry.replace.is_some())
        .pop()
        .context("nothing was installed")??;

    let mut list = PakMods::load(game, manager)?;
    let id = mods::list(&list.entries)
        .into_iter()
        .find(|found| found.path.as_ref() == Some(&path))
        .map(|found| found.id.clone())
        .context("the installed mod could not be found")?;
    config::set(
        &File::mods(game),
        &format!("sources.{id}"),
        &entry.job.source,
    );
    let mut details = mods::Details::load(game, &id);
    if details.name.is_empty() {
        details.name = entry.job.source.name.clone();
        details.save(game, &id);
    }
    if !enabled && let Some(found) = list.get_mut(&id) {
        found.set_enabled(&manager.naming(), false)?;
    }
    Ok(path)
}

fn source(game: &str, id: &str, path: &Path) -> Option<Source> {
    let file = File::mods(game);
    let key = format!("sources.{id}");
    if let Some(source) = config::get(&file, &key) {
        return Some(source);
    }
    let v2: Value = serde_json::from_slice(&fs::read(path.join(V2_SOURCE_FILE)).ok()?)
        .inspect_err(|e| warn!("could not read the V2 source of {}: {e}", path.display()))
        .ok()?;
    let source = Source {
        mod_id: number(&v2, "mod_id"),
        file_id: number(&v2, "file_id"),
        file_name: text(&v2, "file_name"),
        md5: text(&v2, "md5"),
        name: text(&v2, "name"),
        author: text(&v2, "author"),
        ..Default::default()
    };
    if source.mod_id == 0 {
        return None;
    }
    config::set(&file, &key, &source);
    Some(source)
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
        _ => Status::Choose(newer.into_iter().cloned().collect()),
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

fn browse_url(game: u32, query: &Query) -> String {
    let words = query.text.trim();
    let page = query.page.max(1);
    let unfiltered = query.category.is_none()
        && query.author.is_none()
        && query.sort.is_none()
        && !query.featured;
    if unfiltered && words.chars().count() >= MIN_SEARCH {
        return format!(
            "{API}/Util/Search/Results?_sModelName=Mod&_idGameRow={game}&_nPage={page}&_sSearchString={}",
            utf8_percent_encode(words, NON_ALPHANUMERIC)
        );
    }

    let sort = query.sort.unwrap_or(Sort::NewAndUpdated).alias();
    let mut url = format!(
        "{API}/Mod/Index?_nPage={page}&_nPerpage={PER_PAGE}&_sSort={sort}&_aFilters%5BGeneric_Game%5D={game}"
    );
    if let Some(category) = query.category {
        url += &format!("&_aFilters%5BGeneric_Category%5D={category}");
    }
    if let Some(author) = query.author {
        url += &format!("&_aFilters%5BGeneric_Submitter%5D={author}");
    }
    if query.featured {
        url += "&_aFilters%5BGeneric_WasFeatured%5D=true";
    }
    if let Some(name) = words
        .split(',')
        .map(str::trim)
        .max_by_key(|part| part.len())
        .filter(|part| !part.is_empty())
    {
        let name = utf8_percent_encode(name, NON_ALPHANUMERIC);
        url += &format!("&_aFilters%5BGeneric_Name%5D=contains,{name}");
    }
    url
}

fn batch(ids: &[u32], fields: &str, fresh: bool) -> Result<Vec<Value>> {
    let rows: Vec<String> = ids.iter().map(u32::to_string).collect();
    let url = format!(
        "{API}/Mod/Multi?_csvRowIds={}&_csvProperties={fields}",
        rows.join(",")
    );
    match json(&url, LIST_TTL, fresh) {
        Ok(Value::Array(records)) => Ok(records),
        Ok(_) => bail!("GameBanana sent an unexpected answer"),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(downloads::is_rejection) =>
        {
            if ids.len() < 2 {
                return Ok(Vec::new());
            }
            let (left, right) = ids.split_at(ids.len() / 2);
            let mut records = batch(left, fields, fresh)?;
            records.extend(batch(right, fields, fresh)?);
            Ok(records)
        }
        Err(e) => Err(e),
    }
}

fn json(url: &str, ttl: Duration, fresh: bool) -> Result<Value> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);

    let path = cache_file(url, "json");
    let cached = || serde_json::from_slice(&fs::read(&path).ok()?).ok();
    let modified = fs::metadata(&path).and_then(|meta| meta.modified());
    if !fresh
        && modified.is_ok_and(|time| time.elapsed().is_ok_and(|age| age < ttl))
        && let Some(value) = cached()
    {
        return Ok(value);
    }

    {
        let mut last = LAST.lock().unwrap();
        if let Some(last) = *last {
            std::thread::sleep(REQUEST_GAP.saturating_sub(last.elapsed()));
        }
        *last = Some(Instant::now());
    }
    match downloads::read(url) {
        Ok(body) => {
            let value =
                serde_json::from_slice(&body).context("GameBanana sent an invalid answer")?;
            if let Err(e) = store(&path, &body) {
                warn!("could not cache {url}: {e}");
            }
            Ok(value)
        }
        Err(e) => match cached() {
            Some(value) if !downloads::is_rejection(&e) => {
                warn!("GameBanana can't be reached ({e}), using an older copy");
                Ok(value)
            }
            _ => Err(e.into()),
        },
    }
}

fn cache_file(url: &str, extension: &str) -> PathBuf {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
        let dir = config::root().join("Cache").join("gamebanana");
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let modified = entry.metadata().and_then(|meta| meta.modified());
            if modified.is_ok_and(|time| time.elapsed().is_ok_and(|age| age > CACHE_TTL)) {
                let _ = fs::remove_file(entry.path());
            }
        }
        dir
    });
    DIR.join(format!("{:x}.{extension}", Md5::digest(url)))
}

fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(path))?;
    let staged = path.with_extension(format!("{:016x}.tmp", fastrand::u64(..)));
    fs::write(&staged, bytes)?;
    fs::rename(&staged, path)
}

fn listing(record: &Value) -> Listing {
    let submitter = &record["_aSubmitter"];
    let added = number(record, "_tsDateAdded");
    Listing {
        id: number(record, "_idRow"),
        name: text(record, "_sName"),
        author: Author {
            id: number(submitter, "_idRow"),
            name: text(submitter, "_sName"),
            avatar: text(submitter, "_sAvatarUrl"),
        },
        version: text(record, "_sVersion"),
        category: text(&record["_aRootCategory"], "_sName"),
        subcategory: text(&record["_aSubCategory"], "_sName"),
        pictures: record["_aPreviewMedia"]["_aImages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|image| {
                let base = image["_sBaseUrl"].as_str()?;
                let full = format!("{base}/{}", image["_sFile"].as_str()?);
                let sized = |key: &str| {
                    image[key]
                        .as_str()
                        .map_or_else(|| full.clone(), |file| format!("{base}/{file}"))
                };
                Some(Picture {
                    medium: sized("_sFile530"),
                    small: sized("_sFile220"),
                    full,
                })
            })
            .collect(),
        likes: number(record, "_nLikeCount"),
        views: number(record, "_nViewCount"),
        downloads: None,
        added,
        updated: added.max(number(record, "_tsDateUpdated")),
        nsfw: matches!(
            record["_sInitialVisibility"].as_str(),
            Some("hide" | "warn")
        ),
        featured: record["_bWasFeatured"] == true,
        obsolete: record["_bIsObsolete"] == true,
        url: text(record, "_sProfileUrl"),
    }
}

fn remote_file(record: &Value) -> RemoteFile {
    let failed = |state: &str, result: &str, passed: &str| {
        record[state].as_str() == Some("done")
            && record[result]
                .as_str()
                .is_some_and(|result| !result.is_empty() && result != passed)
    };
    let warning = if failed("_sAvState", "_sAvResult", "clean") {
        Some(text(record, "_sAvResult"))
    } else if failed("_sAnalysisState", "_sAnalysisResult", "ok") {
        Some(text(record, "_sAnalysisResultVerbose"))
    } else {
        None
    };
    let name = text(record, "_sFile");
    let extension = name.rsplit('.').next().unwrap_or_default().to_lowercase();
    RemoteFile {
        installable: INSTALLABLE.contains(&extension.as_str()),
        id: number(record, "_idRow"),
        name,
        description: plain(&text(record, "_sDescription")),
        version: text(record, "_sVersion"),
        size: number(record, "_nFilesize"),
        downloads: number(record, "_nDownloadCount"),
        added: number(record, "_tsDateAdded"),
        md5: text(record, "_sMd5Checksum"),
        archived: record["_bIsArchived"] == true,
        warning,
    }
}

fn is_removed(record: &Value) -> bool {
    ["_bIsTrashed", "_bIsWithheld", "_bIsPrivate"]
        .iter()
        .any(|key| record[key] == true)
}

fn text(record: &Value, key: &str) -> String {
    record[key].as_str().unwrap_or_default().trim().to_string()
}

fn number<T: TryFrom<u64> + Default>(record: &Value, key: &str) -> T {
    record[key]
        .as_u64()
        .and_then(|number| number.try_into().ok())
        .unwrap_or_default()
}

fn plain(html: &str) -> String {
    let mut parts = html.split('<');
    let mut out = parts.next().unwrap_or_default().to_string();
    for part in parts {
        let Some((tag, text)) = part.split_once('>') else {
            continue;
        };
        let tag = tag.to_lowercase();
        out += match tag.split([' ', '/']).find(|part| !part.is_empty()) {
            Some("li") if !tag.starts_with('/') => "\n• ",
            Some(
                "br" | "hr" | "tr" | "p" | "div" | "ul" | "ol" | "h1" | "h2" | "h3" | "h4" | "h5"
                | "h6",
            ) => "\n",
            _ => "",
        };
        out += text;
    }
    for (entity, character) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#039;", "'"),
        ("&amp;", "&"),
    ] {
        out = out.replace(entity, character);
    }

    let mut lines: Vec<&str> = Vec::new();
    for line in out.lines().map(str::trim) {
        if !line.is_empty() || lines.last().is_some_and(|last| !last.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: u32, name: &str, added: i64, archived: bool) -> RemoteFile {
        RemoteFile {
            id,
            name: name.into(),
            added,
            archived,
            installable: true,
            md5: id.to_string(),
            ..Default::default()
        }
    }

    fn check(files: &[RemoteFile]) -> String {
        let source = Source {
            file_id: 1,
            file_name: "skin_v1.zip".into(),
            added: 10,
            md5: "1".into(),
            ..Default::default()
        };
        match status(&source, files) {
            Status::Current => "current".into(),
            Status::Update(file) => file.id.to_string(),
            Status::Choose(files) => format!("choose {}", files.len()),
            Status::Removed => "removed".into(),
        }
    }

    #[test]
    fn finds_updates() {
        let old = file(1, "skin_v1.zip", 10, true);
        let live = file(1, "skin_v1.zip", 10, false);
        let renamed = file(2, "skin_v2.zip", 20, false);
        let other = file(3, "bonus.zip", 30, false);

        assert_eq!(check(std::slice::from_ref(&live)), "current");
        assert_eq!(check(&[live.clone(), renamed.clone()]), "current");
        assert_eq!(check(&[live, file(4, "skin_v1.zip", 20, false)]), "4");
        assert_eq!(check(&[old.clone(), renamed, other.clone()]), "2");
        assert_eq!(check(&[old.clone(), other.clone()]), "3");
        assert_eq!(
            check(&[old.clone(), other, file(5, "extra.zip", 30, false)]),
            "choose 2"
        );
        assert_eq!(check(&[old]), "current");
        assert_eq!(check(&[]), "removed");
    }

    #[test]
    fn reads_html() {
        assert_eq!(
            plain("<p>A &amp; B</p><ul><li>one</li><li>two&nbsp;</li></ul>x &lt; 3 & <b>y</b>"),
            "A & B\n\n• one\n• two\nx < 3 & y"
        );
    }

    #[test]
    fn builds_urls() {
        let search = Query {
            text: "a&b c".into(),
            ..Default::default()
        };
        assert!(browse_url(1, &search).ends_with("_nPage=1&_sSearchString=a%26b%20c"));
        let filtered = Query {
            category: Some(7),
            page: 3,
            ..search
        };
        assert_eq!(
            browse_url(1, &filtered),
            "https://gamebanana.com/apiv11/Mod/Index?_nPage=3&_nPerpage=30&_sSort=Generic_NewAndUpdated&_aFilters%5BGeneric_Game%5D=1&_aFilters%5BGeneric_Category%5D=7&_aFilters%5BGeneric_Name%5D=contains,a%26b%20c"
        );
    }

    #[test]
    fn cleans_file_names() {
        assert_eq!(safe_name("../../a:b.zip").unwrap(), "_.._a_b.zip");
        assert!(safe_name("..").is_err());
    }
}

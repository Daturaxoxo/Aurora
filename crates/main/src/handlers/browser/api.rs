use super::text::{Block, plain, rich};
use crate::library::images;
use anyhow::{Context, Result, bail};
use engine::Engine;
use image::DynamicImage;
use log::*;
use md5::{Digest, Md5};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;
use shared::config;
use shared::downloads;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const API: &str = "https://gamebanana.com/apiv11";
const LIST_TTL: Duration = Duration::from_mins(10);

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Debug)]
pub enum Sort {
    #[default]
    Default,
    Newest,
    RecentlyUpdated,
    MostLiked,
    MostDownloaded,
    MostViewed,
    Alphabetical,
}

impl Sort {
    fn alias(self) -> &'static str {
        match self {
            Self::Default => "Generic_NewAndUpdated",
            Self::Newest => "Generic_Newest",
            Self::RecentlyUpdated => "Generic_LatestUpdated",
            Self::MostLiked => "Generic_MostLiked",
            Self::MostDownloaded => "Generic_MostDownloaded",
            Self::MostViewed => "Generic_MostViewed",
            Self::Alphabetical => "Generic_Alphabetically",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Hash, Debug)]
pub struct Query {
    pub text: String,
    pub category: Option<u32>,
    pub author: Option<u32>,
    pub sort: Sort,
    pub page: u32,
}

#[derive(Clone, Default, Debug)]
pub struct Page {
    pub mods: Vec<Listing>,
    pub last: bool,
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
    pub author: String,
    pub author_id: u32,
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
    pub description: Vec<Block>,
    pub comments: u32,
    pub tags: Vec<String>,
    pub credits: Vec<(String, Vec<String>)>,
    pub requirements: Vec<(String, String)>,
    pub files: Vec<RemoteFile>,
    pub removed: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Change {
    pub title: String,
    pub version: String,
    pub added: i64,
    pub text: Vec<Block>,
    pub entries: Vec<(String, String)>,
}

#[derive(Clone, Default, Debug)]
pub struct Comment {
    pub id: u32,
    pub author: String,
    pub avatar: String,
    pub url: String,
    pub added: i64,
    pub text: Vec<Block>,
    pub replies: u32,
}

#[derive(Clone, Default, Debug)]
pub struct Category {
    pub id: u32,
    pub name: String,
    pub icon: String,
    pub count: u32,
}

pub fn game(engine: &dyn Engine) -> Option<u32> {
    Some(engine.gamebanana()?.game_id())
}

pub fn browse(game: u32, query: &Query) -> Result<Page> {
    if query.text.trim().chars().count() >= 3
        && let Some(page) = search(game, query)?
    {
        return Ok(page);
    }
    let page = json(&browse_url(game, query), LIST_TTL, false)
        .context("could not load mods from GameBanana")?;
    let meta = &page["_aMetadata"];
    Ok(Page {
        last: meta["_bIsComplete"] == true || page["_aRecords"][0].is_null(),
        mods: list(&page["_aRecords"])
            .filter(|record| record["_sModelName"] == "Mod")
            .map(listing)
            .filter(|listing| listing.id != 0)
            .collect(),
    })
}

fn search(game: u32, query: &Query) -> Result<Option<Page>> {
    let load = |page| {
        json(&search_url(game, query, page), LIST_TTL, false)
            .context("could not search for mods on GameBanana")
    };
    let first = load(query.page.max(1))?;
    let meta = &first["_aMetadata"];
    let total: u32 = number(meta, "_nRecordCount");
    if total == 0 {
        return Ok(None);
    }
    let whole = !matches!(
        query.sort,
        Sort::Default | Sort::Newest | Sort::RecentlyUpdated
    );
    let last = whole || meta["_bIsComplete"] == true || first["_aRecords"][0].is_null();
    let count = total
        .div_ceil(number::<u32>(meta, "_nPerpage").max(1))
        .min(10);
    let mut pages = vec![first];
    if whole {
        pages.extend(std::thread::scope(|scope| {
            let load = &load;
            let rest: Vec<_> = (2..=count)
                .map(|page| scope.spawn(move || load(page)))
                .collect();
            rest.into_iter()
                .map(|page| page.join().unwrap())
                .collect::<Result<Vec<_>>>()
        })?);
    }
    let mut mods: Vec<_> = pages
        .iter()
        .flat_map(|page| list(&page["_aRecords"]))
        .filter(|record| record["_sModelName"] == "Mod" && belongs(record, query))
        .map(listing)
        .collect();
    match query.sort {
        Sort::MostLiked => mods.sort_by_key(|found| Reverse(found.likes)),
        Sort::MostViewed => mods.sort_by_key(|found| Reverse(found.views)),
        Sort::Alphabetical => mods.sort_by_key(|found| found.name.to_lowercase()),
        Sort::MostDownloaded => {
            let ids: Vec<_> = mods.iter().map(|found| found.id).collect();
            let counts = download_counts(&ids)?;
            mods.sort_by_key(|found| Reverse(counts.get(&found.id).copied()));
        }
        _ => {}
    }
    Ok(Some(Page { mods, last }))
}

fn belongs(record: &Value, query: &Query) -> bool {
    let author = query
        .author
        .is_none_or(|id| number::<u32>(&record["_aSubmitter"], "_idRow") == id);
    let category = query.category.is_none_or(|id| {
        [
            "_aRootCategory",
            "_aSubCategory",
            "_aSuperCategory",
            "_aCategory",
        ]
        .iter()
        .any(|key| text(&record[*key], "_sProfileUrl").ends_with(&format!("/cats/{id}")))
    });
    author && category
}

pub fn download_counts(mods: &[u32]) -> Result<HashMap<u32, u32>> {
    Ok(batch(mods, "_idRow,_nDownloadCount", false)?
        .iter()
        .map(|record| (number(record, "_idRow"), number(record, "_nDownloadCount")))
        .collect())
}

pub fn categories(game: u32, parent: Option<u32>) -> Result<Vec<Category>> {
    let parent = match parent {
        Some(parent) => format!("_idCategoryRow={parent}"),
        None => format!("_idGameRow={game}"),
    };
    let url = format!("{API}/Mod/Categories?{parent}&_sSort=a_to_z&_bShowEmpty=true");
    let page = json(&url, Duration::from_hours(24), false)
        .context("could not load the categories from GameBanana")?;
    Ok(list(&page)
        .map(|category| Category {
            id: number(category, "_idRow"),
            name: text(category, "_sName"),
            icon: text(category, "_sIconUrl"),
            count: number(category, "_nItemCount"),
        })
        .collect())
}

pub fn details(mod_id: u32, fresh: bool) -> Result<Details> {
    let page = json(&format!("{API}/Mod/{mod_id}/ProfilePage"), LIST_TTL, fresh).with_context(|| format!("could not load GameBanana mod {mod_id}"))?;
    let mut listing = listing(&page);
    listing.downloads = Some(number(&page, "_nDownloadCount"));

    Ok(Details {
        game: number(&page["_aGame"], "_idRow"),
        summary: plain(&text(&page, "_sDescription")),
        description: rich(&text(&page, "_sText"), true),
        comments: number(&page, "_nPostCount"),
        tags: list(&page["_aTags"])
            .map(|tag| match tag.as_str() {
                Some(tag) => tag.to_string(),
                None => format!("{}: {}", text(tag, "_sTitle"), text(tag, "_sValue"))
                    .trim_matches([':', ' '])
                    .to_string(),
            })
            .filter(|tag| !tag.is_empty())
            .collect(),
        credits: list(&page["_aCredits"])
            .map(|group| {
                let people = list(&group["_aAuthors"])
                    .map(|person| text(person, "_sName"))
                    .collect();
                (text(group, "_sGroupName"), people)
            })
            .collect(),
        requirements: list(&page["_aRequirements"])
            .filter_map(|item| Some((item[0].as_str()?.into(), item[1].as_str()?.into())))
            .filter(|(_, url): &(String, String)| url.starts_with("https://"))
            .collect(),
        files: [&page["_aFiles"], &page["_aArchivedFiles"]]
            .into_iter()
            .flat_map(list)
            .map(remote_file)
            .collect(),
        removed: is_removed(&page),
        listing,
    })
}

pub fn changelog(mod_id: u32) -> Result<Vec<Change>> {
    let url = format!("{API}/Mod/{mod_id}/Updates?_nPage=1&_nPerpage=20");
    let page = json(&url, LIST_TTL, false)
        .with_context(|| format!("could not load the changelog of GameBanana mod {mod_id}"))?;
    Ok(list(&page["_aRecords"])
        .map(|update| Change {
            title: text(update, "_sName"),
            version: text(update, "_sVersion"),
            added: number(update, "_tsDateAdded"),
            text: rich(&text(update, "_sText"), false),
            entries: list(&update["_aChangeLog"])
                .map(|entry| (text(entry, "cat"), plain(&text(entry, "text"))))
                .filter(|(_, entry)| !entry.is_empty())
                .collect(),
        })
        .collect())
}

pub fn comments(id: u32, replies: bool, page: u32) -> Result<(Vec<Comment>, bool)> {
    let (kind, count) = if replies { ("Post", 50) } else { ("Mod", 15) };
    let url = format!("{API}/{kind}/{id}/Posts?_nPage={page}&_nPerpage={count}");
    let page = json(&url, LIST_TTL, false).context("could not load the comments")?;
    let comments = list(&page["_aRecords"])
        .filter(|post| post["_aPoster"].is_object())
        .map(|post| Comment {
            id: number(post, "_idRow"),
            author: text(&post["_aPoster"], "_sName"),
            avatar: text(&post["_aPoster"], "_sAvatarUrl"),
            url: text(&post["_aPoster"], "_sProfileUrl"),
            added: number(post, "_tsDateAdded"),
            text: rich(&text(post, "_sText"), false),
            replies: number(post, "_nReplyCount"),
        })
        .collect();
    Ok((comments, page["_aMetadata"]["_bIsComplete"] != false))
}

pub fn picture(url: &str) -> Option<DynamicImage> {
    load_picture(url, cache_file(url))
}

pub fn addon_picture(url: &str) -> Option<DynamicImage> {
    let path = config::root()
        .join("Cache")
        .join("addons")
        .join(format!("{:x}", Md5::digest(url)));
    let picture = load_picture(url, path.clone());
    if picture.is_none() {
        let _ = fs::remove_file(path);
    }
    picture
}

fn load_picture(url: &str, path: PathBuf) -> Option<DynamicImage> {
    let file = if path.exists() {
        Ok(path)
    } else {
        downloads::read(url)
            .and_then(|bytes| store(&path, &bytes))
            .map(|()| path)
    };
    images::load(file.map_err(Into::into))
}

pub fn pictures(urls: &[String], ready: impl Fn(usize, Option<DynamicImage>) + Sync) {
    load_pictures(urls, picture, ready);
}

pub fn addon_pictures(urls: &[String], ready: impl Fn(usize, Option<DynamicImage>) + Sync) {
    load_pictures(urls, addon_picture, ready);
}

fn load_pictures(
    urls: &[String],
    load: fn(&str) -> Option<DynamicImage>,
    ready: impl Fn(usize, Option<DynamicImage>) + Sync,
) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..6.min(urls.len()) {
            scope.spawn(|| {
                while let index = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(url) = urls.get(index)
                {
                    ready(index, load(url));
                }
            });
        }
    });
}

fn search_url(game: u32, query: &Query, page: u32) -> String {
    let order = match query.sort {
        Sort::Default => "best_match",
        Sort::Newest => "date",
        Sort::RecentlyUpdated => "udate",
        _ => "popularity",
    };
    format!(
        "{API}/Util/Search/Results?_sModelName=Mod&_idGameRow={game}&_nPage={page}&_sOrder={order}&_sSearchString={}",
        utf8_percent_encode(query.text.trim(), NON_ALPHANUMERIC)
    )
}

fn browse_url(game: u32, query: &Query) -> String {
    let words = query.text.trim();
    let page = query.page.max(1);
    let sort = query.sort.alias();
    let mut url = format!(
        "{API}/Mod/Index?_nPage={page}&_nPerpage=50&_sSort={sort}&_aFilters%5BGeneric_Game%5D={game}"
    );
    // why does gamebanana do this to me man
    if let Some(category) = query.category {
        url += &format!("&_aFilters%5BGeneric_Category%5D={category}");
    }
    if let Some(author) = query.author {
        url += &format!("&_aFilters%5BGeneric_Submitter%5D={author}");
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

pub(super) fn batch(ids: &[u32], fields: &str, fresh: bool) -> Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    if ids.len() <= 50 {
        let rows: Vec<String> = ids.iter().map(u32::to_string).collect();
        let url = format!(
            "{API}/Mod/Multi?_csvRowIds={}&_csvProperties={fields}",
            rows.join(",")
        );
        match json(&url, LIST_TTL, fresh) {
            Ok(Value::Array(records)) => return Ok(records),
            Ok(_) => bail!("GameBanana sent an unexpected answer"),
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(downloads::is_rejection) =>
            {
                if ids.len() == 1 {
                    return Ok(Vec::new());
                }
            }
            Err(e) => return Err(e),
        }
    }
    let (left, right) = ids.split_at(ids.len() / 2);
    let mut records = batch(left, fields, fresh)?;
    records.extend(batch(right, fields, fresh)?);
    Ok(records)
}

// who is json?
fn json(url: &str, ttl: Duration, fresh: bool) -> Result<Value> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);

    let path = cache_file(url);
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
            std::thread::sleep(Duration::from_millis(100).saturating_sub(last.elapsed()));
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
                warn!("GameBanana can't be reached ({e}) so we will use an older copy");
                Ok(value)
            }
            _ => Err(e.into()),
        },
    }
}

fn cache_file(url: &str) -> PathBuf {
    static DIR: LazyLock<PathBuf> = LazyLock::new(|| {
        let dir = config::root().join("Cache").join("gamebanana");
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let modified = entry.metadata().and_then(|meta| meta.modified());
            if modified.is_ok_and(|time| {
                time.elapsed()
                    .is_ok_and(|age| age > Duration::from_hours(24 * 14))
            }) {
                let _ = fs::remove_file(entry.path());
            }
        }
        dir
    });
    DIR.join(format!("{:x}", Md5::digest(url)))
}

fn store(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(path))?;
    let staged = path.with_extension(format!("{:016x}.tmp", fastrand::u64(..)));
    fs::write(&staged, bytes)?;
    fs::rename(&staged, path)
}

pub(super) fn listing(record: &Value) -> Listing {
    let submitter = &record["_aSubmitter"];
    // HEEEEELPPP THIS API IS GONNA MAKE ME BURST OUT FROM THE INSIDE OUTTTTTT -d
    let (category, subcategory) = if record["_aRootCategory"].is_object() {
        (&record["_aRootCategory"], &record["_aSubCategory"])
    } else if record["_aSuperCategory"]["_sName"].is_string() {
        (&record["_aSuperCategory"], &record["_aCategory"])
    } else {
        (&record["_aCategory"], &Value::Null)
    };
    let added = number(record, "_tsDateAdded");
    Listing {
        id: number(record, "_idRow"),
        name: text(record, "_sName"),
        author: text(submitter, "_sName"),
        author_id: number(submitter, "_idRow"),
        version: text(record, "_sVersion"),
        category: text(category, "_sName"),
        subcategory: text(subcategory, "_sName"),
        pictures: list(&record["_aPreviewMedia"]["_aImages"])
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
                    small: sized(if image["_sFile220"].is_string() {
                        "_sFile220"
                    } else {
                        "_sFile100"
                    }),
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
        obsolete: record["_bIsObsolete"] == true,
        url: text(record, "_sProfileUrl"),
    }
}

pub(super) fn remote_file(record: &Value) -> RemoteFile {
    let failed = |state: &str, result: &str, passed: &str| {
        record[state].as_str() == Some("done") && record[result]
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
    RemoteFile {
        installable: downloads::is_archive(Path::new(&name)) || name.to_lowercase().ends_with(".pak"),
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

pub(super) fn is_removed(record: &Value) -> bool {
    ["_bIsTrashed", "_bIsWithheld", "_bIsPrivate"].iter().any(|key| record[key] == true)
}

pub(super) fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(record: &Value, key: &str) -> String {
    record[key].as_str().unwrap_or_default().trim().to_string()
}

pub(super) fn number<T: TryFrom<u64> + Default>(record: &Value, key: &str) -> T {
    record[key]
        .as_u64()
        .and_then(|number| number.try_into().ok())
        .unwrap_or_default()
}
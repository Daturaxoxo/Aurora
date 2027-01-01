use super::mods::{COVER, OPTION, character_named};
use crate::handlers::browser::api::{self, Change, Comment, Details, Page, Query, Sort};
use crate::handlers::browser::installer::{self, Job, Source};
use crate::handlers::browser::text::{blocks, changes, load_pictures};
use crate::handlers::toasts;
use crate::library::helpers::{date, model, size_text, update};
use crate::library::images;
use crate::{
    Browser, BrowserComment, BrowserDetail, BrowserFact, BrowserFile, BrowserMod, Confirm, Console,
    DownloadState, LaunchOptions, MainWindow, Menu, MenuOption, Navigation, Strings, ToastKind,
    ToastStyle,
};
use anyhow::{Context, Error};
use image::DynamicImage;
use jiff::Timestamp;
use log::*;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

const SORTS: &[Sort] = &[
    Sort::Default,
    Sort::Newest,
    Sort::RecentlyUpdated,
    Sort::MostLiked,
    Sort::MostDownloaded,
    Sort::MostViewed,
    Sort::Alphabetical,
];
const POPULAR: &[&str] = &[
    "outfit",
    "skin",
    "swimsuit",
    "bikini",
    "bunny",
    "dress",
    "uniform",
    "jacket",
    "stockings",
    "maid",
    "hair",
    "collection",
    "original",
    "upscale",
    "textures",
    "toggle",
    "physics",
    "wardrobe",
    "christmas",
    "summer",
    "animations",
    "music",
    "vehicle",
];

#[derive(Default)]
struct State {
    game: Option<&'static str>,
    items: Rc<VecModel<BrowserMod>>,
    categories: Vec<u32>,
    words: Vec<String>,
    query: Query,
    run: u32,
    seen: (usize, usize),
    drawing: bool,
    gallery: Vec<Image>,
    comments: Rc<VecModel<BrowserComment>>,
    comment_page: u32,
    starting: Vec<(i32, i32)>,
    installed: Vec<(i32, i32)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

// [PUBLIC]
pub fn register(w: &MainWindow) {
    let browser = w.global::<Browser>();
    browser.set_items(STATE.with_borrow(|state| state.items.clone()).into());
    browser.on_enter(handler!(w, || enter(w)));
    browser.on_search(handler!(w, || search(w)));
    browser.on_complete(|text| complete(&text));
    browser.set_comments(STATE.with_borrow(|state| state.comments.clone()).into());
    browser.on_more_comments(handler!(w, || fetch_comments(w, None)));
    browser.on_show_replies(handler!(w, |id| fetch_comments(w, Some(id))));
    browser.on_view(handler!(w, |id| view(w, id)));
    browser.on_show_picture(handler!(w, |index| show_picture(w, index)));
    browser.on_more(handler!(w, || fetch(w)));
    browser.on_install(handler!(w, |id| install(w, id, None)));
    browser.on_install_file(handler!(w, |file| install(
        w,
        w.global::<Browser>().get_viewing(),
        Some(file)
    )));
    browser.on_cancel(|id| cancel(id, None));
    browser.on_cancel_file(handler!(w, |file| cancel(
        w.global::<Browser>().get_viewing(),
        Some(file)
    )));
    browser.on_look(handler!(w, |first, count| {
        STATE.with_borrow_mut(|state| state.seen = (first as usize, count as usize));
        draw(w);
    }));
}

pub fn add_installed(source: &Source) {
    STATE.with_borrow_mut(|state| {
        state
            .installed
            .push((source.mod_id as i32, source.file_id as i32))
    });
}

pub fn mark(w: &MainWindow) {
    let browser = w.global::<Browser>();
    let strings = w.global::<Strings>();
    let jobs = installer::jobs();
    let (starting, installed) =
        STATE.with_borrow(|state| (state.starting.clone(), state.installed.clone()));
    let status = |id: i32, file: Option<i32>| -> (SharedString, bool) {
        let wanted = |pair: &(i32, i32)| pair.0 == id && file.is_none_or(|file| pair.1 == file);
        if starting.iter().any(wanted) {
            return (strings.get_downloads_queued(), false);
        }
        let running = jobs
            .iter()
            .filter(|job| wanted(&(job.source.mod_id as i32, job.source.file_id as i32)))
            .find_map(|job| match job.state {
                DownloadState::Queued => Some(strings.get_downloads_queued()),
                DownloadState::Downloading => {
                    Some(format!("{}%", job.received * 100 / job.total.max(1)).into())
                }
                DownloadState::Paused => Some(strings.get_downloads_paused()),
                DownloadState::Installing => Some(strings.get_downloads_installing()),
                DownloadState::Completed | DownloadState::Failed => None,
            });
        match running {
            Some(text) => (text, false),
            None if installed.iter().any(wanted) => (strings.get_browser_installed(), true),
            None => Default::default(),
        }
    };
    let cancellable =
        |id: i32, file: Option<i32>| jobs.iter().any(|job| is_cancellable(job, id, file));
    update(&browser.get_items(), |_, item| {
        (item.status, item.installed) = status(item.id, None)
    });
    let mut detail = browser.get_detail();
    let id = detail.item.id;
    update(&detail.files, |_, file| {
        (file.status, file.installed) = status(id, Some(file.id));
        file.cancellable = cancellable(id, Some(file.id));
    });
    (detail.item.status, detail.item.installed) = status(id, None);
    detail.item.cancellable = cancellable(id, None);
    browser.set_detail(detail);
}

pub fn navigate(w: &MainWindow, forward: bool) -> bool {
    let browser = w.global::<Browser>();
    let console = w.global::<Console>();
    if w.global::<Navigation>().get_current() != crate::Page::ModBrowser
        || w.global::<Menu>().get_open()
        || w.global::<Confirm>().get_open()
        || w.global::<LaunchOptions>().get_open()
        || (console.get_open() && !console.get_detached())
    {
        return false;
    }
    let viewing = browser.get_viewing() != 0;
    let last = browser.get_detail().item.id;
    if !forward && viewing {
        view(w, 0);
    } else if forward && !viewing && last != 0 {
        view(w, last);
    }
    true
}

// [PRIVATE]
fn install(w: &MainWindow, id: i32, file: Option<i32>) {
    let browser = w.global::<Browser>();
    let installed = browser
        .get_items()
        .iter()
        .any(|item| item.id == id && item.installed);
    let current = browser.get_detail().item;
    if file.is_none() && (installed || current.id == id && current.installed) {
        return show_files(w, id);
    }
    let Some(engine) = engine::active() else {
        return;
    };
    let viewing = browser.get_viewing();
    let started = (id, file.unwrap_or_default());
    STATE.with_borrow_mut(|state| state.starting.push(started));
    mark(w);
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = api::details(id as u32, true).and_then(|page| {
            let files: Vec<_> = page.files.iter().filter(|file| !file.archived).collect();
            let file = match (file, files.as_slice()) {
                (Some(file), _) => file as u32,
                (None, [only]) if only.installable && only.warning.is_none() => only.id,
                _ => return Ok(false),
            };
            installer::install(engine, &page, file, None)?;
            Ok(true)
        });
        let _ = weak.upgrade_in_event_loop(move |w| {
            STATE.with_borrow_mut(|state| state.starting.retain(|pair| *pair != started));
            let strings = w.global::<Strings>();
            let toast = |kind, title: &str, message: &str| {
                toasts::show(&w, kind, ToastStyle::Card, title, message)
            };
            match result {
                Ok(false) if w.global::<Browser>().get_viewing() == viewing => {
                    show_files(&w, id);
                    toast(
                        ToastKind::Info,
                        &strings.get_browser_choose_file(),
                        &strings.get_browser_choose_file_hint(),
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    error!("mod browser: {e:#}");
                    toast(
                        ToastKind::Danger,
                        &strings.get_browser_install_failed(),
                        &format!("{e:#}"),
                    );
                }
            }
            mark(&w);
        });
    });
}

fn cancel(id: i32, file: Option<i32>) {
    for job in installer::jobs().iter().rev() {
        if is_cancellable(job, id, file) {
            installer::cancel(job.id);
        }
    }
}

fn is_cancellable(job: &Job, id: i32, file: Option<i32>) -> bool {
    job.source.mod_id as i32 == id
        && file.is_none_or(|file| job.source.file_id as i32 == file)
        && matches!(
            job.state,
            DownloadState::Queued | DownloadState::Downloading | DownloadState::Paused
        )
}

fn show_files(w: &MainWindow, id: i32) {
    if w.global::<Browser>().get_viewing() != id {
        view(w, id);
    }
    w.global::<Browser>().set_tab(1);
}

fn find_installed(w: &MainWindow) {
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let installed = engine::active()
            .and_then(|engine| installer::installed(engine).ok())
            .unwrap_or_default()
            .iter()
            .map(|found| (found.source.mod_id as i32, found.source.file_id as i32))
            .collect();
        let _ = weak.upgrade_in_event_loop(move |w| {
            STATE.with_borrow_mut(|state| state.installed = installed);
            mark(&w);
        });
    });
}

fn enter(w: &MainWindow) {
    find_installed(w);
    let browser = w.global::<Browser>();
    let game = engine::active_id();
    if STATE.with_borrow(|state| state.game != game) {
        STATE.with_borrow_mut(|state| {
            state.game = game;
            state.categories.clear();
            state.words.clear();
        });
        view(w, 0);
        browser.set_detail(BrowserDetail::default());
        browser.set_query("".into());
        browser.set_category(0);
        browser.set_author(0);
        browser.set_categories(ModelRc::new(VecModel::from(vec![option(
            &w.global::<Strings>().get_mods_all_categories(),
            false,
        )])));
        search(w);
    } else if !browser.get_error().is_empty() {
        search(w);
    }
}

fn search(w: &MainWindow) {
    let browser = w.global::<Browser>();
    let uncategorized = STATE.with_borrow_mut(|state| {
        state.run += 1;
        state.items.clear();
        state.query = Query {
            text: browser.get_query().into(),
            category: (browser.get_category() as usize)
                .checked_sub(1)
                .and_then(|index| state.categories.get(index).copied()),
            author: Some(browser.get_author() as u32).filter(|id| *id != 0),
            sort: SORTS[browser.get_sort() as usize],
            ..Default::default()
        };
        state.categories.is_empty()
    });
    browser.set_last(false);
    fetch(w);
    if uncategorized {
        fetch_categories(w);
    }
}

fn fetch(w: &MainWindow) {
    let browser = w.global::<Browser>();
    browser.set_loading(true);
    browser.set_error("".into());
    let (run, mut query) = STATE.with_borrow(|state| (state.run, state.query.clone()));
    query.page += 1;
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = engine::active()
            .and_then(api::game)
            .context("this game has no mods on GameBanana")
            .and_then(|game| api::browse(game, &query));
        let ids: Vec<u32> = result
            .iter()
            .flat_map(|page| page.mods.iter().map(|found| found.id))
            .collect();
        let _ = weak.upgrade_in_event_loop(move |w| {
            if STATE.with_borrow(|state| state.run != run) {
                return;
            }
            w.global::<Browser>().set_loading(false);
            match result {
                Ok(page) => add(&w, page),
                Err(e) => fail(&w, &e),
            }
        });
        let counts = api::download_counts(&ids)
            .inspect_err(|e| warn!("mod browser: {e:#}"))
            .unwrap_or_default();
        let _ = weak.upgrade_in_event_loop(move |_| {
            let items = STATE.with_borrow(|state| state.items.clone());
            for (row, mut item) in items.iter().enumerate() {
                if let Some(count) = counts.get(&(item.id as u32)) {
                    item.downloads = short(*count).into();
                    items.set_row_data(row, item);
                }
            }
        });
    });
}

fn add(w: &MainWindow, page: Page) {
    let browser = w.global::<Browser>();
    let hide_nsfw = browser.get_hide_nsfw();
    let strings = w.global::<Strings>();
    STATE.with_borrow_mut(|state| {
        state.query.page += 1;
        let new: Vec<_> = page
            .mods
            .into_iter()
            .filter(|found| !(hide_nsfw && found.nsfw))
            .filter(|found| !state.items.iter().any(|item| item.id == found.id as i32))
            .map(|found| BrowserMod {
                id: found.id as i32,
                name: found.name.into(),
                author: found.author.into(),
                author_id: found.author_id as i32,
                date: ago(&strings, found.updated).into(),
                downloads: Default::default(),
                likes: short(found.likes).into(),
                views: short(found.views).into(),
                url: found.url.into(),
                thumbnail: found
                    .pictures
                    .first()
                    .map(|picture| picture.medium.as_str().into())
                    .unwrap_or_default(),
                picture: Image::default(),
                pictures: found.pictures.len() as i32,
                ..Default::default()
            })
            .collect();
        state.items.extend(new);
    });
    browser.set_last(page.last);
    mark(w);
    draw(w);
}

fn fail(w: &MainWindow, e: &Error) {
    error!("mod browser: {e:#}");
    let browser = w.global::<Browser>();
    browser.set_error(format!("{e:#}").into());
    if browser.get_items().row_count() > 0 {
        let strings = w.global::<Strings>();
        toasts::show_action(
            w,
            ToastKind::Danger,
            ToastStyle::Card,
            &strings.get_browser_failed(),
            &format!("{e:#}"),
            &strings.get_browser_retry(),
            fetch,
        );
    }
}

fn fetch_categories(w: &MainWindow) {
    let Some((id, game)) =
        engine::active().and_then(|engine| Some((engine.id(), api::game(engine)?)))
    else {
        return;
    };
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let load = |parent| {
            api::categories(game, parent)
                .inspect_err(|e| warn!("mod browser: {e:#}"))
                .unwrap_or_default()
        };
        let general = load(None);
        let characters = general
            .iter()
            .find(|category| category.name == "Skins")
            .map(|category| load(Some(category.id)))
            .unwrap_or_default();
        let mut popular: Vec<_> = characters
            .iter()
            .map(|category| (category.count, category.name.clone()))
            .collect();
        popular.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
        let words = popular
            .iter()
            .flat_map(|(_, name)| name.split_whitespace())
            .filter(|word| word.starts_with(char::is_uppercase))
            .map(Into::into)
            .collect();
        let _ = weak.upgrade_in_event_loop(move |w| {
            if STATE.with_borrow(|state| state.game != Some(id) || !state.categories.is_empty()) {
                return;
            }
            let mut ids = Vec::new();
            let mut options = vec![option(
                &w.global::<Strings>().get_mods_all_categories(),
                false,
            )];
            let (mut local, mut remote) = (Vec::new(), Vec::new());
            for (list, square) in [(general, true), (characters, false)] {
                for (index, category) in list.into_iter().enumerate() {
                    let portrait = character_named(&category.name).filter(|_| !square);
                    ids.push(category.id);
                    options.push(MenuOption {
                        picture: portrait.is_some() || !category.icon.is_empty(),
                        square,
                        ..option(&category.name, index == 0)
                    });
                    match portrait {
                        Some(bytes) => local.push((category.name, bytes)),
                        None if category.icon.is_empty() => {}
                        None => remote.push((category.name, category.icon)),
                    }
                }
            }
            STATE.with_borrow_mut(|state| (state.categories, state.words) = (ids, words));
            w.global::<Browser>()
                .set_categories(ModelRc::new(VecModel::from(options)));
            load_icons(&w, local, remote);
        });
    });
}

fn load_icons(w: &MainWindow, local: Vec<(String, &'static [u8])>, remote: Vec<(String, String)>) {
    let (scale, weak) = (w.window().scale_factor(), w.as_weak());
    std::thread::spawn(move || {
        let ready = |name: &str, picture: Option<DynamicImage>| {
            let Some(picture) = picture else { return };
            let picture = images::resize(&picture, OPTION, OPTION, scale);
            let name = name.to_string();
            let _ = weak.upgrade_in_event_loop(move |w| {
                let icon = Image::from_rgba8(picture);
                update(&w.global::<Browser>().get_categories(), |_, option| {
                    if option.text == name {
                        option.icon = icon.clone();
                    }
                });
            });
        };
        for (name, bytes) in &local {
            ready(name, images::decode(bytes));
        }
        let (names, urls): (Vec<_>, Vec<_>) = remote.into_iter().unzip();
        api::pictures(&urls, |index, picture| ready(&names[index], picture));
    });
}

fn complete(text: &str) -> SharedString {
    let typed = text
        .split_whitespace()
        .last()
        .unwrap_or_default()
        .to_lowercase();
    let length = typed.chars().count();
    if length < 2 || text.ends_with(char::is_whitespace) {
        return SharedString::default();
    }
    STATE.with_borrow(|state| {
        let words = state
            .words
            .iter()
            .map(String::as_str)
            .chain(POPULAR.iter().copied());
        words
            .filter(|word| word.to_lowercase().starts_with(&typed))
            .min_by_key(|word| word.chars().count() != length)
            .map(|word| word.chars().skip(length).collect::<String>().into())
            .unwrap_or_default()
    })
}

fn short(count: u32) -> String {
    match count {
        0..1_000 => count.to_string(),
        1_000..10_000 => format!("{}.{}K", count / 1_000, count % 1_000 / 100),
        10_000..1_000_000 => format!("{}K", count / 1_000),
        _ => format!("{}.{}M", count / 1_000_000, count % 1_000_000 / 100_000),
    }
}

fn ago(strings: &Strings, time: i64) -> String {
    match (Timestamp::now().as_second() - time) / 86_400 {
        ..1 => strings.get_browser_today().into(),
        1 => strings.get_browser_yesterday().into(),
        days @ 2..30 => format!("{days} {}", strings.get_browser_days_ago()),
        30..60 => strings.get_browser_month_ago().into(),
        days => format!("{} {}", days / 30, strings.get_browser_months_ago()),
    }
}

fn option(text: &str, divided: bool) -> MenuOption {
    MenuOption {
        text: text.into(),
        divided,
        ..Default::default()
    }
}

fn draw(w: &MainWindow) {
    let (ids, urls): (Vec<_>, Vec<_>) = STATE.with_borrow_mut(|state| {
        let (first, count) = state.seen;
        let mut missing = Vec::new();
        for (index, mut item) in state.items.iter().enumerate() {
            let drawn = item.picture.size().width > 0;
            if drawn && (index + 50 < first || index > first + count + 50) {
                item.picture = Image::default();
                state.items.set_row_data(index, item);
            } else if !drawn
                && !state.drawing
                && !item.thumbnail.is_empty()
                && (first..first + count).contains(&index)
            {
                missing.push((item.id, item.thumbnail.to_string()));
            }
        }
        state.drawing |= !missing.is_empty();
        missing.into_iter().unzip()
    });
    if urls.is_empty() {
        return;
    }

    let scale = w.window().scale_factor();
    let weak = w.as_weak();
    std::thread::spawn(move || {
        api::pictures(&urls, |index, picture| {
            let picture = picture.map(|picture| images::frame(&picture, COVER.0, COVER.1, scale));
            let id = ids[index];
            let _ = weak.upgrade_in_event_loop(move |_| {
                let items = STATE.with_borrow(|state| state.items.clone());
                let Some(row) = items.iter().position(|item| item.id == id) else {
                    return;
                };
                let mut item = items.row_data(row).unwrap_or_default();
                match picture {
                    Some(picture) => item.picture = Image::from_rgba8(picture),
                    None => item.thumbnail = "".into(),
                }
                items.set_row_data(row, item);
            });
        });
        let _ = weak.upgrade_in_event_loop(|w| {
            STATE.with_borrow_mut(|state| state.drawing = false);
            draw(&w);
        });
    });
}

fn view(w: &MainWindow, id: i32) {
    let browser = w.global::<Browser>();
    STATE.with_borrow_mut(|state| state.gallery.clear());
    if id == 0 {
        browser.set_viewing(0);
        return;
    }
    let item = browser
        .get_items()
        .iter()
        .find(|item| item.id == id)
        .unwrap_or_else(|| browser.get_detail().item);
    browser.set_preview(item.picture.clone());
    browser.set_thumbs(ModelRc::default());
    browser.set_picture(0);
    browser.set_tab(0);
    browser.set_comments_last(false);
    browser.set_comments_failed(false);
    browser.set_comments_loading(false);
    STATE.with_borrow_mut(|state| {
        state.comments.clear();
        state.comment_page = 0;
    });
    browser.set_detail(BrowserDetail {
        item,
        ..Default::default()
    });
    browser.set_viewing(id);

    let weak = w.as_weak();
    std::thread::spawn(move || {
        let changes = std::thread::spawn(move || api::changelog(id as u32));
        let page = api::details(id as u32, false);
        let changes = changes
            .join()
            .unwrap_or_else(|_| Ok(Vec::new()))
            .inspect_err(|e| warn!("mod browser: {e:#}"))
            .unwrap_or_default();
        let _ = weak.upgrade_in_event_loop(move |w| {
            let browser = w.global::<Browser>();
            if browser.get_viewing() != id {
                return;
            }
            match page {
                Ok(page) => show(&w, page, &changes),
                Err(e) => {
                    error!("mod browser: {e:#}");
                    let mut detail = browser.get_detail();
                    detail.error = format!("{e:#}").into();
                    browser.set_detail(detail);
                }
            }
        });
    });
}

fn show(w: &MainWindow, page: Details, history: &[Change]) {
    let browser = w.global::<Browser>();
    let strings = w.global::<Strings>();
    let listing = page.listing;
    let mut item = browser.get_detail().item;
    item.likes = short(listing.likes).into();
    item.views = short(listing.views).into();
    item.downloads = short(listing.downloads.unwrap_or_default()).into();

    let fact = |(label, value): (String, String)| BrowserFact {
        label: label.into(),
        value: value.into(),
    };
    let files = page.files.into_iter().map(|file| BrowserFile {
        id: file.id as i32,
        name: file.name.into(),
        version: file.version.into(),
        size: size_text(file.size).into(),
        downloads: short(file.downloads).into(),
        date: date(file.added),
        description: file.description.replace('\n', " ").into(),
        warning: file.warning.unwrap_or_default().into(),
        installable: file.installable,
        archived: file.archived,
        ..Default::default()
    });
    browser.set_detail(BrowserDetail {
        item,
        loaded: true,
        error: "".into(),
        category: [listing.subcategory, listing.category]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default()
            .into(),
        version: listing.version.into(),
        published: date(listing.added),
        updated: date(listing.updated),
        outdated: listing.obsolete,
        description: if page.summary.is_empty() {
            strings.get_mods_page_empty()
        } else {
            page.summary.into()
        },
        blocks: blocks(&page.description),
        comments: page.comments as i32,
        requirements: model(page.requirements.into_iter().map(fact).collect()),
        credits: model(
            page.credits
                .into_iter()
                .map(|(group, people)| fact((group, people.join(", "))))
                .collect(),
        ),
        tags: model(page.tags.into_iter().map(Into::into).collect()),
        files: model(files.collect()),
        changes: changes(history),
    });
    mark(w);
    let detail = |w: &MainWindow| w.global::<Browser>().get_detail().blocks;
    load_pictures(w, &detail(w), detail);

    let small: Vec<_> = listing
        .pictures
        .iter()
        .map(|picture| picture.small.clone())
        .collect();
    let full: Vec<_> = listing
        .pictures
        .into_iter()
        .map(|picture| picture.full)
        .collect();
    load_gallery(w, full);
    if small.len() > 1 {
        load_thumbs(w, small);
    }
}

fn load_gallery(w: &MainWindow, full: Vec<String>) {
    let browser = w.global::<Browser>();
    STATE.with_borrow_mut(|state| state.gallery = vec![Image::default(); full.len()]);
    let (id, scale, weak) = (
        browser.get_viewing(),
        w.window().scale_factor(),
        w.as_weak(),
    );
    std::thread::spawn(move || {
        api::pictures(&full, |index, picture| {
            let Some(picture) = picture else {
                return;
            };
            let picture = images::fit(&picture, 860.0, 484.0, scale);
            let _ = weak.upgrade_in_event_loop(move |w| {
                let browser = w.global::<Browser>();
                if browser.get_viewing() != id {
                    return;
                }
                STATE.with_borrow_mut(|state| {
                    if let Some(slot) = state.gallery.get_mut(index) {
                        *slot = Image::from_rgba8(picture);
                    }
                });
                if browser.get_picture() == index as i32 {
                    show_picture(&w, index as i32);
                }
            });
        });
    });
}

fn load_thumbs(w: &MainWindow, small: Vec<String>) {
    let browser = w.global::<Browser>();
    browser.set_thumbs(model(vec![Image::default(); small.len()]));
    let (id, scale, weak) = (
        browser.get_viewing(),
        w.window().scale_factor(),
        w.as_weak(),
    );
    std::thread::spawn(move || {
        api::pictures(&small, |index, picture| {
            let Some(picture) = picture else {
                return;
            };
            let picture = images::frame(&picture, 96.0, 54.0, scale);
            let _ = weak.upgrade_in_event_loop(move |w| {
                let browser = w.global::<Browser>();
                let thumbs = browser.get_thumbs();
                if browser.get_viewing() == id && index < thumbs.row_count() {
                    thumbs.set_row_data(index, Image::from_rgba8(picture));
                }
            });
        });
    });
}

fn show_picture(w: &MainWindow, index: i32) {
    let browser = w.global::<Browser>();
    browser.set_picture(index);
    let full = STATE.with_borrow(|state| state.gallery.get(index as usize).cloned());
    let picture = full
        .filter(|picture| picture.size().width > 0)
        .or_else(|| browser.get_thumbs().row_data(index as usize));
    if let Some(picture) = picture.filter(|picture| picture.size().width > 0) {
        browser.set_preview(picture);
    }
}

fn fetch_comments(w: &MainWindow, parent: Option<i32>) {
    let browser = w.global::<Browser>();
    if browser.get_comments_loading() {
        return;
    }
    browser.set_comments_loading(true);
    browser.set_comments_failed(false);
    let id = browser.get_viewing();
    let page = STATE.with_borrow(|state| state.comment_page + 1);
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = match parent {
            Some(parent) => api::comments(parent as u32, true, 1),
            None => api::comments(id as u32, false, page),
        };
        let (ids, urls): (Vec<i32>, Vec<String>) = result
            .iter()
            .flat_map(|(comments, _)| comments)
            .filter(|comment| !comment.avatar.contains("/defaults/"))
            .map(|comment| (comment.id as i32, comment.avatar.clone()))
            .unzip();
        let _ = weak.upgrade_in_event_loop(move |w| {
            let browser = w.global::<Browser>();
            if browser.get_viewing() != id {
                return;
            }
            browser.set_comments_loading(false);
            match result {
                Ok((comments, last)) => add_comments(&w, comments, last, parent),
                Err(e) => {
                    warn!("mod browser: {e:#}");
                    browser.set_comments_failed(true);
                }
            }
        });
        api::pictures(&urls, |index, picture| {
            let Some(picture) = picture else {
                return;
            };
            let picture = images::resize(&picture, 28.0, 28.0, 2.0);
            let id = ids[index];
            let _ = weak.upgrade_in_event_loop(move |_| {
                let items = STATE.with_borrow(|state| state.comments.clone());
                if let Some(row) = items.iter().position(|item| item.id == id) {
                    let mut item = items.row_data(row).unwrap_or_default();
                    item.avatar = Image::from_rgba8(picture);
                    items.set_row_data(row, item);
                }
            });
        });
    });
}

fn add_comments(w: &MainWindow, comments: Vec<Comment>, last: bool, parent: Option<i32>) {
    let strings = w.global::<Strings>();
    let items = STATE.with_borrow(|state| state.comments.clone());
    let mut row = items.row_count();
    let mut level = 0;
    if let Some(found) = items.iter().position(|item| Some(item.id) == parent) {
        let mut item = items.row_data(found).unwrap_or_default();
        row = found + 1;
        level = item.level + 1;
        item.replies = 0;
        items.set_row_data(found, item);
    } else {
        STATE.with_borrow_mut(|state| state.comment_page += 1);
        w.global::<Browser>().set_comments_last(last);
    }
    for comment in comments {
        if items.iter().any(|item| item.id == comment.id as i32) {
            continue;
        }
        let name = comment.author;
        let item = BrowserComment {
            id: comment.id as i32,
            initial: name
                .chars()
                .take(1)
                .collect::<String>()
                .to_uppercase()
                .into(),
            name: name.into(),
            url: comment.url.into(),
            avatar: Image::default(),
            date: ago(&strings, comment.added).into(),
            text: blocks(&comment.text),
            replies: comment.replies as i32,
            level,
        };
        items.insert(row, item);
        row += 1;
    }
}

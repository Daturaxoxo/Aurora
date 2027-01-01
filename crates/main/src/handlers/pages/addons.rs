use crate::handlers::browser::addons::{self as remote, Latest};
use crate::handlers::browser::api;
use crate::handlers::browser::installer::{self, Job, Target};
use crate::handlers::toasts;
use crate::library::helpers::{model, size_text};
use crate::library::images;
use crate::{
    AddonDetail, AddonRow, Addons, Confirm, ConfirmKind, DownloadState, MainWindow, MenuOption,
    Navigation, Page, Strings, ToastKind, ToastStyle,
};
use anyhow::Context;
use engine::addons::{self, Addon, Record};
use log::*;
use shared::config::{self, File, key};
use shared::downloads;
use slint::{ComponentHandle, Image};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BANNER: (f32, f32) = (960.0, 540.0);
const CHECK_EVERY: Duration = Duration::from_mins(10);

// NOTE: make sure to use the downloads.rs lib helper, do not handle downloads here

#[derive(Default)]
struct State {
    game: &'static str,
    list: Vec<Addon>,
    selected: Option<usize>,
    query: String,
    latest: HashMap<String, Latest>,
    checked: Option<Instant>,
    starting: Vec<(&'static str, String)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static BANNERS: RefCell<HashMap<String, Option<Image>>> = RefCell::default();
    static ASKED: Cell<bool> = const { Cell::new(false) };
}

// [PUBLIC]
pub fn register(w: &MainWindow) {
    let addons = w.global::<Addons>();
    addons.on_refresh(handler!(w, || {
        refresh(w);
        ask_migrate(w);
    }));
    addons.on_migrate(handler!(w, || migrate(w)));
    addons.on_select(handler!(w, |index| {
        STATE.with_borrow_mut(|state| {
            state.selected = usize::try_from(index)
                .ok()
                .filter(|index| *index < state.list.len())
        });
        w.global::<Addons>().set_error("".into());
        show(w);
    }));
    addons.on_search(handler!(w, |query| {
        STATE.with_borrow_mut(|state| state.query = query.to_lowercase());
        rows(w);
    }));
    addons.on_toggle(handler!(w, |index| toggle(w, index as usize)));
    addons.on_pick_variant(handler!(w, |index| pick_variant(w, index as usize)));
    addons.on_install(handler!(w, || install(w)));
    addons.on_pause(|| {
        if let Some(job) = selected_job() {
            match job.state {
                DownloadState::Paused => installer::resume(job.id),
                _ => installer::pause(job.id),
            }
        }
    });
    addons.on_cancel(|| {
        if let Some(job) = selected_job() {
            installer::cancel(job.id);
        }
    });
    addons.on_remove(handler!(w, || remove(w)));
    addons.on_reveal(reveal);
    addons.on_open_link(open_link);
}

pub fn refresh(w: &MainWindow) {
    let Some(engine) = engine::active() else {
        return;
    };
    
    let game = engine.id();
    let list = engine
        .addons()
        .map(|_| addons::catalog(engine))
        .unwrap_or_default();
    STATE.with_borrow_mut(|state| {
        if state.game != game {
            state.latest.clear();
            state.checked = None;
            state.selected = None;
        }
        let folder = state
            .selected
            .and_then(|index| state.list.get(index))
            .map(|addon| addon.folder.clone());
        state.selected = folder
            .and_then(|folder| list.iter().position(|addon| addon.folder == folder))
            .or((!list.is_empty()).then_some(0));
        state.game = game;
        state.list = list;
    });
    w.global::<Addons>().set_error("".into());
    load_banners(w);
    rows(w);
    show(w);
    check(w);
}

pub fn mark(w: &MainWindow) {
    let addons = w.global::<Addons>();
    let job = selected_job();
    let starting = selected().is_some_and(|(game, addon)| {
        STATE.with_borrow(|state| state.starting.contains(&(game, addon.folder)))
    });
    addons.set_busy(starting || job.is_some());
    let state = job.as_ref().map(|job| job.state);
    addons.set_extracting(state == Some(DownloadState::Installing));
    addons.set_paused(state == Some(DownloadState::Paused));
    let (received, total) = job.map_or((0, 0), |job| (job.received, job.total));
    addons.set_progress(received as f32 / total.max(1) as f32);
    addons.set_received(if received > 0 {
        slint::format!("{} / {}", size_text(received), size_text(total))
    } else {
        "".into()
    });
}

pub fn finished(w: &MainWindow, addon: &Addon, job: &Job) {
    if STATE.with_borrow(|state| state.game == job.game) {
        rows(w);
        show(w);
    }
    
    let strings = w.global::<Strings>();
    if job.state == DownloadState::Completed {
        toasts::show(
            w,
            ToastKind::Success,
            ToastStyle::Card,
            &strings.get_addons_done(),
            &addon.name,
        );
    } else {
        fail(
            w,
            job.game,
            addon,
            &strings.get_addons_install_failed(),
            &job.error,
        );
    }
}

// [PRIVATE]
fn ask_migrate(w: &MainWindow) {
    if ASKED.replace(true) {
        return;
    }

    let weak = w.as_weak();
    std::thread::spawn(move || {
        let Some(names) = addons::v2::pending() else {
            return;
        };
        
        let _ = weak.upgrade_in_event_loop(move |w| {
            if names.is_empty() {
                return migrate(&w);
            }
            let confirm = w.global::<Confirm>();
            if confirm.get_open() || w.global::<Navigation>().get_current() != Page::Addons {
                ASKED.set(false);
                return;
            }
            let strings = w.global::<Strings>();
            confirm.invoke_ask(
                53,
                ConfirmKind::Info,
                strings.get_addons_migrate_ask(),
                strings.get_addons_migrate_ask_text(),
                strings.get_addons_migrate_ask_button(),
            );
            confirm.set_note(names.join(", ").into());
        });
    });
}

fn migrate(w: &MainWindow) {
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let _installing = installer::INSTALLING.lock().unwrap();
        let result = addons::v2::migrate(|step| {
            let _ = weak.upgrade_in_event_loop(move |w| {
                let addons = w.global::<Addons>();
                addons.set_migrate_current(step.current as i32);
                addons.set_migrate_total(step.total as i32);
                addons.set_migrate_name(step.name.into());
                addons.set_migrate_progress(step.value);
                addons.set_migrating(true);
            });
        });
        let Some((imported, failed)) = result else {
            return;
        };
        let _ = weak.upgrade_in_event_loop(move |w| {
            w.global::<Addons>().set_migrating(false);
            STATE.with_borrow_mut(|state| state.checked = None);
            refresh(&w);

            let strings = w.global::<Strings>();
            if imported > 0 {
                let done = strings.get_addons_migrate_done();
                toasts::show(&w, ToastKind::Success, ToastStyle::Card, &done, "");
            }
            if !failed.is_empty() {
                toasts::show(
                    &w,
                    ToastKind::Warning,
                    ToastStyle::Card,
                    &strings.get_addons_migrate_failed(),
                    &failed.join(", "),
                );
            }
        });
    });
}

fn fail(w: &MainWindow, game: &str, addon: &Addon, title: &str, error: &str) {
    error!("addons: {title}: {}: {error}", addon.name);
    toasts::show(
        w,
        ToastKind::Danger,
        ToastStyle::Card,
        title,
        &format!("{}: {error}", addon.name),
    );
    if selected().is_some_and(|(id, shown)| id == game && shown.folder == addon.folder) {
        w.global::<Addons>().set_error(error.into());
    }
}

fn selected() -> Option<(&'static str, Addon)> {
    STATE.with_borrow(|state| Some((state.game, state.list.get(state.selected?)?.clone())))
}

fn selected_job() -> Option<Job> {
    let (game, selected) = selected()?;
    installer::jobs().into_iter().find(|job| {
        job.game == game
            && !matches!(job.state, DownloadState::Completed | DownloadState::Failed)
            && matches!(&job.target, Target::Addon(addon, _) if addon.folder == selected.folder)
    })
}

fn addon_dir(game: &str, folder: &str) -> Option<PathBuf> {
    Some(engine::get(game)?.addons()?.addons_dir().join(folder))
}

fn variants(game: &str) -> BTreeMap<String, String> {
    config::get(&File::game(game), key::ADDONS_VARIANTS).unwrap_or_default()
}

fn variant(game: &str, addon: &Addon) -> usize {
    variants(game)
        .get(&addon.folder)
        .and_then(|chosen| addon.files.iter().position(|(label, _)| label == chosen))
        .unwrap_or(0)
}

fn has_update(addon: &Addon, installed: &BTreeMap<String, Record>) -> bool {
    STATE.with_borrow(|state| {
        let (Some(record), Some(latest)) = (
            installed.get(&addon.folder),
            state.latest.get(&addon.folder),
        ) else {
            return false;
        };
        latest.variant == record.variant
            && !latest.hash.is_empty()
            && !latest.hash.eq_ignore_ascii_case(&record.hash)
    })
}

fn banner(url: &str) -> Option<Image> {
    BANNERS.with_borrow(|banners| banners.get(url).cloned().flatten())
}

fn rows(w: &MainWindow) {
    let (game, list, query) =
        STATE.with_borrow(|state| (state.game, state.list.clone(), state.query.clone()));
    let installed = addons::installed(game);
    let disabled = addons::disabled(game);
    let rows = list
        .iter()
        .map(|addon| {
            let thumb = banner(&addon.image);
            AddonRow {
                name: addon.name.as_str().into(),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                author: addon.author.as_str().into(),
                installed: installed.contains_key(&addon.folder),
                enabled: !disabled.contains(&addon.folder),
                update: has_update(addon, &installed),
                shown: addon.name.to_lowercase().contains(&query)
                    || addon.author.to_lowercase().contains(&query),
            }
        })
        .collect();
    w.global::<Addons>().set_rows(model(rows));
}

fn show(w: &MainWindow) {
    let addons = w.global::<Addons>();
    let Some((game, addon)) = selected() else {
        addons.set_selected(-1);
        return;
    };
    
    let strings = w.global::<Strings>();
    let installed = addons::installed(game);
    let record = installed.get(&addon.folder);
    let update = has_update(&addon, &installed);
    let status = match record {
        Some(_) if update => strings.get_addons_update(),
        Some(record) => slint::format!("{} · {}", strings.get_addons_installed(), record.version),
        None => strings.get_addons_not_installed(),
    };
    let size = record
        .and_then(|_| addon_dir(game, &addon.folder))
        .map_or_else(|| "—".into(), |dir| size_text(folder_size(&dir)));
    let source = if addon.files.is_empty() {
        strings.get_addons_source_gamebanana()
    } else {
        strings.get_addons_source_host()
    };
    let (index, version) = STATE.with_borrow(|state| {
        let latest = state.latest.get(&addon.folder);
        let version = latest.map_or(&addon.version, |latest| &latest.version);
        (state.selected.unwrap_or_default(), version.clone())
    });
    let banner = banner(&addon.image);

    addons.set_selected(index as i32);
    addons.set_detail(AddonDetail {
        name: addon.name.as_str().into(),
        version: version.into(),
        description: addon.description.as_str().into(),
        author: addon.author.as_str().into(),
        source,
        link: addon.link.as_str().into(),
        size: size.into(),
        status,
        has_banner: banner.is_some(),
        banner: banner.unwrap_or_default(),
        installed: record.is_some(),
        update,
    });
    let options = addon
        .files
        .iter()
        .filter(|(label, _)| !label.is_empty())
        .map(|(label, _)| MenuOption {
            text: label.as_str().into(),
            ..Default::default()
        })
        .collect();
    addons.set_variants(model(options));
    addons.set_variant(variant(game, &addon) as i32);
    mark(w);
}

fn check(w: &MainWindow) {
    let wanted = STATE.with_borrow_mut(|state| {
        let recent = state.checked.is_some_and(|at| at.elapsed() < CHECK_EVERY);
        if recent || !downloads::online() {
            return None;
        }
        state.checked = Some(Instant::now());
        let installed = addons::installed(state.game);
        let wanted: Vec<_> = state
            .list
            .iter()
            .filter_map(|addon| match installed.get(&addon.folder) {
                Some(record) => Some((addon.clone(), record.variant.clone())),
                None => addon
                    .files
                    .is_empty()
                    .then(|| (addon.clone(), String::new())),
            })
            .collect();
        Some((state.game, wanted))
    });
    let Some((game, wanted)) = wanted else {
        return;
    };
    
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = remote::check(&wanted);
        let _ = weak.upgrade_in_event_loop(move |w| {
            if STATE.with_borrow(|state| state.game != game) {
                return;
            }
            match result {
                Ok(latest) => STATE.with_borrow_mut(|state| state.latest.extend(latest)),
                Err(e) => {
                    warn!("could not check for addon updates: {e:#}");
                    STATE.with_borrow_mut(|state| state.checked = None);
                }
            }
            rows(&w);
            show(&w);
        });
    });
}

fn install(w: &MainWindow) {
    let Some((game, addon)) = selected() else {
        return;
    };
    let Some(engine) = engine::get(game) else {
        return;
    };
    
    let label = addon
        .files
        .get(variant(game, &addon))
        .map(|(label, _)| label.clone())
        .unwrap_or_default();
    let started = (game, addon.folder.clone());
    STATE.with_borrow_mut(|state| state.starting.push(started.clone()));
    w.global::<Addons>().set_error("".into());
    mark(w);

    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = remote::latest(&addon, &label).and_then(|latest| {
            installer::install_addon(engine, addon.clone(), latest.clone())?;
            Ok(latest)
        });
        let _ = weak.upgrade_in_event_loop(move |w| {
            STATE.with_borrow_mut(|state| state.starting.retain(|item| *item != started));
            match result {
                Ok(latest) => STATE.with_borrow_mut(|state| {
                    if state.game == game {
                        state.latest.insert(addon.folder.clone(), latest);
                    }
                }),
                Err(e) => fail(
                    &w,
                    game,
                    &addon,
                    &w.global::<Strings>().get_addons_install_failed(),
                    &format!("{e:#}"),
                ),
            }
            mark(&w);
        });
    });
}

fn remove(w: &MainWindow) {
    let Some((game, addon)) = selected() else {
        return;
    };
    
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let _installing = installer::INSTALLING.lock().unwrap();
        let result = engine::get(game)
            .context("unknown game")
            .and_then(|engine| addons::remove(engine, &addon.folder));
        let _ = weak.upgrade_in_event_loop(move |w| {
            if STATE.with_borrow(|state| state.game == game) {
                rows(&w);
                show(&w);
            }
            if let Err(e) = result {
                let title = w.global::<Strings>().get_addons_remove_failed();
                fail(&w, game, &addon, &title, &format!("{e:#}"));
            }
        });
    });
}

fn load_banners(w: &MainWindow) {
    let urls: Vec<String> = STATE.with_borrow(|state| {
        BANNERS.with_borrow_mut(|banners| {
            state
                .list
                .iter()
                .map(|addon| addon.image.clone())
                .filter(|url| !url.is_empty() && !banners.contains_key(url))
                .collect::<Vec<_>>()
                .into_iter()
                .inspect(|url| {
                    banners.insert(url.clone(), None);
                })
                .collect()
        })
    });
    if urls.is_empty() {
        return;
    }
    
    let (scale, weak) = (w.window().scale_factor(), w.as_weak());
    std::thread::spawn(move || {
        api::addon_pictures(&urls, |index, picture| {
            let picture = picture.map(|picture| images::fit(&picture, BANNER.0, BANNER.1, scale));
            let url = urls[index].clone();
            let _ = weak.upgrade_in_event_loop(move |w| {
                let shown = selected().is_some_and(|(_, addon)| addon.image == url);
                BANNERS.with_borrow_mut(|banners| match picture {
                    Some(picture) => {
                        banners.insert(url, Some(Image::from_rgba8(picture)));
                    }
                    None => {
                        banners.remove(&url);
                    }
                });
                rows(&w);
                if shown {
                    show(&w);
                }
            });
        });
    });
}

fn toggle(w: &MainWindow, index: usize) {
    let Some((game, folder)) =
        STATE.with_borrow(|state| Some((state.game, state.list.get(index)?.folder.clone())))
    else {
        return;
    };
    
    let enabled = addons::disabled(game).contains(&folder);
    addons::set_enabled(game, &folder, enabled);
    rows(w);
}

fn pick_variant(w: &MainWindow, index: usize) {
    let Some((game, addon)) = selected() else {
        return;
    };
    let Some((label, _)) = addon.files.get(index) else {
        return;
    };
    
    let mut chosen = variants(game);
    chosen.insert(addon.folder.clone(), label.clone());
    config::set(&File::game(game), key::ADDONS_VARIANTS, chosen);
    show(w);
}

fn reveal() {
    let dir = selected().and_then(|(game, addon)| addon_dir(game, &addon.folder));
    if let Some(dir) = dir
        && let Err(e) = open::that_detached(&dir)
    {
        warn!("could not open {}: {e}", dir.display());
    }
}

fn open_link() {
    if let Some((_, addon)) = selected()
        && !addon.link.is_empty()
    {
        let _ = open::that_detached(addon.link);
    }
}

fn folder_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_size(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

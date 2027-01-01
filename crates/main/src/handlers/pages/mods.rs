use super::{addons, browser, downloads};
use crate::handlers::browser::api::{self, Change};
use crate::handlers::browser::installer::{self, Installed, Source, Status, Target};
use crate::handlers::browser::text::{blocks, changes, load_pictures};
use crate::handlers::{toasts, viewer};
use crate::library::helpers::{date, model, size_text, update, when};
use crate::library::images;
use crate::{
    Config, Console, DownloadState, Files, Games, Icons, LaunchOptions, MainWindow, Menu,
    MenuOption, ModCharacter, ModDetail, ModFile, ModGroup, ModIcon, ModIconSource, ModMigration,
    ModPick, ModProfile, ModRow, ModStatus, Mods, Navigation, Page, Strings, ToastKind, ToastStyle,
};
use anyhow::{Context, Error, Result};
use engine::ModManager;
use engine::mods::{self, Details, Entry, Group, ICON_FILE, Mod, PakMods};
use engine::profiles::{Export, Profiles};
use engine::storage;
use image::DynamicImage;
use log::*;
use shared::config::{self, File};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString};
use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

include!(concat!(env!("OUT_DIR"), "/characters.rs"));

pub(super) const OPTION: f32 = 20.0;
const BADGE: f32 = 22.0;
const PICK: f32 = 28.0;
const PORTRAIT: f32 = 32.0;
const CHIP: f32 = 40.0;
const FACE: f32 = 54.0;
const CARD: (f32, f32) = (220.0, 242.0);
const THUMB: (f32, f32) = (112.0, 63.0);
const PREVIEW: (f32, f32) = (240.0, 135.0);
pub(super) const COVER: (f32, f32) = (400.0, 225.0);
const BANNER: (f32, f32) = (1280.0, 400.0);

const ALL: &str = "*";
const UNCATEGORIZED: &str = "?";
const CUSTOM_ICON: &str = "*";
const HIDDEN: &[&str] = &["default", "zero"];
const RENAMED: &[(&str, &str)] = &[("mc", "Zero")];
const ALIASES: &[(&str, &str)] = &[("cynthia", "Cynthia II"), ("kaboom", "CaptainKaboom")];
const IMPORTABLE: &[&str] = &["zip", "7z", "rar", "pak", "utoc", "ucas"];

#[derive(Default)]
struct State {
    game: String,
    mods: Option<PakMods>,
    sources: HashMap<String, Source>,
    statuses: HashMap<String, Status>,
    pages: HashMap<u32, Option<(api::Details, Vec<Change>)>>,
    checked: bool,
}

type Loaded = (
    PakMods,
    Profiles,
    Vec<Vec<SharedString>>,
    HashMap<String, Source>,
);

#[derive(Default)]
struct Draft {
    icon: String,
    file: Option<PathBuf>,
}

#[derive(Default)]
struct Bundle {
    sources: Vec<Vec<PathBuf>>,
    ids: Vec<String>,
    file: PathBuf,
    profile: usize,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static STALE: Cell<bool> = const { Cell::new(false) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
    static IMAGES: RefCell<HashMap<(String, i32), Image>> = RefCell::default();
    static WANTED: RefCell<Vec<(Mod, String)>> = const { RefCell::new(Vec::new()) };
    static DRAFT: RefCell<Draft> = RefCell::default();
    static BUNDLE: RefCell<Bundle> = RefCell::default();
    static HELD: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static LAST: RefCell<(SharedString, SharedString)> = RefCell::default();
    static TARGET: RefCell<Option<(&'static str, PathBuf)>> = const { RefCell::new(None) };
}

// [PUBLIC]
pub fn register(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_refresh(handler!(w, || load(w)));
    mods.on_reload(handler!(w, || load(w)));
    mods.on_enter(handler!(w, |scope| enter(w, &scope)));
    mods.on_filter(handler!(w, || render(w)));
    mods.on_matches(|name, query| {
        let text: &str = &name;
        let query: &str = &query;
        text.to_lowercase().contains(&query.trim().to_lowercase())
    });
    mods.on_clear_checks(handler!(w, || {
        let mods = w.global::<Mods>();
        mods.set_character_checks(checks(mods.get_character_checks().row_count()));
        mods.set_category_checks(checks(mods.get_category_checks().row_count()));
    }));

    bind_rows(w);
    bind_groups(w);
    bind_details(w);
    bind_icon(w);
    bind_profiles(w);
    bind_transfer(w);
    bind_remote(w);
    w.global::<ModMigration>()
        .on_start(handler!(w, |to_aurora| migrate(w, to_aurora)));
    bind_stubs(w);
}

pub fn rescale(w: &MainWindow) {
    if STATE.with_borrow(|state| state.game.is_empty()) {
        return;
    }
    IMAGES.take();
    draw_characters(w);
    render(w);
    sort_characters(w);
}

pub fn hover(w: &MainWindow, path: Option<&Path>) {
    let mods = w.global::<Mods>();
    let names: Vec<String> = HELD.with_borrow_mut(|held| {
        match path {
            Some(path) => held.push(path.to_path_buf()),
            None => held.clear(),
        }
        held.iter()
            .filter(|path| importable(path))
            .map(|path| file_name(path))
            .collect()
    });
    mods.set_hovering(path.is_some() && mods.get_droppable());
    if mods.get_hovering() {
        mods.set_hover_valid(!names.is_empty());
        mods.set_hover_name(source_label(w, &names));
    }
}

pub fn dropped(w: &MainWindow, path: &Path) {
    let first = DROPPED.with_borrow_mut(|dropped| {
        dropped.push(path.to_path_buf());
        dropped.len() == 1
    });
    if first {
        slint::Timer::single_shot(Duration::from_millis(50), handler!(w, || accept_dropped(w)));
    }
}

pub fn navigate(w: &MainWindow, forward: bool) -> bool {
    let mods = w.global::<Mods>();
    let console = w.global::<Console>();
    if w.global::<Navigation>().get_current() != Page::ModManager
        || !mods.get_droppable()
        || mods.get_dragging()
        || w.global::<Menu>().get_open()
        || w.global::<LaunchOptions>().get_open()
        || (console.get_open() && !console.get_detached())
    {
        return false;
    }
    let viewing = mods.get_viewing() >= 0;
    let picking = mods.get_scope().is_empty();
    if !forward {
        if viewing {
            mods.set_viewing(-1);
        } else if !picking {
            enter(w, "");
        }
        return true;
    }
    let (scope, id) = LAST.with_borrow(Clone::clone);
    if viewing {
        return true;
    }
    if picking {
        if !scope.is_empty() {
            enter(w, &scope);
            LAST.set((scope, id));
        }
    } else if let Some(index) = mods.get_rows().iter().position(|row| row.id == id) {
        mods.invoke_open(index as i32);
    }
    true
}

pub(super) fn view(w: &MainWindow, game: &'static str, path: PathBuf) {
    TARGET.set(Some((game, path)));
    reveal(w);
    w.global::<Navigation>().set_current(Page::ModManager);
    if engine::active_id() != Some(game) {
        let games = w.global::<Games>();
        if let Some(index) = games.get_supported().iter().position(|row| row.id == game) {
            games.invoke_switch(index as i32);
        }
    }
}

// [PRIVATE]
fn reveal(w: &MainWindow) {
    let Some((game, path)) = TARGET.with_borrow(Clone::clone) else {
        return;
    };
    
    let id = STATE.with_borrow(|state| {
        let list = state.mods.as_ref().filter(|_| state.game == game)?;
        find(list, &path)
    });
    let mods = w.global::<Mods>();
    let row = || {
        mods.get_rows()
            .iter()
            .find(|row| Some(row.id.as_str()) == id.as_deref())
    };
    let Some(found) = row() else {
        return;
    };

    mods.set_viewing(-1);
    enter(w, slug_or_unknown(&found));
    if row().is_some_and(|row| !row.shown) {
        mods.invoke_reset_filters();
        render(w);
    }
    let group = mods.get_groups().row_data(found.group as usize);
    if group.is_none_or(|group| !group.collapsed) {
        TARGET.take();
        mods.set_revealed(found.id);
    }
}

fn find(list: &PakMods, path: &Path) -> Option<String> {
    mods::list(&list.entries)
        .into_iter()
        .find(|found| found.path.as_deref() == Some(path))
        .map(|found| found.id.clone())
}

fn expand(game: &str, manager: &dyn ModManager, path: &Path) -> Result<()> {
    let mut list = PakMods::load(game, manager)?;
    let Some(id) = find(&list, path) else {
        return Ok(());
    };
    
    let index = list.groups().position(|group| {
        group.collapsed
            && mods::list(&group.entries)
                .iter()
                .any(|found| found.id == id)
    });
    if let Some(group) = index.and_then(|index| list.group_mut(index)) {
        group.collapsed = false;
        list.save(game, manager);
    }
    
    Ok(())
}

fn accept_dropped(w: &MainWindow) {
    hover(w, None);

    let stale = || STATE.with_borrow(|state| state.game != engine::active_id().unwrap_or_default());
    if stale() {
        load(w);
    }

    if BUSY.get() && (stale() || STATE.with_borrow(|state| state.mods.is_none())) {
        slint::Timer::single_shot(Duration::from_millis(50), handler!(w, || accept_dropped(w)));
        return;
    }

    let paths: Vec<String> = DROPPED
        .take()
        .iter()
        .filter(|path| importable(path))
        .map(|path| path.display().to_string())
        .collect();
    let mods = w.global::<Mods>();
    if paths.is_empty() || !mods.get_droppable() {
        return;
    }

    let game = STATE.with_borrow(|state| state.game.clone());
    if manager(&game)
        .ok()
        .and_then(|manager| manager.mod_dirs())
        .is_none()
    {
        toasts::show(
            w,
            ToastKind::Warning,
            ToastStyle::Card,
            &w.global::<Strings>().get_home_no_games(),
            "",
        );
        return;
    }

    mods.set_as_profile(false);
    let files = w.global::<Files>();
    files.set_picked_owner(mods.get_importer());
    files.set_picked_path(paths.join("\n").into());
    files.set_picks(files.get_picks() + 1);
}

fn bind_rows(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_select(handler!(w, |index, on| select(w, |i, row| if i == index {
        row.selected = on
    })));
    mods.on_select_shown(handler!(w, || select(w, |_, row| row.selected |= row.shown)));
    mods.on_clear_selection(handler!(w, || select(w, |_, row| row.selected = false)));

    mods.on_toggle(handler!(w, |index, on| enable(w, on, |i, _| i == index)));
    mods.on_enable_selected(handler!(w, || enable(w, true, |_, row| row.selected)));
    mods.on_disable_selected(handler!(w, || enable(w, false, |_, row| row.selected)));
    mods.on_enable_all(handler!(w, || enable(w, true, |_, row| row.shown)));
    mods.on_disable_all(handler!(w, || enable(w, false, |_, row| row.shown)));

    mods.on_move_to(handler!(w, |index, group| move_to(
        w,
        &take_targets(w, index),
        group
    )));
    mods.on_assign(handler!(w, |index, slug| assign(w, index, &slug)));
    mods.on_place(handler!(w, |index, target, after| {
        let Some(target) = ids(w, |i, _| i == target).pop() else {
            return;
        };
        let moved = take_targets(w, index);
        edit(w, |mods, _| {
            mods.place(&moved, &target, after);
            Ok(())
        });
    }));

    mods.on_rename(handler!(w, |index, name| if !name.trim().is_empty() {
        edit_details(w, &ids(w, |i, _| i == index), |details| {
            details.name = name.trim().into()
        });
        load(w);
    }));
    mods.on_set_note(handler!(w, |index, text| {
        let game = STATE.with_borrow(|state| state.game.clone());
        update(&w.global::<Mods>().get_rows(), |i, row| {
            if i == index {
                row.note = text.clone();
                let details = Details {
                    note: text.to_string(),
                    ..Details::load(&game, &row.id)
                };
                details.save(&game, &row.id);
            }
        });
    }));

    mods.on_delete(handler!(w, |index| delete(
        w,
        &ids(w, |i, _| i == index),
        None
    )));
    mods.on_delete_selected(handler!(w, || delete(
        w,
        &ids(w, |_, row| row.selected),
        None
    )));
}

fn bind_groups(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_toggle_group(handler!(w, |group, on| enable(w, on, |_, row| row.shown
        && row.group == group)));
    mods.on_select_group(handler!(w, |group, on| select(w, |_, row| {
        if row.shown && row.group == group {
            row.selected = on
        }
    })));
    mods.on_collapse_group(handler!(w, |index| edit_groups(w, |i, group| group
        .collapsed ^=
        i == index)));
    mods.on_collapse_all(handler!(w, || edit_groups(w, |_, group| group.collapsed = true)));
    mods.on_expand_all(handler!(w, || edit_groups(w, |_, group| group.collapsed = false)));
    mods.on_rename_group(handler!(w, |index, name| edit_groups(w, |i, group| {
        if i == index && !name.trim().is_empty() {
            group.name = name.trim().into()
        }
    })));
    mods.on_ungroup(handler!(w, |group| edit(w, |mods, _| {
        mods.ungroup(group as usize);
        Ok(())
    })));
    mods.on_delete_group(handler!(w, |group| delete(
        w,
        &ids(w, |_, row| row.group == group),
        Some(group as usize)
    )));
    mods.on_create_group(handler!(
        w,
        |name, moving, index| if !name.trim().is_empty() {
            let moved = if moving {
                take_targets(w, index)
            } else {
                Vec::new()
            };
            edit(w, |mods, _| {
                create_group(mods, name.trim(), &moved);
                Ok(())
            });
        }
    ));

    mods.on_begin_adding(handler!(w, || {
        let mods = w.global::<Mods>();
        mods.set_add_checks(checks(mods.get_rows().row_count()));
    }));
    mods.on_add_to_group(handler!(w, |group| {
        let picked = w.global::<Mods>().get_add_checks();
        move_to(
            w,
            &ids(w, |i, _| picked.row_data(i as usize) == Some(true)),
            group,
        );
    }));
}

fn bind_details(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_open(handler!(w, |index| {
        let mods = w.global::<Mods>();
        mods.set_viewer_tab(0);
        mods.set_viewing(index);
        if let Some(row) = mods.get_rows().row_data(index as usize) {
            STATE.with_borrow_mut(|state| {
                state
                    .pages
                    .retain(|_, page| page.as_ref().is_none_or(|(page, _)| page.listing.id != 0))
            });
            LAST.with_borrow_mut(|last| last.1 = row.id);
        }
        show_detail(w);
    }));
    mods.on_set_character(handler!(w, |index, pick| {
        let slug = roster()
            .get((pick - 1) as usize)
            .map_or("", |(slug, _)| *slug);
        assign(w, index, slug);
    }));
    mods.on_add_tag(handler!(w, |index, text| edit_details(
        w,
        &ids(w, |i, _| i == index),
        |details| {
            let tag = text.trim();
            if !tag.is_empty()
                && !details
                    .tags
                    .iter()
                    .any(|known| known.to_lowercase() == tag.to_lowercase())
            {
                details.tags.push(tag.into());
            }
        }
    )));
    mods.on_remove_tag(handler!(w, |index, tag| edit_details(
        w,
        &ids(w, |i, _| i == index),
        |details| if (tag as usize) < details.tags.len() {
            details.tags.remove(tag as usize);
        }
    )));
    mods.on_reveal(handler!(w, |index| if let Some(path) = folder(w, index) {
        open_folder(w, &path)
    }));
    mods.on_open_folder(handler!(w, || {
        let game = STATE.with_borrow(|state| state.game.clone());
        match manager(&game).and_then(PakMods::folder) {
            Ok(dir) => open_folder(w, &dir),
            Err(e) => fail(w, &e),
        }
    }));
    mods.on_view_3d(handler!(w, |index| if let Some(path) = folder(w, index) {
        viewer::open(w, path)
    }));
}

fn bind_icon(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_begin_icon(handler!(w, |index| {
        let mods = w.global::<Mods>();
        mods.set_icon_people(model(
            mods.get_characters()
                .iter()
                .filter(|who| who.slug != UNCATEGORIZED)
                .collect(),
        ));
        mods.set_icon(ModIcon {
            index,
            ..Default::default()
        });
        if let Some((icon, image)) = with_mod(w, index, |game, found| {
            let icon = Details::load(game, &found.id).icon;
            let image = picture(found, &icon);
            (icon, image)
        }) {
            let missing = icon.is_empty() && image.is_none();
            draft(w, icon, None, image);
            if missing {
                fetch_original(w, index);
            }
        }
    }));
    mods.on_icon_original(handler!(w, || {
        let index = w.global::<Mods>().get_icon().index;
        let image = with_mod(w, index, |game, found| {
            let custom = Details::load(game, &found.id).icon == CUSTOM_ICON;
            picture(found, "").filter(|_| !custom)
        })
        .flatten();
        let missing = image.is_none();
        draft(w, String::new(), None, image);
        if missing {
            fetch_original(w, index);
        }
    }));
    mods.on_icon_from_character(handler!(w, |slug| draft(
        w,
        slug.to_string(),
        None,
        character(&slug).and_then(images::decode)
    )));
    mods.on_icon_from_file(handler!(w, |path| {
        match fs::read(path.as_str())
            .ok()
            .and_then(|bytes| images::decode(&bytes))
        {
            Some(image) => draft(
                w,
                CUSTOM_ICON.into(),
                Some(path.as_str().into()),
                Some(image),
            ),
            None => {
                let mods = w.global::<Mods>();
                mods.set_icon(ModIcon {
                    failed: true,
                    ..mods.get_icon()
                });
            }
        }
    }));
    mods.on_save_icon(handler!(w, || {
        let index = w.global::<Mods>().get_icon().index;
        let Draft { icon, file } = DRAFT.take();
        let saved = with_mod(w, index, |game, found| -> Result<()> {
            let custom = Details::load(game, &found.id).icon == CUSTOM_ICON;
            if file.is_some() || (icon.is_empty() && custom) {
                found.set_icon(manager(game)?, file.as_deref())?;
            }
            Ok(())
        });
        if let Some(Err(e)) = saved {
            return fail(w, &e);
        }
        let ids = ids(w, |i, _| i == index);
        IMAGES.with_borrow_mut(|images| images.retain(|(key, _), _| !ids.contains(key)));
        edit_details(w, &ids, |details| details.icon = icon.clone());
    }));
}

fn bind_profiles(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_use_profile(handler!(w, |index| job(w, None, move |game, manager| {
        Profiles::load(game, manager)?.switch(game, manager, index as usize)
    })));
    mods.on_create_profile(handler!(w, |name, description, copy| job(
        w,
        None,
        move |game, manager| {
            let mut profiles = Profiles::load(game, manager)?;
            let source = copy.then_some(profiles.active);
            let index = profiles.create(game, manager, &name, &description, source)?;
            profiles.switch(game, manager, index)
        }
    )));
    mods.on_edit_profile(handler!(w, |index, name, description| job(
        w,
        None,
        move |game, manager| {
            Profiles::load(game, manager)?.edit(game, manager, index as usize, &name, &description)
        }
    )));
    mods.on_duplicate_profile(handler!(w, |index| {
        let suffix = w.global::<Strings>().get_mods_profile_suffix();
        job(w, None, move |game, manager| {
            let mut profiles = Profiles::load(game, manager)?;
            let source = profiles
                .list
                .get(index as usize)
                .context("unknown profile")?;
            let (name, description) = (
                format!("{} {suffix}", source.name),
                source.description.clone(),
            );
            profiles
                .create(game, manager, &name, &description, Some(index as usize))
                .map(drop)
        })
    }));
    mods.on_delete_profile(handler!(w, |index| job(w, None, move |game, manager| {
        Profiles::load(game, manager)?.delete(game, manager, index as usize)
    })));
}

fn bind_transfer(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_begin_import(handler!(w, |paths, profile| begin_import(
        w, &paths, profile
    )));
    mods.on_import_mods(handler!(w, |group, keep| import_mods(w, group, keep)));
    mods.on_import_profile(handler!(w, |name| {
        let (_, ids) = checked(w);
        let file = BUNDLE.with_borrow(|bundle| bundle.file.clone());
        job(
            w,
            Some(w.global::<Strings>().get_mods_import_profile_done()),
            move |game, manager| {
                Profiles::load(game, manager)?.import(game, manager, &file, &name, &ids)
            },
        );
    }));
    mods.on_begin_export(handler!(
        w,
        |index| if let Err(e) = begin_export(w, index as usize) {
            fail(w, &e)
        }
    ));
    mods.on_export_profile(handler!(w, |light| export_profile(w, light)));
    mods.on_check_bundle(handler!(w, |index| check_bundle(w, |i, pick| pick
        .checked ^=
        i == index)));
    mods.on_check_all_bundle(handler!(w, |on| check_bundle(w, |_, pick| pick.checked = on)));
}

fn bind_remote(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_check_updates(handler!(w, || check_updates(w, true)));
    mods.on_update_all(handler!(w, || {
        let scope = w.global::<Mods>().get_scope();
        let ids = ids(w, |_, row| {
            row.status == ModStatus::Update && (scope == ALL || scope == slug_or_unknown(row))
        });
        install(w, &ids, false);
    }));
    mods.on_update(handler!(w, |index| install(
        w,
        &ids(w, |i, _| i == index),
        false
    )));
    mods.on_reinstall(handler!(w, |index| install(
        w,
        &ids(w, |i, _| i == index),
        true
    )));
    mods.on_open_page(handler!(w, |index| {
        if let Some(source) = source(w, index) {
            open_mod_page(w, source.mod_id);
        }
    }));
    mods.on_open_author(handler!(w, |index| {
        let Some(source) = source(w, index) else {
            return;
        };
        let weak = w.as_weak();
        std::thread::spawn(move || {
            let result = api::details(source.mod_id, false).and_then(|page| {
                let url = format!("https://gamebanana.com/members/{}", page.listing.author_id);
                Ok(open::that_detached(url)?)
            });
            if let Err(e) = result {
                let _ = weak.upgrade_in_event_loop(move |w| fail(&w, &e));
            }
        });
    }));

    let weak = w.as_weak();
    static DRAWING: AtomicBool = AtomicBool::new(false);
    let running = Mutex::new(HashSet::new());
    installer::on_change(move || {
        let mut running = running.lock().unwrap();
        for job in installer::jobs() {
            if !matches!(job.state, DownloadState::Completed | DownloadState::Failed) {
                running.insert(job.id);
            } else if running.remove(&job.id) {
                let _ = weak.upgrade_in_event_loop(move |w| {
                    if let Target::Addon(addon, _) = &job.target {
                        return addons::finished(&w, addon, &job);
                    }

                    if job.state == DownloadState::Completed {
                        browser::add_installed(&job.source);
                        toasts::show(
                            &w,
                            ToastKind::Success,
                            ToastStyle::Card,
                            &w.global::<Strings>().get_mods_update_done(),
                            &job.source.name,
                        );
                    } else {
                        fail(
                            &w,
                            &Error::msg(format!("{}: {}", job.source.name, job.error)),
                        );
                    }
                    load(&w);
                });
            }
        }
        if !DRAWING.swap(true, Ordering::Relaxed) {
            let _ = weak.upgrade_in_event_loop(|w| {
                DRAWING.store(false, Ordering::Relaxed);
                downloads::refresh(&w);
                browser::mark(&w);
                addons::mark(&w);
            });
        }
    });
}

fn bind_stubs(w: &MainWindow) {
    let mods = w.global::<Mods>();
    //TODO(IMPORTANT): there is no backend for finding and fixing problems with mods
    mods.on_analyse(handler!(w, || unavailable(w)));
    mods.on_repair(handler!(w, |_index| unavailable(w)));
    //TODO(IMPORTANT): the backend can only toggle whole mods
    mods.on_toggle_file(handler!(w, |_file, _on| unavailable(w)));
}

fn manager(game: &str) -> Result<&'static dyn ModManager> {
    engine::get(game)
        .and_then(|engine| engine.mod_manager())
        .context("this game doesn't support mods")
}

fn fail(w: &MainWindow, e: &Error) {
    error!("mod manager: {e:#}");
    toasts::show(
        w,
        ToastKind::Danger,
        ToastStyle::Card,
        &w.global::<Strings>().get_mods_failed(),
        &format!("{e:#}"),
    );
}

fn source(w: &MainWindow, index: i32) -> Option<Source> {
    let id = ids(w, |i, _| i == index).pop()?;
    let source = STATE.with_borrow(|state| state.sources.get(&id).cloned());
    if source.is_none() {
        toasts::show(
            w,
            ToastKind::Info,
            ToastStyle::Card,
            &w.global::<Strings>().get_mods_not_remote(),
            "",
        );
    }
    source
}

fn open_mod_page(w: &MainWindow, mod_id: u32) {
    if let Err(e) = open::that_detached(format!("https://gamebanana.com/mods/{mod_id}")) {
        fail(w, &e.into());
    }
}

fn check_updates(w: &MainWindow, manual: bool) {
    if CHECKING.replace(true) {
        return;
    }
    let game = STATE.with_borrow(|state| state.game.clone());
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let result = engine::get(&game)
            .context("this game doesn't support mods")
            .and_then(installer::check_updates);
        let unrated: Vec<Installed> = result
            .iter()
            .flatten()
            .filter(|(found, status)| {
                found.source.nsfw.is_none() && !matches!(status, Status::Removed)
            })
            .map(|(found, _)| found.clone())
            .collect();
        let checked = game.clone();
        let _ = weak.upgrade_in_event_loop(move |w| {
            CHECKING.set(false);
            if STATE.with_borrow(|state| state.game != checked) {
                return check_updates(&w, false);
            }
            let list = match result {
                Ok(list) => list,
                Err(e) if manual => return fail(&w, &e),
                Err(e) => return warn!("could not check for mod updates: {e:#}"),
            };
            let (found, statuses): (Vec<_>, Vec<_>) = list
                .into_iter()
                .map(|(found, status)| (found.clone(), (found.id, status)))
                .unzip();
            STATE.with_borrow_mut(|state| state.statuses = statuses.into_iter().collect());
            refresh_sources(&w, found);
            if manual {
                let strings = w.global::<Strings>();
                let updates = w
                    .global::<Mods>()
                    .get_rows()
                    .iter()
                    .filter(|row| row.status == ModStatus::Update)
                    .count();
                let (kind, title, message) = if updates == 0 {
                    (
                        ToastKind::Success,
                        strings.get_mods_up_to_date(),
                        String::new(),
                    )
                } else {
                    let title = strings.get_mods_updates_found();
                    (ToastKind::Info, title, updates.to_string())
                };
                toasts::show(&w, kind, ToastStyle::Card, &title, &message);
            }
        });

        let rated: Vec<Installed> = unrated
            .into_iter()
            .filter_map(|mut found| {
                let page = api::details(found.source.mod_id, false).ok()?;
                let new = Source {
                    nsfw: Some(page.listing.nsfw),
                    ..found.source.clone()
                };
                installer::save_source(&game, &mut found, new);
                Some(found)
            })
            .collect();
        if !rated.is_empty() {
            let _ = weak.upgrade_in_event_loop(move |w| {
                if STATE.with_borrow(|state| state.game == game) {
                    refresh_sources(&w, rated);
                }
            });
        }
    });
}

fn refresh_sources(w: &MainWindow, list: Vec<Installed>) {
    STATE.with_borrow_mut(|state| {
        for found in list {
            let Some(old) = state.sources.get_mut(&found.id) else {
                continue;
            };
            if (old.mod_id, old.file_id) != (found.source.mod_id, found.source.file_id) {
                continue;
            }
            if old.thumbnail != found.source.thumbnail {
                IMAGES.with_borrow_mut(|images| images.retain(|(id, _), _| *id != found.id));
            }
            *old = found.source;
        }
    });
    render(w);
}

fn install(w: &MainWindow, ids: &[String], again: bool) {
    let mut wanted = Vec::new();
    let mut unclear = None;
    let game = STATE.with_borrow(|state| {
        for id in ids {
            let (Some(source), Some(path)) = (
                state.sources.get(id),
                state
                    .mods
                    .as_ref()
                    .and_then(|mods| mods.get(id)?.path.clone()),
            ) else {
                continue;
            };
            let file = match state.statuses.get(id) {
                _ if again => source.file_id,
                Some(Status::Update(file)) => file.id,
                Some(Status::Choose) => {
                    unclear = Some(source.mod_id);
                    continue;
                }
                _ => continue,
            };
            let found = Installed {
                id: id.clone(),
                path,
                source: source.clone(),
            };
            wanted.push((found, file));
        }
        state.game.clone()
    });
    let strings = w.global::<Strings>();
    if let Some(mod_id) = unclear {
        toasts::show(
            w,
            ToastKind::Info,
            ToastStyle::Card,
            &strings.get_mods_choose_file(),
            &strings.get_mods_choose_file_hint(),
        );
        if ids.len() == 1 {
            open_mod_page(w, mod_id);
        }
    }
    if wanted.is_empty() {
        return;
    }
    let message = match wanted.as_slice() {
        [(only, _)] => only.source.name.clone(),
        many => many.len().to_string(),
    };
    toasts::show(
        w,
        ToastKind::Info,
        ToastStyle::Card,
        &strings.get_mods_downloading(),
        &message,
    );
    let weak = w.as_weak();
    std::thread::spawn(move || {
        for (found, file) in wanted {
            let name = found.source.name.clone();
            let result = engine::get(&game)
                .context("this game doesn't support mods")
                .and_then(|engine| {
                    let page = api::details(found.source.mod_id, true)?;
                    installer::install(engine, &page, file, Some(found))
                });
            if let Err(e) = result {
                let _ = weak.upgrade_in_event_loop(move |w| fail(&w, &e.context(name)));
            }
        }
    });
}

fn unavailable(w: &MainWindow) {
    toasts::show(
        w,
        ToastKind::Info,
        ToastStyle::Card,
        &w.global::<Strings>().get_mods_unavailable(),
        "",
    );
}

fn busy(w: &MainWindow) -> bool {
    if BUSY.get() {
        warn_busy(w);
    }

    BUSY.get()
}

fn warn_busy(w: &MainWindow) {
    toasts::show(
        w,
        ToastKind::Warning,
        ToastStyle::Card,
        &w.global::<Strings>().get_mods_busy(),
        "",
    );
}

/// Runs something slow in the background and reloads the mods after it
fn job(
    w: &MainWindow,
    done: Option<SharedString>,
    run: impl FnOnce(&str, &dyn ModManager) -> Result<()> + Send + 'static,
) {
    if !busy(w) {
        background(w, done, run);
    }
}

fn background(
    w: &MainWindow,
    done: Option<SharedString>,
    run: impl FnOnce(&str, &dyn ModManager) -> Result<()> + Send + 'static,
) {
    BUSY.set(true);
    let game = STATE.with_borrow(|state| state.game.clone());
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let _installing = installer::INSTALLING.lock().unwrap();
        let manager = manager(&game)
            .ok()
            .filter(|manager| manager.mod_dirs().is_some());
        let result = manager.map_or(Ok(()), |manager| run(&game, manager));
        let loaded = manager.map(|manager| read(&game, manager));
        let _ = weak.upgrade_in_event_loop(move |w| {
            BUSY.set(false);
            match (result, done) {
                (Err(e), _) => fail(&w, &e),
                (Ok(()), Some(done)) => {
                    toasts::show(&w, ToastKind::Success, ToastStyle::Card, &done, "");
                }
                _ => {}
            }
            if engine::active_id().unwrap_or_default() != game {
                return load(&w);
            }
            let (list, profiles, names, sources) = match loaded {
                Some(Ok((list, profiles, names, sources))) => {
                    (Some(list), profiles, names, sources)
                }
                Some(Err(e)) => {
                    fail(&w, &e);
                    Default::default()
                }
                None => Default::default(),
            };
            let first = STATE.with_borrow_mut(|state| {
                state.mods = list;
                state.sources = sources;
                state.mods.is_some() && !std::mem::replace(&mut state.checked, true)
            });
            show_profiles(&w, &profiles, names);
            render(&w);
            sort_characters(&w);
            if first && shared::downloads::online() {
                check_updates(&w, false);
            }
            reveal(&w);
            if STALE.take() {
                load(&w);
            } else {
                TARGET.with_borrow_mut(|target| {
                    target.take_if(|(target, _)| *target == game);
                });
            }
        });
    });
}

fn migrate(w: &MainWindow, to_aurora: bool) {
    if busy(w) {
        return;
    }
    let Some(game) = engine::active_id() else {
        return;
    };
    BUSY.set(true);

    let cancelled = Arc::new(AtomicBool::new(false));
    let migration = w.global::<ModMigration>();
    migration.set_to_aurora(to_aurora);
    migration.set_cancelling(false);
    let cancel = cancelled.clone();
    migration.on_cancel(handler!(w, || {
        cancel.store(true, Ordering::SeqCst);
        w.global::<ModMigration>().set_cancelling(true);
    }));

    let weak = w.as_weak();
    std::thread::spawn(move || {
        let _installing = installer::INSTALLING.lock().unwrap();
        let result = manager(game).and_then(|manager| {
            storage::migrate(manager, to_aurora, &cancelled, |step| {
                let _ = weak.upgrade_in_event_loop(move |w| {
                    let migration = w.global::<ModMigration>();
                    migration.set_current(step.current as i32);
                    migration.set_total(step.total as i32);
                    migration.set_name(step.name.into());
                    migration.set_progress(step.value);
                    migration.set_finishing(step.finishing);
                    migration.set_open(true);
                });
            })
        });
        let _ = weak.upgrade_in_event_loop(move |w| {
            BUSY.set(false);
            w.global::<ModMigration>().set_open(false);
            if engine::active_id() == Some(game) {
                w.global::<Config>()
                    .set_mod_loading(storage::asset_loader(game) as i32);
            }
            match result {
                Ok(true) => {
                    let done = w.global::<Strings>().get_mods_migrate_done();
                    toasts::show(&w, ToastKind::Success, ToastStyle::Card, &done, "");
                }
                Ok(false) => {}
                Err(e) => fail(&w, &e),
            }
            load(&w);
        });
    });
}

fn read(game: &str, manager: &dyn ModManager) -> Result<Loaded> {
    let list = PakMods::load(game, manager)?;
    let mut sources = HashMap::new();
    for found in mods::list(&list.entries) {
        let Some(source) = found.path.as_deref().and_then(installer::source) else {
            continue;
        };
        let mut details = Details::load(game, &found.id);
        if details.name.is_empty() && !source.name.is_empty() {
            details.name = source.name.clone();
            if details.character.is_empty() {
                details.character = [&source.subcategory, &source.name]
                    .map(|text| guess(game, text))
                    .into_iter()
                    .find(|slug| !slug.is_empty())
                    .unwrap_or_default()
                    .into();
            }
            details.save(game, &found.id);
        }
        sources.insert(found.id.clone(), source);
    }

    for found in mods::list(&list.entries) {
        let key = format!("{}.character", found.id);
        if config::get::<String>(&File::mods(game), &key).is_some() {
            continue;
        }
        let mut details = Details::load(game, &found.id);
        let slug = [&details.name, &found.title(&manager.naming())]
            .into_iter()
            .map(|text| guess(game, text))
            .find(|slug| !slug.is_empty());
        if let Some(slug) = slug {
            details.character = slug.into();
            details.save(game, &found.id);
        }
    }

    let profiles = Profiles::load(game, manager)?;
    let names = (0..profiles.list.len())
        .map(|i| -> Result<Vec<SharedString>> {
            let found = profiles.mods(manager, i)?;
            Ok(found
                .iter()
                .map(|found| display_title(&Details::load(game, &found.id), found, manager))
                .collect())
        })
        .collect::<Result<_>>()?;

    Ok((list, profiles, names, sources))
}

fn decode(w: &MainWindow, wanted: Vec<(Mod, String)>) {
    if wanted.is_empty() {
        return;
    }
    let scale = w.window().scale_factor();
    let weak = w.as_weak();
    std::thread::spawn(move || {
        for (found, icon) in wanted {
            let source = picture(&found, &icon)
                .or_else(|| original(&found, false).filter(|_| icon.is_empty()));
            let Some(source) = source else { continue };
            let [thumb, cover] =
                [THUMB, COVER].map(|(width, height)| images::frame(&source, width, height, scale));
            let _ = weak.upgrade_in_event_loop(move |w| {
                let (thumb, cover) = (Image::from_rgba8(thumb), Image::from_rgba8(cover));
                IMAGES.with_borrow_mut(|images| {
                    images.insert((found.id.clone(), THUMB.0 as i32), thumb.clone());
                    images.insert((found.id.clone(), COVER.0 as i32), cover.clone());
                });
                update(&w.global::<Mods>().get_rows(), |_, row| {
                    if row.id == found.id {
                        row.thumb = thumb.clone();
                        row.cover = cover.clone();
                    }
                });
            });
        }
    });
}

fn decode_banner(w: &MainWindow, found: Mod, custom: bool) {
    let scale = w.window().scale_factor();
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let original = if custom { None } else { original(&found, true) };
        let Some(source) = original.or_else(|| picture(&found, CUSTOM_ICON)) else {
            return;
        };
        let banner = images::frame(&source, BANNER.0, BANNER.1, scale);
        let _ = weak.upgrade_in_event_loop(move |w| {
            let banner = Image::from_rgba8(banner);
            let key = (found.id.clone(), BANNER.0 as i32);
            IMAGES.with_borrow_mut(|images| images.insert(key, banner.clone()));
            let mods = w.global::<Mods>();
            let viewed = mods.get_rows().row_data(mods.get_viewing() as usize);
            if viewed.is_some_and(|row| row.id == found.id) {
                mods.set_banner(banner);
            }
        });
    });
}

fn decode_characters(w: &MainWindow) {
    let scale = w.window().scale_factor();
    let game = engine::active_id().unwrap_or_default();
    let weak = w.as_weak();
    std::thread::spawn(move || {
        for (_, slug, bytes) in CHARACTERS.iter().filter(|(id, ..)| *id == game) {
            let Some(source) = images::decode(bytes) else {
                continue;
            };
            let art = images::resize(&source, CARD.0, CARD.1, scale);
            let squares = [OPTION, BADGE, PICK, PORTRAIT, CHIP, FACE]
                .map(|size| (size, images::resize(&source, size, size, scale)));
            let _ = weak.upgrade_in_event_loop(move |w| {
                IMAGES.with_borrow_mut(|images| {
                    images.extend(squares.map(|(size, pixels)| {
                        ((slug.to_string(), size as i32), Image::from_rgba8(pixels))
                    }));
                });
                let mods = w.global::<Mods>();
                let art = Image::from_rgba8(art);
                update(&mods.get_characters(), |_, who| {
                    if who.slug == *slug {
                        who.art = art.clone();
                        who.face = portrait(slug, FACE);
                        who.chip = portrait(slug, CHIP);
                    }
                });
                let name = display_name(slug);
                for options in [mods.get_character_options(), mods.get_character_picks()] {
                    update(&options, |_, option| {
                        if option.text == name {
                            option.icon = portrait(slug, OPTION);
                        }
                    });
                }
            });
        }
        let _ = weak.upgrade_in_event_loop(|w| render(&w));
    });
}

fn edit(w: &MainWindow, change: impl FnOnce(&mut PakMods, &dyn ModManager) -> Result<()>) {
    if busy(w) {
        return;
    }
    let Ok(_installing) = installer::INSTALLING.try_lock() else {
        return warn_busy(w);
    };
    let result = STATE.with_borrow_mut(|state| {
        let manager = manager(&state.game)?;
        let mods = state.mods.as_mut().context("the mods aren't loaded")?;
        let result = change(mods, manager);
        mods.save(&state.game, manager);
        result
    });
    if let Err(e) = result {
        fail(w, &e);
    }
    render(w);
}

fn edit_groups(w: &MainWindow, change: impl Fn(i32, &mut Group)) {
    edit(w, |mods, _| {
        for i in 0..mods.groups().count() {
            if let Some(group) = mods.group_mut(i) {
                change(i as i32, group);
            }
        }
        Ok(())
    });
}

fn edit_details(w: &MainWindow, ids: &[String], change: impl Fn(&mut Details)) {
    let game = STATE.with_borrow(|state| state.game.clone());
    for id in ids {
        let mut details = Details::load(&game, id);
        change(&mut details);
        details.save(&game, id);
    }
    render(w);
}

fn select(w: &MainWindow, change: impl FnMut(i32, &mut ModRow)) {
    update(&w.global::<Mods>().get_rows(), change);
    render(w);
}

fn ids(w: &MainWindow, pick: impl Fn(i32, &ModRow) -> bool) -> Vec<String> {
    w.global::<Mods>()
        .get_rows()
        .iter()
        .enumerate()
        .filter(|(i, row)| pick(*i as i32, row))
        .map(|(_, row)| row.id.into())
        .collect()
}

fn take_targets(w: &MainWindow, index: i32) -> Vec<String> {
    let ids = ids(w, |i, row| i == index || (index < 0 && row.selected));
    update(&w.global::<Mods>().get_rows(), |_, row| {
        row.selected = false
    });
    ids
}

fn with_mod<R>(w: &MainWindow, index: i32, read: impl FnOnce(&str, &Mod) -> R) -> Option<R> {
    let id = ids(w, |i, _| i == index).pop()?;
    STATE.with_borrow(|state| Some(read(&state.game, state.mods.as_ref()?.get(&id)?)))
}

fn folder(w: &MainWindow, index: i32) -> Option<PathBuf> {
    with_mod(w, index, |_, found| found.path.clone())?
}

pub(super) fn open_folder(w: &MainWindow, path: &Path) {
    if let Err(e) = open::that_detached(path) {
        fail(w, &e.into());
    }
}

fn enable(w: &MainWindow, on: bool, pick: impl Fn(i32, &ModRow) -> bool) {
    let ids = ids(w, pick);
    edit(w, |mods, manager| {
        let mut result = Ok(());
        for id in &ids {
            if let Some(found) = mods.get_mut(id) {
                result = result.and(found.set_enabled(manager, on));
            }
        }
        result
    });
}

fn delete(w: &MainWindow, ids: &[String], group: Option<usize>) {
    edit(w, |mods, manager| {
        let mut result = Ok(());
        for id in ids {
            result = result.and(mods.delete(manager, id));
        }
        if let Some(group) = group.filter(|_| result.is_ok()) {
            mods.ungroup(group);
        }
        result
    });
    load(w);
}

fn move_to(w: &MainWindow, ids: &[String], group: i32) {
    edit(w, |mods, _| {
        mods.move_to_group(ids, usize::try_from(group).ok());
        Ok(())
    });
}

fn create_group(mods: &mut PakMods, name: &str, ids: &[String]) {
    mods.entries.push(Entry::Group(Group {
        name: name.into(),
        ..Default::default()
    }));
    let index = mods.groups().count() - 1;
    mods.move_to_group(ids, Some(index));
}

fn assign(w: &MainWindow, index: i32, slug: &str) {
    edit_details(w, &take_targets(w, index), |details| {
        details.character = known(slug).into()
    });
}

fn begin_import(w: &MainWindow, paths: &str, profile: bool) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let icons = w.global::<Icons>();
    let game = STATE.with_borrow(|state| state.game.clone());
    let Ok(manager) = manager(&game) else { return };
    let paths: Vec<PathBuf> = paths.lines().map(PathBuf::from).collect();
    let Some(first) = paths.first() else { return };
    let name = title(first);
    let names: Vec<String> = paths.iter().map(|path| file_name(path)).collect();
    let mut bundle = Bundle {
        file: first.clone(),
        ..Default::default()
    };

    //TODO(IMPORTANT): import .auprofile files, their mods have to be downloaded from GameBanana
    let pack = if paths.len() == 1 {
        Export::read(first)
    } else {
        None
    };
    mods.set_as_profile(profile || pack.is_some());
    if let Some(pack) = pack {
        let picks = pack
            .mods
            .values()
            .map(|details| ModPick {
                name: details.name.as_str().into(),
                face: portrait(&details.character, PICK),
                checked: true,
                ..Default::default()
            })
            .collect();
        bundle.ids = pack.mods.into_keys().collect();
        return show_bundle(w, bundle, picks, pack.name.into(), source_label(w, &names));
    }
    if !profile {
        bundle.sources = PakMods::sources(manager, paths);
    }

    let picks = bundle
        .sources
        .iter()
        .map(|files| {
            let name = title(&files[0]);
            let size: u64 = files
                .iter()
                .filter_map(|path| fs::metadata(path).ok())
                .filter(|meta| meta.is_file())
                .map(|meta| meta.len())
                .sum();
            ModPick {
                face: portrait(guess(&game, &name).as_str(), PICK),
                name: name.into(),
                size: size as f32 / 1_048_576.0,
                installed: PakMods::existing(manager, files).is_some(),
                checked: true,
                ..Default::default()
            }
        })
        .collect();
    let option = |text: SharedString| MenuOption {
        text,
        icon: icons.get_modmanager_group(),
        ..Default::default()
    };
    let mut groups = vec![
        MenuOption {
            text: strings.get_mods_no_group(),
            icon: icons.get_close(),
            ..Default::default()
        },
        option(slint::format!(
            "{} \"{name}\"",
            strings.get_mods_import_new_group()
        )),
    ];
    groups.extend(mods.get_groups().iter().map(|group| option(group.name)));
    mods.set_bundle_groups(model(groups));
    show_bundle(w, bundle, picks, name.into(), source_label(w, &names));
}

fn import_mods(w: &MainWindow, group: i32, keep: bool) {
    let mods = w.global::<Mods>();
    let (sources, _) = checked(w);
    let name = mods.get_bundle_name();
    let scope = if w.global::<Navigation>().get_current() == Page::ModManager {
        known(&mods.get_scope()).to_string()
    } else {
        String::new()
    };

    job(
        w,
        Some(w.global::<Strings>().get_mods_import_done()),
        move |game, manager| {
            let (installed, failed): (Vec<_>, Vec<_>) = PakMods::install(manager, &sources, !keep)
                .into_iter()
                .partition(Result::is_ok);
            let installed: Vec<PathBuf> = installed.into_iter().flatten().collect();
            let mut list = PakMods::load(game, manager)?;
            let ids: Vec<String> = mods::list(&list.entries)
                .into_iter()
                .filter(|found| {
                    found
                        .path
                        .as_ref()
                        .is_some_and(|path| installed.contains(path))
                })
                .map(|found| found.id.clone())
                .collect();
            for id in &ids {
                let mut details = Details::load(game, id);
                if details.character.is_empty() {
                    let title = list
                        .get(id)
                        .map(|found| found.title(&manager.naming()))
                        .unwrap_or_default();
                    details.character = guess(game, &title).into();
                    if details.character.is_empty() {
                        details.character = scope.clone();
                    }
                    details.save(game, id);
                }
            }
            match group {
                _ if ids.is_empty() => {}
                0 => {}
                1 => create_group(&mut list, &name, &ids),
                _ => list.move_to_group(&ids, Some(group as usize - 2)),
            }
            list.save(game, manager);
            failed.into_iter().try_for_each(|result| result.map(drop))
        },
    );
}

fn begin_export(w: &MainWindow, index: usize) -> Result<()> {
    let game = STATE.with_borrow(|state| state.game.clone());
    let manager = manager(&game)?;
    let profiles = Profiles::load(&game, manager)?;
    let found = profiles.mods(manager, index)?;
    let picks = found
        .iter()
        .map(|found| {
            let details = Details::load(&game, &found.id);
            let files = found.files();
            let bytes: u64 = files.iter().map(|(_, size)| size).sum();
            let size = bytes as f32 / 1_048_576f32;

            ModPick {
                name: display_title(&details, found, manager),
                face: portrait(&details.character, PICK),
                files: files.len() as i32,
                size,
                installed: true,
                checked: true,
                ..Default::default()
            }
        })
        .collect();
    let name = profiles
        .list
        .get(index)
        .map(|profile| profile.name.as_str().into())
        .unwrap_or_default();
    let bundle = Bundle {
        profile: index,
        ids: found.into_iter().map(|found| found.id).collect(),
        ..Default::default()
    };
    show_bundle(w, bundle, picks, name, SharedString::default());

    Ok(())
}

fn export_profile(w: &MainWindow, light: bool) {
    if light {
        //TODO(IMPORTANT): export .auprofile files, they need mods that can be downloaded from GameBanana
        return unavailable(w);
    }
    let (_, ids) = checked(w);
    let index = BUNDLE.with_borrow(|bundle| bundle.profile);
    let name = w
        .global::<Mods>()
        .get_bundle_name()
        .replace(|c: char| "<>:\"/\\|?*".contains(c), "_");
    let Some(file) = rfd::FileDialog::new()
        .add_filter("ZIP", &["zip"])
        .set_file_name(format!("{name}.zip"))
        .save_file()
    else {
        return;
    };

    job(
        w,
        Some(w.global::<Strings>().get_mods_export_done()),
        move |game, manager| {
            Profiles::load(game, manager)?.export(game, manager, index, &ids, &file)
        },
    );
}

fn show_bundle(
    w: &MainWindow,
    bundle: Bundle,
    picks: Vec<ModPick>,
    name: SharedString,
    source: SharedString,
) {
    let mods = w.global::<Mods>();
    BUNDLE.set(bundle);
    mods.set_bundle(model(picks));
    mods.set_bundle_name(name);
    mods.set_bundle_source(source);
    check_bundle(w, |_, _| ());
}

fn check_bundle(w: &MainWindow, change: impl FnMut(i32, &mut ModPick)) {
    let mods = w.global::<Mods>();
    update(&mods.get_bundle(), change);
    let checked: Vec<ModPick> = mods
        .get_bundle()
        .iter()
        .filter(|pick| pick.checked)
        .collect();
    mods.set_bundle_count(checked.len() as i32);
    mods.set_bundle_installed(checked.iter().filter(|pick| pick.installed).count() as i32);
    mods.set_bundle_size(checked.iter().map(|pick| pick.size).sum());
    mods.set_bundle_local_size(
        checked
            .iter()
            .filter(|pick| !pick.remote)
            .map(|pick| pick.size)
            .sum(),
    );
}

fn checked(w: &MainWindow) -> (Vec<Vec<PathBuf>>, Vec<String>) {
    let picks = w.global::<Mods>().get_bundle();
    let ticked = |i: usize| picks.row_data(i).is_some_and(|pick| pick.checked);
    BUNDLE.with_borrow(|bundle| {
        (
            bundle
                .sources
                .iter()
                .enumerate()
                .filter(|(i, _)| ticked(*i))
                .map(|(_, files)| files.clone())
                .collect(),
            bundle
                .ids
                .iter()
                .enumerate()
                .filter(|(i, _)| ticked(*i))
                .map(|(_, id)| id.clone())
                .collect(),
        )
    })
}

pub fn load(w: &MainWindow) {
    if BUSY.get() {
        STALE.set(true);
        return;
    }
    let mods = w.global::<Mods>();
    let game = engine::active_id().unwrap_or_default();
    let first = STATE.with_borrow(|state| state.game != game);
    if first {
        IMAGES.take();
        LAST.take();
        mods.set_viewing(-1);
        mods.set_scope(SharedString::default());
        mods.set_character_checks({
            let count = roster().len();
            model(vec![false; count])
        });
        draw_characters(w);
        STATE.set(State {
            game: game.into(),
            ..Default::default()
        });
        render(w);
    }

    let target = TARGET.with_borrow(Clone::clone);
    background(w, None, move |game, manager| {
        if first {
            mods::migrate_v2(game, manager)?;
        }
        if let Some((_, path)) = target.filter(|(target, _)| *target == game) {
            expand(game, manager, &path)?;
        }
        Ok(())
    });
}

fn enter(w: &MainWindow, scope: &str) {
    let mods = w.global::<Mods>();
    mods.set_scope(scope.into());
    if scope.is_empty() {
        render(w);
        sort_characters(w);
        return;
    }
    LAST.set((scope.into(), SharedString::default()));
    mods.set_query(SharedString::default());
    mods.set_tab(0);
    mods.set_everything(scope == ALL);
    mods.set_scope_name(if scope == ALL {
        w.global::<Strings>().get_mods_all_mods()
    } else {
        mods.get_characters()
            .iter()
            .find(|who| who.slug == scope)
            .map(|who| who.name)
            .unwrap_or_default()
    });
    select(w, |_, row| row.selected = false);
}

fn draw_characters(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let mut options = Vec::new();
    let mut cards = Vec::new();
    for (slug, name) in roster() {
        options.push(MenuOption {
            text: name.as_str().into(),
            picture: true,
            ..Default::default()
        });
        cards.push(ModCharacter {
            slug: slug.into(),
            name: name.into(),
            ..Default::default()
        });
    }
    cards.push(ModCharacter {
        slug: UNCATEGORIZED.into(),
        name: strings.get_mods_uncategorized(),
        ..Default::default()
    });
    mods.set_characters(model(cards));
    mods.set_character_options(model(options.clone()));
    options.insert(
        0,
        MenuOption {
            text: strings.get_mods_not_set(),
            icon: w.global::<Icons>().get_shared_unknown(),
            ..Default::default()
        },
    );
    mods.set_character_picks(model(options));
    decode_characters(w);
}

fn rows(state: &State, list: &PakMods, sort: i32) -> Vec<ModRow> {
    let game = &state.game;
    let Ok(manager) = manager(game) else {
        return Vec::new();
    };
    let mut found: Vec<(&Mod, i32)> = Vec::new();
    for (i, group) in list.groups().enumerate() {
        found.extend(
            mods::list(&group.entries)
                .into_iter()
                .map(|found| (found, i as i32)),
        );
    }
    for entry in list
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::Mod(_)))
    {
        found.extend(
            mods::list(std::slice::from_ref(entry))
                .into_iter()
                .map(|found| (found, -1)),
        );
    }
    if sort == 3 || sort == 4 {
        found.sort_by_cached_key(|(found, _)| {
            fs::metadata(found.path.as_ref()?).ok()?.created().ok()
        });
    }

    let mut rows: Vec<ModRow> = found
        .into_iter()
        .map(|(found, group)| {
            let details = Details::load(game, &found.id);
            let slug = known(&details.character);
            let thumb = cached(&found.id, THUMB.0, || {
                WANTED.with_borrow_mut(|wanted| wanted.push((found.clone(), details.icon.clone())));
            });
            let source = state.sources.get(&found.id);
            let (author, version) = source
                .map(|source| {
                    (
                        source.author.as_str().into(),
                        source.version.as_str().into(),
                    )
                })
                .unwrap_or_default();
            let status = match (source, state.statuses.get(&found.id)) {
                (None, _) => ModStatus::Local,
                (Some(_), Some(Status::Current)) => ModStatus::Current,
                (Some(source), Some(Status::Update(file))) if file.id == source.file_id => {
                    ModStatus::Current
                }
                (Some(_), Some(Status::Update(_) | Status::Choose)) => ModStatus::Update,
                _ => ModStatus::None,
            };
            ModRow {
                id: found.id.as_str().into(),
                name: display_title(&details, found, manager),
                note: details.note.as_str().into(),
                author,
                version,
                status,
                thumb,
                cover: cached(&found.id, COVER.0, || {}),
                character: portrait(slug, BADGE),
                slug: slug.into(),
                enabled: found.enabled,
                group,
                ..Default::default()
            }
        })
        .collect();
    match sort {
        1 | 2 => rows.sort_by_cached_key(|row| row.name.to_lowercase()),
        5 => rows.sort_by_key(|row| {
            Reverse(
                state
                    .sources
                    .get(row.id.as_str())
                    .map(|source| source.updated),
            )
        }),
        6 => rows.sort_by_key(|row| !row.enabled),
        _ => {}
    }
    if sort == 2 || sort == 3 {
        rows.reverse();
    }
    rows
}

fn render(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let (scope, query, tab) = (mods.get_scope(), mods.get_query(), mods.get_tab());
    let old: HashMap<SharedString, ModRow> = mods
        .get_rows()
        .iter()
        .map(|row| (row.id.clone(), row))
        .collect();
    let viewed = mods
        .get_rows()
        .row_data(mods.get_viewing() as usize)
        .map(|row| row.id);
    let (mut all, groups): (Vec<ModRow>, Vec<(String, bool)>) =
        STATE.with_borrow(|state| match &state.mods {
            Some(list) => (
                rows(state, list, mods.get_sort()),
                list.groups()
                    .map(|group| (group.name.clone(), group.collapsed))
                    .collect(),
            ),
            None => (Vec::new(), Vec::new()),
        });
    decode(w, WANTED.take());

    let categories = STATE.with_borrow(|state| {
        let names: BTreeSet<&str> = state
            .sources
            .values()
            .map(|source| source.category.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        names
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>()
    });
    if !mods
        .get_category_options()
        .iter()
        .map(|option| option.text)
        .eq(categories.iter().cloned())
    {
        mods.set_category_checks(checks(categories.len()));
        let options = categories.iter().map(|name| MenuOption {
            text: name.clone(),
            ..Default::default()
        });
        mods.set_category_options(model(options.collect()));
    }
    let ticks = mods.get_category_checks();
    let picked: Vec<&SharedString> = categories
        .iter()
        .enumerate()
        .filter(|(i, _)| ticks.row_data(*i) == Some(true))
        .map(|(_, name)| name)
        .collect();
    let (hide_nsfw, nsfw_only) = (mods.get_hide_nsfw(), mods.get_nsfw_only());
    let hide_outdated = mods.get_hide_outdated();
    let unfiltered = |row: &ModRow| {
        STATE.with_borrow(|state| {
            let source = state.sources.get(row.id.as_str());
            let nsfw = source.is_some_and(|source| source.nsfw == Some(true));
            let category = source.map(|source| source.category.as_str());
            (picked.is_empty() || picked.iter().any(|name| Some(name.as_str()) == category))
                && !(hide_nsfw && nsfw)
                && (nsfw || !nsfw_only)
                && !(hide_outdated && row.status == ModStatus::Update)
        })
    };

    let ticks = mods.get_character_checks();
    let ticked: Vec<&str> = roster()
        .into_iter()
        .enumerate()
        .filter(|(i, _)| scope == ALL && ticks.row_data(*i) == Some(true))
        .map(|(_, (slug, _))| slug)
        .collect();
    let listed = |row: &ModRow| scope == ALL || scope == slug_or_unknown(row);
    let mut slots = HashMap::new();
    for row in &mut all {
        let old = old.get(&row.id);
        row.shown = if scope.is_empty() {
            old.is_some_and(|old| old.shown)
        } else {
            let in_tab = match tab {
                1 => row.enabled,
                2 => !row.enabled,
                3 => row.status == ModStatus::Update,
                _ => true,
            };
            listed(row)
                && in_tab
                && unfiltered(row)
                && (ticked.is_empty() || ticked.contains(&row.slug.as_str()))
                && {
                    let text: &str = &format!("{} {}", row.name, row.author);
                    let query: &str = &query;
                    text.to_lowercase().contains(&query.trim().to_lowercase())
                }
        };
        row.selected = row.shown && old.is_some_and(|old| old.selected);
        let slot = slots.entry(row.group).or_insert(0);
        row.slot = *slot;
        *slot += row.shown as i32;
    }

    let count = |test: &dyn Fn(&ModRow) -> bool| {
        all.iter().filter(|row| row.shown && test(row)).count() as i32
    };
    let groups = groups
        .into_iter()
        .zip(0..)
        .map(|((name, collapsed), i)| ModGroup {
            name: name.into(),
            collapsed,
            count: count(&|row| row.group == i),
            enabled_count: count(&|row| row.group == i && row.enabled),
            selected_count: count(&|row| row.group == i && row.selected),
            empty: !all.iter().any(|row| row.group == i),
        })
        .collect();
    mods.set_groups(fill(mods.get_groups(), groups));
    mods.set_rows(fill(mods.get_rows(), all.clone()));
    mods.set_total(all.len() as i32);
    update(&mods.get_characters(), |_, who| {
        let own = || all.iter().filter(|row| who.slug == slug_or_unknown(row));
        let updates = own().filter(|row| row.status == ModStatus::Update).count();
        (who.count, who.updates) = (own().count() as i32, updates as i32);
    });

    if !scope.is_empty() {
        let tally = |test: &dyn Fn(&ModRow) -> bool| {
            all.iter().filter(|row| listed(row) && test(row)).count() as i32
        };
        mods.set_count_all(tally(&|_| true));
        mods.set_count_enabled(tally(&|row| row.enabled));
        mods.set_count_disabled(tally(&|row| !row.enabled));
        mods.set_count_updates(tally(&|row| row.status == ModStatus::Update));
    }
    mods.set_shown(count(&|_| true));
    mods.set_selected(count(&|row| row.selected));
    mods.set_selected_grouped(count(&|row| row.selected && row.group >= 0));
    mods.set_ungrouped(count(&|row| row.group < 0));

    if let Some(viewed) = viewed {
        mods.set_viewing(
            all.iter()
                .position(|row| row.id == viewed)
                .map_or(-1, |index| index as i32),
        );
        show_detail(w);
    }
}

fn show_detail(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let index = mods.get_viewing();
    let strings = w.global::<Strings>();
    let viewed = mods.get_rows().row_data(index as usize);
    let source = viewed
        .and_then(|row| STATE.with_borrow(|state| state.sources.get(row.id.as_str()).cloned()));
    let page = source
        .as_ref()
        .and_then(|source| fetch_page(w, source.mod_id));
    let mut remote = ModDetail::default();
    if let Some(source) = &source {
        remote.remote = true;
        remote.page_id = slint::format!("{}", source.mod_id);
        remote.category = source.category.as_str().into();
        remote.updated = date(source.updated);
        remote.description = match &page {
            None => strings.get_mods_page_loading(),
            Some((page, _)) if page.listing.id == 0 => strings.get_mods_page_failed(),
            Some((page, _)) if page.summary.is_empty() => strings.get_mods_page_empty(),
            Some((page, _)) => page.summary.as_str().into(),
        };
        if let Some((page, changes)) = &page {
            remote.published = date(page.listing.added);
            remote.tags = model(page.tags.iter().map(SharedString::from).collect());
            remote.blocks = blocks(&page.description);
            remote.changes = self::changes(changes);
        }
    }
    let shown = with_mod(w, index, |game, found| {
        let details = Details::load(game, &found.id);
        let suffix = manager(game)
            .map(|manager| manager.naming().disabled_suffix)
            .unwrap_or_default();
        let files = found.files();
        let person = roster()
            .into_iter()
            .zip(1..)
            .find(|((slug, _), _)| details.character == *slug);
        let shown: Vec<ModFile> = files
            .iter()
            .map(|(path, size)| {
                let name = file_name(path);
                ModFile {
                    enabled: !name.to_lowercase().ends_with(suffix),
                    name: name.into(),
                    size: size_text(*size).into(),
                }
            })
            .collect();
        let (character_pick, character_name) = match person {
            Some(((_, name), pick)) => (pick, name.into()),
            None => (0, w.global::<Strings>().get_mods_not_set()),
        };
        let banner = if ["", CUSTOM_ICON].contains(&details.icon.as_str()) {
            cached(&found.id, BANNER.0, || {
                decode_banner(w, found.clone(), details.icon == CUSTOM_ICON)
            })
        } else {
            Image::default()
        };

        let bytes: u64 = files.iter().map(|(_, size)| size).sum();
        let size = bytes as f32 / 1_048_576f32;

        let detail = ModDetail {
            index,
            character: portrait(&details.character, PORTRAIT),
            character_name,
            character_pick,
            size,
            files_enabled: shown.iter().filter(|file| file.enabled).count() as i32,
            installed: found
                .path
                .as_ref()
                .and_then(|path| fs::metadata(path).ok()?.created().ok())
                .map(when)
                .unwrap_or_default(),
            own_tags: model(details.tags.iter().map(|tag| tag.as_str().into()).collect()),
            files: model(shown),
            ..remote
        };
        (detail, banner)
    });
    if let Some((detail, banner)) = shown {
        load_pictures(w, &detail.blocks, |w| {
            w.global::<Mods>().get_detail().blocks
        });
        mods.set_detail(detail);
        mods.set_banner(banner);
    }
}

fn fetch_page(w: &MainWindow, mod_id: u32) -> Option<(api::Details, Vec<Change>)> {
    let known = STATE.with_borrow_mut(|state| {
        let known = state.pages.get(&mod_id).cloned();
        state.pages.entry(mod_id).or_default();
        known
    });
    if let Some(page) = known {
        return page;
    }
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let page = api::details(mod_id, false)
            .inspect_err(|e| warn!("{e:#}"))
            .unwrap_or_default();
        let changes = api::changelog(mod_id)
            .inspect_err(|e| warn!("{e:#}"))
            .unwrap_or_default();
        let _ = weak.upgrade_in_event_loop(move |w| {
            STATE.with_borrow_mut(|state| state.pages.insert(mod_id, Some((page, changes))));
            if w.global::<Mods>().get_viewing() >= 0 {
                show_detail(&w);
            }
        });
    });
    None
}

fn fetch_original(w: &MainWindow, index: i32) {
    let Some(found) = with_mod(w, index, |_, found| found.clone()) else {
        return;
    };
    let scale = w.window().scale_factor();
    let weak = w.as_weak();
    std::thread::spawn(move || {
        let Some(source) = original(&found, false) else {
            return;
        };
        let preview = images::frame(&source, PREVIEW.0, PREVIEW.1, scale);
        let _ = weak.upgrade_in_event_loop(move |w| {
            let mods = w.global::<Mods>();
            let icon = mods.get_icon();
            let same = ids(&w, |i, _| i == icon.index).contains(&found.id);
            if same && icon.source == ModIconSource::Original {
                mods.set_icon(ModIcon {
                    preview: Image::from_rgba8(preview),
                    ..icon
                });
            }
        });
    });
}

fn draft(w: &MainWindow, icon: String, file: Option<PathBuf>, image: Option<DynamicImage>) {
    let mods = w.global::<Mods>();
    let index = mods.get_icon().index;
    let saved =
        with_mod(w, index, |game, found| Details::load(game, &found.id).icon).unwrap_or_default();
    let remote = with_mod(w, index, |_, found| {
        STATE.with_borrow(|state| {
            state
                .sources
                .get(&found.id)
                .is_some_and(|source| !source.thumbnail.is_empty())
        })
    })
    .unwrap_or_default();
    let (source, slug, label) = match icon.as_str() {
        "" => (ModIconSource::Original, "", String::new()),
        CUSTOM_ICON => (
            ModIconSource::Custom,
            "",
            file.as_deref().map(file_name).unwrap_or_default(),
        ),
        slug => (ModIconSource::Character, slug, display_name(slug)),
    };
    mods.set_icon(ModIcon {
        index,
        source,
        slug: slug.into(),
        label: label.into(),
        preview: image
            .map(|image| images::frame(&image, PREVIEW.0, PREVIEW.1, w.window().scale_factor()))
            .map(Image::from_rgba8)
            .unwrap_or_default(),
        has_original: remote
            || (saved != CUSTOM_ICON
                && folder(w, index).is_some_and(|folder| folder.join(ICON_FILE).is_file())),
        failed: false,
        changed: icon != saved || file.is_some(),
    });
    DRAFT.set(Draft { icon, file });
}

fn show_profiles(w: &MainWindow, profiles: &Profiles, names: Vec<Vec<SharedString>>) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let icons = w.global::<Icons>();
    let shown: Vec<ModProfile> = profiles
        .list
        .iter()
        .zip(names)
        .map(|(profile, names)| ModProfile {
            name: profile.name.as_str().into(),
            description: profile.description.as_str().into(),
            created: when(profile.created),
            used: profile.used.map(when).unwrap_or_default(),
            count: names.len() as i32,
            mods: model(names),
        })
        .collect();

    let mut options: Vec<MenuOption> = shown
        .iter()
        .map(|profile| {
            let label = if profile.count == 1 {
                strings.get_mods_mod()
            } else {
                strings.get_mods_mods()
            };
            MenuOption {
                text: profile.name.clone(),
                details: slint::format!("{} {label}", profile.count),
                icon: icons.get_settings_people(),
                ..Default::default()
            }
        })
        .collect();
    options.push(MenuOption {
        text: strings.get_mods_profile_new(),
        icon: icons.get_shared_file_add(),
        ..Default::default()
    });
    options.push(MenuOption {
        text: strings.get_mods_profile_manage(),
        icon: icons.get_shared_edit(),
        ..Default::default()
    });
    mods.set_profile_options(model(options));
    mods.set_profiles(fill(mods.get_profiles(), shown));
    mods.set_profile(profiles.active as i32);
}

fn sort_characters(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let mut cards: Vec<ModCharacter> = mods.get_characters().iter().collect();
    cards.sort_by_key(|who| {
        (
            who.slug == UNCATEGORIZED,
            who.count == 0,
            who.name.to_lowercase(),
        )
    });
    mods.set_characters(model(cards));
}

fn checks(count: usize) -> ModelRc<bool> {
    model(vec![false; count])
}

fn fill<T: Clone + PartialEq + 'static>(current: ModelRc<T>, items: Vec<T>) -> ModelRc<T> {
    if current.row_count() != items.len() {
        return model(items);
    }
    update(&current, |i, item| *item = items[i as usize].clone());
    current
}

fn display_title(details: &Details, found: &Mod, manager: &dyn ModManager) -> SharedString {
    if details.name.is_empty() {
        found.title(&manager.naming()).into()
    } else {
        details.name.as_str().into()
    }
}

fn picture(found: &Mod, icon: &str) -> Option<DynamicImage> {
    match icon {
        "" | CUSTOM_ICON => images::decode(&fs::read(found.path.as_ref()?.join(ICON_FILE)).ok()?),
        slug => images::decode(character(slug)?),
    }
}

fn original(found: &Mod, banner: bool) -> Option<DynamicImage> {
    let source = installer::source(found.path.as_ref()?)?;
    let url = if banner {
        source.banner
    } else {
        source.thumbnail
    };
    if url.is_empty() {
        return None;
    }
    api::picture(&url)
}

fn known(slug: &str) -> &str {
    if character(slug).is_some() { slug } else { "" }
}

fn importable(path: &Path) -> bool {
    path.is_dir()
        || path.extension().is_some_and(|kind| {
            IMPORTABLE
                .iter()
                .any(|known| kind.eq_ignore_ascii_case(known))
        })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn title(path: &Path) -> String {
    if path.is_dir() {
        file_name(path)
    } else {
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

fn source_label(w: &MainWindow, names: &[String]) -> SharedString {
    match names {
        [only] => only.into(),
        many => slint::format!(
            "{} {}",
            many.len(),
            w.global::<Strings>().get_mods_drop_files()
        ),
    }
}

fn slug_or_unknown(row: &ModRow) -> &str {
    if row.slug.is_empty() {
        UNCATEGORIZED
    } else {
        &row.slug
    }
}

fn guess(game: &str, text: &str) -> SharedString {
    let words = text
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), " ");
    let text = format!(" {words} ");
    let names = searchable_names(game);

    let earliest = |pattern: fn(&str) -> String| {
        names
            .iter()
            .filter_map(|(name, slug)| Some((text.find(&pattern(name))?, *slug)))
            .min()
    };
    let whole_word = earliest(|name| format!(" {name} "));
    let anywhere = earliest(|name| name.to_string());

    match whole_word.or(anywhere) {
        Some((_, slug)) => slug.into(),
        None => SharedString::default(),
    }
}

fn searchable_names(game: &str) -> Vec<(String, &'static str)> {
    let mut names = Vec::new();
    for (id, slug, _) in CHARACTERS {
        if *id != game || HIDDEN.contains(slug) {
            continue;
        }
        names.push((slug.to_lowercase(), *slug));
        names.push((display_name(slug).to_lowercase(), *slug));
        for (alias, target) in ALIASES {
            if target == slug {
                names.push((alias.to_string(), *slug));
            }
        }
    }
    names
}

fn roster() -> Vec<(&'static str, String)> {
    let game = engine::active_id().unwrap_or_default();
    let mut people: Vec<_> = CHARACTERS
        .iter()
        .filter(|(id, slug, _)| *id == game && !HIDDEN.contains(slug))
        .map(|(_, slug, _)| (*slug, display_name(slug)))
        .collect();
    people.sort_by_key(|(_, name)| name.to_lowercase());
    people
}

fn character(slug: &str) -> Option<&'static [u8]> {
    let game = engine::active_id()?;
    CHARACTERS
        .iter()
        .find(|(id, known, _)| *id == game && *known == slug)
        .map(|(_, _, bytes)| *bytes)
}

pub(super) fn character_named(name: &str) -> Option<&'static [u8]> {
    roster()
        .into_iter()
        .find(|(_, known)| known.eq_ignore_ascii_case(name))
        .and_then(|(slug, _)| character(slug))
}

fn portrait(slug: &str, size: f32) -> Image {
    IMAGES.with_borrow(|images| {
        images
            .get(&(slug.to_string(), size as i32))
            .cloned()
            .unwrap_or_default()
    })
}

fn cached(id: &str, width: f32, request: impl FnOnce()) -> Image {
    let key = (id.to_string(), width as i32);
    if let Some(image) = IMAGES.with_borrow(|images| images.get(&key).cloned()) {
        return image;
    }
    IMAGES.with_borrow_mut(|images| images.insert(key, Image::default()));
    request();
    Image::default()
}

fn display_name(slug: &str) -> String {
    if let Some((_, renamed)) = RENAMED.iter().find(|(from, _)| *from == slug) {
        return (*renamed).to_string();
    }
    let mut out = String::new();
    for c in slug.chars() {
        if c.is_uppercase() && out.ends_with(char::is_lowercase) {
            out.push(' ');
        }
        if out.is_empty() {
            out.extend(c.to_uppercase())
        } else {
            out.push(c)
        }
    }
    out
}

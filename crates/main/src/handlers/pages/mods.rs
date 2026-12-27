use crate::library::images;
use crate::{Files, Icons, MainWindow, MenuOption, ModCharacter, ModDetail, ModGroup, ModIcon, ModIconSource, ModPick, ModProfile, ModRow, ModStatus, Mods, Strings};
use image::DynamicImage;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

include!(concat!(env!("OUT_DIR"), "/characters.rs"));

const OPTION: f32 = 20.0;
const BADGE: f32 = 22.0;
const PICK: f32 = 28.0;
const PORTRAIT: f32 = 32.0;
const CHIP: f32 = 40.0;
const FACE: f32 = 54.0;
const CARD: (f32, f32) = (220.0, 242.0);
const THUMB: (f32, f32) = (112.0, 63.0);
const PREVIEW: (f32, f32) = (240.0, 135.0);
const COVER: (f32, f32) = (400.0, 225.0);
const BANNER: (f32, f32) = (1280.0, 400.0);

const ALL: &str = "*";
const UNCATEGORIZED: &str = "?";
const HIDDEN: &[&str] = &["default", "zero"];
const RENAMED: &[(&str, &str)] = &[("mc", "Zero")];
const IMPORTABLE: &[&str] = &["zip", "7z", "rar", "pak", "utoc", "ucas", "auprofile"];

// absolute slop -d

#[derive(Clone, Default)]
struct Picture {
    source: ModIconSource,
    name: SharedString,
    image: Option<Rc<DynamicImage>>,
}

#[derive(Clone, Default)]
struct Extra {
    detail: ModDetail,
    original: Option<Rc<DynamicImage>>,
    picture: Picture,
}

#[derive(Clone, Default)]
struct Profile {
    name: SharedString,
    description: SharedString,
    created: SharedString,
    used: SharedString,
    enabled: HashSet<i32>,
}

#[derive(Default)]
struct Profiles {
    active: usize,
    list: Vec<Profile>,
}

thread_local! {
    static GAME: RefCell<String> = const { RefCell::new(String::new()) };
    static EXTRAS: RefCell<HashMap<i32, Extra>> = RefCell::default();
    static PROFILES: RefCell<Profiles> = RefCell::default();
    static DRAFT: RefCell<Picture> = RefCell::default();
    static HELD: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static DROPPED: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

macro_rules! handler {
    ($w:ident, || $body:expr) => { handler!($w, | | $body) };
    ($w:ident, |$($arg:ident),*| $body:expr) => {{
        let weak = $w.as_weak();
        move |$($arg),*| {
            if let Some(window) = weak.upgrade() {
                let $w = &window;
                $body
            }
        }
    }};
}

// [PUBLIC]
pub fn register(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_refresh(handler!(w, || load(w)));
    mods.on_enter(handler!(w, |scope| enter(w, &scope)));
    mods.on_filter(handler!(w, || recount(w)));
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
}

pub fn rescale(w: &MainWindow) {
    if GAME.with_borrow(String::is_empty) {
        return;
    }
    draw(w);
    recount(w);
    sort_characters(w);
    draw_banner(w);
    show_detail(w);
}

pub fn hover(w: &MainWindow, path: Option<&Path>) {
    let mods = w.global::<Mods>();
    let names: Vec<String> = HELD.with_borrow_mut(|held| {
        match path {
            Some(path) => held.push(path.to_path_buf()),
            None => held.clear(),
        }
        held.iter().filter(|path| importable(path)).map(|path| file_name(path)).collect()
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

// [PRIVATE]
fn accept_dropped(w: &MainWindow) {
    let paths: Vec<String> = DROPPED.take().iter().filter(|path| importable(path)).map(|path| path.display().to_string()).collect();
    hover(w, None);
    let mods = w.global::<Mods>();
    if paths.is_empty() || !mods.get_droppable() {
        return;
    }
    mods.set_as_profile(paths[0].to_lowercase().ends_with(".auprofile"));
    let files = w.global::<Files>();
    files.set_picked_owner(mods.get_importer());
    files.set_picked_path(paths.join("\n").into());
    files.set_picks(files.get_picks() + 1);
}

fn bind_rows(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_select(handler!(w, |index, on| edit_rows(w, |i, row| if i == index { row.selected = on })));
    mods.on_toggle(handler!(w, |index, on| edit_rows(w, |i, row| if i == index { row.enabled = on })));
    mods.on_set_note(handler!(w, |index, text| edit_rows(w, |i, row| if i == index { row.note = text.clone() })));
    mods.on_rename(handler!(w, |index, name| edit_rows(w, |i, row| if i == index && !name.trim().is_empty() { row.name = name.trim().into() })));

    mods.on_select_shown(handler!(w, || edit_rows(w, |_, row| row.selected |= row.shown)));
    mods.on_clear_selection(handler!(w, || edit_rows(w, |_, row| row.selected = false)));
    mods.on_enable_selected(handler!(w, || edit_rows(w, |_, row| row.enabled |= row.selected)));
    mods.on_disable_selected(handler!(w, || edit_rows(w, |_, row| row.enabled &= !row.selected)));
    mods.on_enable_all(handler!(w, || edit_rows(w, |_, row| row.enabled |= row.shown)));
    mods.on_disable_all(handler!(w, || edit_rows(w, |_, row| row.enabled &= !row.shown)));

    mods.on_move_to(handler!(w, |index, group| edit_rows(w, |i, row| if targeted(index, i, row) {
        row.group = group;
        row.selected = false;
    })));
    mods.on_assign(handler!(w, |index, slug| assign(w, index, &slug)));
    mods.on_place(handler!(w, |index, target, after| place(w, index, target as usize, after)));
    mods.on_delete(handler!(w, |index| remove(w, |i, _| i == index)));
    mods.on_delete_selected(handler!(w, || remove(w, |_, row| row.selected)));
}

fn bind_groups(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_toggle_group(handler!(w, |group, on| edit_rows(w, |_, row| if row.shown && row.group == group { row.enabled = on })));
    mods.on_select_group(handler!(w, |group, on| edit_rows(w, |_, row| if row.shown && row.group == group { row.selected = on })));
    mods.on_collapse_group(handler!(w, |index| edit_groups(w, |i, group| group.collapsed ^= i == index)));
    mods.on_collapse_all(handler!(w, || edit_groups(w, |_, group| group.collapsed = true)));
    mods.on_expand_all(handler!(w, || edit_groups(w, |_, group| group.collapsed = false)));
    mods.on_rename_group(handler!(w, |index, name| edit_groups(w, |i, group| if i == index && !name.trim().is_empty() { group.name = name.trim().into() })));
    mods.on_ungroup(handler!(w, |group| dissolve(w, group)));
    mods.on_delete_group(handler!(w, |group| {
        remove(w, |_, row| row.group == group);
        dissolve(w, group);
    }));

    mods.on_create_group(handler!(w, |name, moving, index| {
        if name.trim().is_empty() {
            return;
        }
        let mods = w.global::<Mods>();
        let mut groups: Vec<ModGroup> = mods.get_groups().iter().collect();
        groups.push(ModGroup { name: name.trim().into(), empty: true, ..Default::default() });
        let created = groups.len() as i32 - 1;
        mods.set_groups(model(groups));
        if moving { mods.invoke_move_to(index, created) } else { recount(w) }
    }));

    mods.on_matches(|name, query| matches(&name, &query));
    mods.on_begin_adding(handler!(w, || {
        let mods = w.global::<Mods>();
        mods.set_add_checks(checks(mods.get_rows().row_count()));
    }));
    mods.on_add_to_group(handler!(w, |group| {
        let picked = w.global::<Mods>().get_add_checks();
        edit_rows(w, |i, row| if picked.row_data(i as usize) == Some(true) { row.group = group });
    }));
}

fn bind_details(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_open(handler!(w, |index| {
        let mods = w.global::<Mods>();
        mods.set_viewer_tab(0);
        mods.set_viewing(index);
        draw_banner(w);
        show_detail(w);
    }));
    mods.on_set_character(handler!(w, |index, pick| {
        let slug = roster().get((pick - 1) as usize).map_or(UNCATEGORIZED, |(slug, _)| *slug);
        assign(w, index, slug);
    }));
    mods.on_toggle_file(handler!(w, |file, on| {
        update(&w.global::<Mods>().get_detail().files, |i, entry| if i == file { entry.enabled = on });
        show_detail(w);
    }));
    mods.on_add_tag(handler!(w, |index, text| edit_tags(w, index, |detail, tags| {
        let tag = text.trim();
        if !tag.is_empty() && !detail.tags.iter().chain(tags.iter().cloned()).any(|known| same(&known, tag)) {
            tags.push(tag.into());
        }
    })));
    mods.on_remove_tag(handler!(w, |index, tag| edit_tags(w, index, |_, tags| if (tag as usize) < tags.len() {
        tags.remove(tag as usize);
    })));
}

fn bind_icon(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_begin_icon(handler!(w, |index| {
        let mods = w.global::<Mods>();
        mods.set_icon_people(model(mods.get_characters().iter().filter(|who| who.slug != UNCATEGORIZED).collect()));
        mods.set_icon(ModIcon { index, ..Default::default() });
        draft(w, extra(w, index).picture);
    }));
    mods.on_icon_original(handler!(w, || {
        let original = extra(w, w.global::<Mods>().get_icon().index).original;
        draft(w, Picture { image: original, ..Default::default() });
    }));
    mods.on_icon_from_character(handler!(w, |slug| {
        let image = character(&slug).and_then(images::decode).map(Rc::new);
        draft(w, Picture { source: ModIconSource::Character, name: slug, image });
    }));
    mods.on_icon_from_file(handler!(w, |path| {
        match std::fs::read(path.as_str()).ok().and_then(|bytes| images::decode(&bytes)) {
            Some(image) => draft(w, Picture { source: ModIconSource::Custom, name: path, image: Some(Rc::new(image)) }),
            None => {
                let mods = w.global::<Mods>();
                mods.set_icon(ModIcon { failed: true, ..mods.get_icon() });
            }
        }
    }));
    mods.on_save_icon(handler!(w, || {
        let index = w.global::<Mods>().get_icon().index;
        edit_extra(w, index, |extra| extra.picture = DRAFT.take());
        let scale = w.window().scale_factor();
        edit_rows(w, |i, row| if i == index { draw_row(row, scale) });
        draw_banner(w);
    }));
}

fn bind_profiles(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_use_profile(handler!(w, |index| edit_profiles(w, |profiles| {
        profiles.active = index as usize;
        profiles.list[profiles.active].used = now();
    })));
    mods.on_create_profile(handler!(w, |name, description, copy| edit_profiles(w, |profiles| {
        let enabled = if copy { profiles.list[profiles.active].enabled.clone() } else { HashSet::new() };
        let name = profiles.unique(None, &name);
        profiles.list.push(Profile { name, description, created: now(), used: now(), enabled });
        profiles.active = profiles.list.len() - 1;
    })));
    mods.on_edit_profile(handler!(w, |index, name, description| edit_profiles(w, |profiles| {
        let name = profiles.unique(Some(index as usize), &name);
        let profile = &mut profiles.list[index as usize];
        profile.name = name;
        profile.description = description;
    })));
    mods.on_duplicate_profile(handler!(w, |index| edit_profiles(w, |profiles| {
        let index = index as usize;
        let source = profiles.list[index].clone();
        let name = profiles.unique(None, &format!("{} {}", source.name, w.global::<Strings>().get_mods_profile_suffix()));
        profiles.list.insert(index + 1, Profile { name, created: now(), used: SharedString::default(), ..source });
        profiles.active += (profiles.active > index) as usize;
    })));
    mods.on_delete_profile(handler!(w, |index| edit_profiles(w, |profiles| {
        let index = index as usize;
        if profiles.list.len() < 2 {
            return;
        }
        profiles.list.remove(index);
        if index == profiles.active {
            profiles.active = 0;
            profiles.list[0].used = now();
        } else if index < profiles.active {
            profiles.active -= 1;
        }
    })));
}

fn bind_transfer(w: &MainWindow) {
    let mods = w.global::<Mods>();
    mods.on_begin_import(handler!(w, |paths, profile| begin_import(w, &paths, profile)));
    mods.on_begin_export(handler!(w, |index| {
        let (name, enabled) = PROFILES.with_borrow(|profiles| {
            let profile = &profiles.list[index as usize];
            (profile.name.clone(), profile.enabled.clone())
        });
        let scale = w.window().scale_factor();
        let picks: Vec<ModPick> = w.global::<Mods>().get_rows().iter().filter(|row| enabled.contains(&row.id)).map(|row| {
            let detail = EXTRAS.with_borrow(|extras| extras.get(&row.id).map(|extra| extra.detail.clone())).unwrap_or_default();
            ModPick {
                name: row.name,
                face: portrait(&row.slug, PICK, scale),
                files: detail.files.row_count() as i32,
                size: detail.size,
                remote: detail.remote,
                installed: true,
                checked: true,
            }
        }).collect();
        show_bundle(w, picks, name, SharedString::default());
    }));
    mods.on_check_bundle(handler!(w, |index| check_bundle(w, |i, pick| pick.checked ^= i == index)));
    mods.on_check_all_bundle(handler!(w, |on| check_bundle(w, |_, pick| pick.checked = on)));
}

fn begin_import(w: &MainWindow, paths: &str, profile: bool) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let icons = w.global::<Icons>();
    let scale = w.window().scale_factor();
    let paths: Vec<&Path> = paths.lines().map(Path::new).collect();
    let rows: Vec<ModRow> = mods.get_rows().iter().collect();
    let picks: Vec<ModPick> = paths.iter().filter(|_| !profile).map(|path| {
        let name = title(path);
        let owned = rows.iter().find(|row| same(&row.name, &name));
        let slug = owned.map_or_else(|| guess(&name), |row| row.slug.clone());
        ModPick {
            name: name.into(),
            face: portrait(&slug, PICK, scale),
            size: std::fs::metadata(path).ok().filter(|meta| meta.is_file()).map_or(0.0, |meta| meta.len() as f32 / 1_048_576.0),
            installed: owned.is_some(),
            checked: true,
            ..Default::default()
        }
    }).collect();

    let name = paths.first().map(|path| title(path)).unwrap_or_default();
    let option = |text: SharedString| MenuOption { text, icon: icons.get_modmanager_group(), ..Default::default() };
    let mut groups = vec![
        MenuOption { text: strings.get_mods_no_group(), icon: icons.get_close(), ..Default::default() },
        option(slint::format!("{} \"{name}\"", strings.get_mods_import_new_group())),
    ];
    groups.extend(mods.get_groups().iter().map(|group| option(group.name)));
    mods.set_bundle_groups(model(groups));

    let names: Vec<String> = paths.iter().map(|path| file_name(path)).collect();
    show_bundle(w, picks, name.into(), source_label(w, &names));
}

fn show_bundle(w: &MainWindow, picks: Vec<ModPick>, name: SharedString, source: SharedString) {
    let mods = w.global::<Mods>();
    mods.set_bundle(model(picks));
    mods.set_bundle_name(name);
    mods.set_bundle_source(source);
    check_bundle(w, |_, _| ());
}

fn check_bundle(w: &MainWindow, change: impl FnMut(i32, &mut ModPick)) {
    let mods = w.global::<Mods>();
    update(&mods.get_bundle(), change);
    let checked: Vec<ModPick> = mods.get_bundle().iter().filter(|pick| pick.checked).collect();
    mods.set_bundle_count(checked.len() as i32);
    mods.set_bundle_installed(checked.iter().filter(|pick| pick.installed).count() as i32);
    mods.set_bundle_size(checked.iter().map(|pick| pick.size).sum());
    mods.set_bundle_local_size(checked.iter().filter(|pick| !pick.remote).map(|pick| pick.size).sum());
}

fn load(w: &MainWindow) {
    let game = engine::active_id().unwrap_or_default();
    if GAME.with_borrow(|loaded| loaded == game) {
        return;
    }
    GAME.set(game.to_string());

    let mods = w.global::<Mods>();
    EXTRAS.take();
    PROFILES.set(Profiles {
        active: 0,
        list: vec![Profile { name: w.global::<Strings>().get_mods_profile_default(), created: now(), used: now(), ..Default::default() }],
    });
    mods.set_viewing(-1);
    mods.set_scope(SharedString::default());
    mods.set_groups(model(Vec::new()));
    mods.set_rows(model(Vec::new()));
    mods.set_character_checks(checks(roster().len()));
    draw(w);
    recount(w);
    sort_characters(w);
}

fn enter(w: &MainWindow, scope: &str) {
    let mods = w.global::<Mods>();
    mods.set_scope(scope.into());
    if scope.is_empty() {
        recount(w);
        sort_characters(w);
        return;
    }
    mods.set_query(SharedString::default());
    mods.set_tab(0);
    mods.set_everything(scope == ALL);
    mods.set_scope_name(if scope == ALL {
        w.global::<Strings>().get_mods_all_mods()
    } else {
        mods.get_characters().iter().find(|who| who.slug == scope).map(|who| who.name).unwrap_or_default()
    });
    edit_rows(w, |_, row| row.selected = false);
}

fn draw(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let scale = w.window().scale_factor();
    let mut options = Vec::new();
    let mut cards = Vec::new();
    for (slug, name) in roster() {
        let Some(source) = character(slug).and_then(images::decode) else { continue };
        let square = |size: f32| images::resize(&source, size, size, scale);
        options.push(MenuOption { text: name.as_str().into(), icon: square(OPTION), picture: true, ..Default::default() });
        cards.push(ModCharacter { slug: slug.into(), name: name.into(), art: images::resize(&source, CARD.0, CARD.1, scale), face: square(FACE), chip: square(CHIP), ..Default::default() });
    }
    cards.push(ModCharacter { slug: UNCATEGORIZED.into(), name: strings.get_mods_uncategorized(), ..Default::default() });
    mods.set_characters(model(cards));
    mods.set_character_options(model(options.clone()));
    options.insert(0, MenuOption { text: strings.get_mods_not_set(), icon: w.global::<Icons>().get_shared_unknown(), ..Default::default() });
    mods.set_character_picks(model(options));
    update(&mods.get_rows(), |_, row| draw_row(row, scale));
}

fn draw_row(row: &mut ModRow, scale: f32) {
    let picture = EXTRAS.with_borrow(|extras| extras.get(&row.id).and_then(|extra| extra.picture.image.clone()));
    let sized = |size: (f32, f32)| picture.as_ref().map(|image| images::frame(image, size.0, size.1, scale)).unwrap_or_default();
    row.thumb = sized(THUMB);
    row.cover = sized(COVER);
    row.character = portrait(&row.slug, BADGE, scale);
}

fn draw_banner(w: &MainWindow) {
    let mods = w.global::<Mods>();
    if mods.get_viewing() < 0 {
        return;
    }
    let extra = extra(w, mods.get_viewing());
    let image = if extra.picture.source == ModIconSource::Custom { extra.picture.image } else { extra.original };
    mods.set_banner(image.map(|image| images::frame(&image, BANNER.0, BANNER.1, w.window().scale_factor())).unwrap_or_default());
}

fn show_detail(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let index = mods.get_viewing();
    let Some(row) = mods.get_rows().row_data(index as usize) else { return };
    let mut detail = extra(w, index).detail;
    let found = roster().into_iter().enumerate().find(|(_, (slug, _))| row.slug == *slug);
    detail.index = index;
    detail.files_enabled = detail.files.iter().filter(|file| file.enabled).count() as i32;
    detail.character = portrait(&row.slug, PORTRAIT, w.window().scale_factor());
    (detail.character_pick, detail.character_name) = match found {
        Some((i, (_, name))) => (i as i32 + 1, name.into()),
        None => (0, w.global::<Strings>().get_mods_not_set()),
    };
    mods.set_detail(detail);
}

fn draft(w: &MainWindow, picture: Picture) {
    let mods = w.global::<Mods>();
    let index = mods.get_icon().index;
    let Extra { original, picture: saved, .. } = extra(w, index);
    mods.set_icon(ModIcon {
        index,
        source: picture.source,
        slug: if picture.source == ModIconSource::Character { picture.name.clone() } else { SharedString::default() },
        label: match picture.source {
            ModIconSource::Original => SharedString::default(),
            ModIconSource::Custom => file_name(Path::new(picture.name.as_str())).into(),
            ModIconSource::Character => display_name(&picture.name).into(),
        },
        preview: picture.image.as_ref().map(|image| images::frame(image, PREVIEW.0, PREVIEW.1, w.window().scale_factor())).unwrap_or_default(),
        has_original: original.is_some(),
        failed: false,
        changed: (picture.source, &picture.name) != (saved.source, &saved.name),
    });
    DRAFT.set(picture);
}

fn assign(w: &MainWindow, index: i32, slug: &str) {
    let face = portrait(slug, BADGE, w.window().scale_factor());
    let slug = if slug == UNCATEGORIZED { "" } else { slug };
    edit_rows(w, |i, row| if targeted(index, i, row) {
        row.slug = slug.into();
        row.character = face.clone();
        row.selected = false;
    });
    show_detail(w);
}

fn place(w: &MainWindow, index: i32, target: usize, after: bool) {
    let model = w.global::<Mods>().get_rows();
    let Some(landing) = model.row_data(target) else { return };
    let (mut moved, mut rows): (Vec<_>, Vec<_>) = model.iter().enumerate().partition(|(i, row)| targeted(index, *i as i32, row));
    let Some(at) = rows.iter().position(|(i, _)| *i == target) else { return };
    for (_, row) in &mut moved {
        row.group = landing.group;
        row.selected = false;
    }
    let at = at + after as usize;
    rows.splice(at..at, moved);
    edit_rows(w, |i, row| *row = rows[i as usize].1.clone());
}

fn remove(w: &MainWindow, doomed: impl Fn(i32, &ModRow) -> bool) {
    let mods = w.global::<Mods>();
    let (gone, kept): (Vec<_>, Vec<_>) = mods.get_rows().iter().enumerate().partition(|(i, row)| doomed(*i as i32, row));
    EXTRAS.with_borrow_mut(|extras| gone.iter().for_each(|(_, row)| {
        extras.remove(&row.id);
    }));
    mods.set_viewing(-1);
    mods.set_rows(model(kept.into_iter().map(|(_, row)| row).collect()));
    recount(w);
}

fn dissolve(w: &MainWindow, group: i32) {
    let mods = w.global::<Mods>();
    mods.set_groups(model(mods.get_groups().iter().enumerate().filter(|(i, _)| *i as i32 != group).map(|(_, group)| group).collect()));
    edit_rows(w, |_, row| if row.group == group {
        row.group = -1;
    } else if row.group > group {
        row.group -= 1;
    });
}

fn edit_rows(w: &MainWindow, change: impl FnMut(i32, &mut ModRow)) {
    update(&w.global::<Mods>().get_rows(), change);
    recount(w);
}

fn edit_groups(w: &MainWindow, change: impl FnMut(i32, &mut ModGroup)) {
    update(&w.global::<Mods>().get_groups(), change);
}

fn edit_profiles(w: &MainWindow, change: impl FnOnce(&mut Profiles)) {
    let enabled = PROFILES.with_borrow_mut(|profiles| {
        change(profiles);
        profiles.list[profiles.active].enabled.clone()
    });
    edit_rows(w, |_, row| row.enabled = enabled.contains(&row.id));
}

fn edit_extra(w: &MainWindow, index: i32, change: impl FnOnce(&mut Extra)) {
    let Some(row) = w.global::<Mods>().get_rows().row_data(index as usize) else { return };
    EXTRAS.with_borrow_mut(|extras| change(extras.entry(row.id).or_default()));
}

fn edit_tags(w: &MainWindow, index: i32, change: impl FnOnce(&ModDetail, &mut Vec<SharedString>)) {
    edit_extra(w, index, |extra| {
        let mut tags = extra.detail.own_tags.iter().collect();
        change(&extra.detail, &mut tags);
        extra.detail.own_tags = model(tags);
    });
    show_detail(w);
}

fn extra(w: &MainWindow, index: i32) -> Extra {
    let id = w.global::<Mods>().get_rows().row_data(index as usize).map(|row| row.id);
    id.and_then(|id| EXTRAS.with_borrow(|extras| extras.get(&id).cloned())).unwrap_or_default()
}

fn targeted(index: i32, i: i32, row: &ModRow) -> bool {
    i == index || (index < 0 && row.selected)
}

fn recount(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let (scope, query, tab) = (mods.get_scope(), mods.get_query(), mods.get_tab());
    let listed = |row: &ModRow| scope == ALL || scope == slug_or_unknown(row);
    let mut slots = HashMap::new();
    update(&mods.get_rows(), |_, row| {
        if !scope.is_empty() {
            let in_tab = match tab {
                1 => row.enabled,
                2 => !row.enabled,
                3 => row.status == ModStatus::Update,
                _ => true,
            };
            row.shown = listed(row) && in_tab && matches(&format!("{} {}", row.name, row.author), &query);
            row.selected &= row.shown;
        }
        let slot = slots.entry(row.group).or_insert(0);
        row.slot = *slot;
        *slot += row.shown as i32;
    });

    let all: Vec<ModRow> = mods.get_rows().iter().collect();
    mods.set_total(all.len() as i32);
    update(&mods.get_characters(), |_, who| {
        let owned = || all.iter().filter(|row| who.slug == slug_or_unknown(row));
        let (count, updates) = (owned().count(), owned().filter(|row| row.status == ModStatus::Update).count());
        who.count = count as i32;
        who.updates = updates as i32;
    });
    show_profiles(w, &all);
    if scope.is_empty() {
        return;
    }

    let tally = |test: &dyn Fn(&ModRow) -> bool| all.iter().filter(|row| listed(row) && test(row)).count() as i32;
    mods.set_count_all(tally(&|_| true));
    mods.set_count_enabled(tally(&|row| row.enabled));
    mods.set_count_disabled(tally(&|row| !row.enabled));
    mods.set_count_updates(tally(&|row| row.status == ModStatus::Update));

    let count = |test: &dyn Fn(&ModRow) -> bool| all.iter().filter(|row| row.shown && test(row)).count() as i32;
    mods.set_shown(count(&|_| true));
    mods.set_selected(count(&|row| row.selected));
    mods.set_selected_grouped(count(&|row| row.selected && row.group >= 0));
    mods.set_ungrouped(count(&|row| row.group < 0));

    edit_groups(w, |i, group| {
        group.count = count(&|row| row.group == i);
        group.enabled_count = count(&|row| row.group == i && row.enabled);
        group.selected_count = count(&|row| row.group == i && row.selected);
        group.empty = !all.iter().any(|row| row.group == i);
    });
}

fn show_profiles(w: &MainWindow, rows: &[ModRow]) {
    let mods = w.global::<Mods>();
    let strings = w.global::<Strings>();
    let icons = w.global::<Icons>();
    let (active, shown) = PROFILES.with_borrow_mut(|profiles| {
        if let Some(profile) = profiles.list.get_mut(profiles.active) {
            profile.enabled = rows.iter().filter(|row| row.enabled).map(|row| row.id).collect();
        }
        let shown: Vec<ModProfile> = profiles.list.iter().map(|profile| {
            let names: Vec<SharedString> = rows.iter().filter(|row| profile.enabled.contains(&row.id)).map(|row| row.name.clone()).collect();
            ModProfile {
                name: profile.name.clone(),
                description: profile.description.clone(),
                created: profile.created.clone(),
                used: profile.used.clone(),
                count: names.len() as i32,
                mods: model(names),
            }
        }).collect();
        (profiles.active, shown)
    });

    let mut options: Vec<MenuOption> = shown.iter().map(|profile| {
        let label = if profile.count == 1 { strings.get_mods_mod_enabled_one() } else { strings.get_mods_mods_enabled_many() };
        MenuOption { text: profile.name.clone(), details: slint::format!("{} {label}", profile.count), icon: icons.get_settings_people(), ..Default::default() }
    }).collect();
    options.push(MenuOption { text: strings.get_mods_profile_new(), icon: icons.get_shared_file_add(), ..Default::default() });
    options.push(MenuOption { text: strings.get_mods_profile_manage(), icon: icons.get_shared_edit(), ..Default::default() });
    mods.set_profile_options(model(options));

    let current = mods.get_profiles();
    if current.row_count() == shown.len() {
        update(&current, |i, profile| *profile = shown[i as usize].clone());
    } else {
        mods.set_profiles(model(shown));
    }
    mods.set_profile(active as i32);
}

fn sort_characters(w: &MainWindow) {
    let mods = w.global::<Mods>();
    let mut cards: Vec<ModCharacter> = mods.get_characters().iter().collect();
    cards.sort_by_key(|who| (who.slug == UNCATEGORIZED, who.count == 0, who.name.to_lowercase()));
    mods.set_characters(model(cards));
}

impl Profiles {
    fn unique(&self, own: Option<usize>, name: &str) -> SharedString {
        let name = name.trim();
        let free = |name: &str| !self.list.iter().enumerate().any(|(i, profile)| Some(i) != own && same(&profile.name, name));
        let numbered = (2..).map(|n| format!("{name} ({n})"));
        std::iter::once(name.to_string()).chain(numbered).find(|name| free(name)).unwrap_or_default().into()
    }
}

fn update<T: Clone + PartialEq + 'static>(items: &ModelRc<T>, mut change: impl FnMut(i32, &mut T)) {
    for i in 0..items.row_count() {
        let Some(before) = items.row_data(i) else { continue };
        let mut item = before.clone();
        change(i as i32, &mut item);
        if item != before {
            items.set_row_data(i, item);
        }
    }
}

fn model<T: Clone + 'static>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

fn checks(count: usize) -> ModelRc<bool> {
    model(vec![false; count])
}

fn now() -> SharedString {
    slint::format!("{}", jiff::ZonedDateTime::now().strftime("%-d %b %Y, %H:%M"))
}

fn matches(text: &str, query: &str) -> bool {
    text.to_lowercase().contains(&query.trim().to_lowercase())
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn importable(path: &Path) -> bool {
    path.is_dir() || path.extension().is_some_and(|kind| IMPORTABLE.iter().any(|known| kind.eq_ignore_ascii_case(known)))
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn title(path: &Path) -> String {
    if path.is_dir() { file_name(path) } else { path.file_stem().unwrap_or_default().to_string_lossy().into_owned() }
}

fn source_label(w: &MainWindow, names: &[String]) -> SharedString {
    match names {
        [only] => only.into(),
        many => slint::format!("{} {}", many.len(), w.global::<Strings>().get_mods_drop_files()),
    }
}

fn slug_or_unknown(row: &ModRow) -> &str {
    if row.slug.is_empty() { UNCATEGORIZED } else { &row.slug }
}

fn guess(text: &str) -> SharedString {
    let text = format!(" {} ", text.to_lowercase().replace(|c: char| !c.is_alphanumeric(), " "));
    roster().into_iter().find(|(_, name)| text.contains(&format!(" {} ", name.to_lowercase()))).map(|(slug, _)| slug.into()).unwrap_or_default()
}

fn roster() -> Vec<(&'static str, String)> {
    let game = engine::active_id().unwrap_or_default();
    let mut people: Vec<_> = CHARACTERS.iter().filter(|(id, slug, _)| *id == game && !HIDDEN.contains(slug)).map(|(_, slug, _)| (*slug, display_name(slug))).collect();
    people.sort_by_key(|(_, name)| name.to_lowercase());
    people
}

fn character(slug: &str) -> Option<&'static [u8]> {
    let game = engine::active_id()?;
    CHARACTERS.iter().find(|(id, known, _)| *id == game && *known == slug).map(|(_, _, bytes)| *bytes)
}

fn portrait(slug: &str, size: f32, scale: f32) -> Image {
    character(slug).and_then(|bytes| images::fit(bytes, size, size, scale)).unwrap_or_default()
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
        if out.is_empty() { out.extend(c.to_uppercase()) } else { out.push(c) }
    }
    out
}

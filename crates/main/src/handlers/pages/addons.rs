use crate::{AddonDetail, AddonRow, Addons, MainWindow, MenuOption, Strings};
use log::*;
use sha2::{Digest, Sha256};
use shared::config::{self, File, key};
use shared::downloads;
use slint::{ComponentHandle, Image, ModelRc, VecModel, Weak};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
const MANIFEST: &str = "auadd";

// NOTE: make sure to use the downloads.rs lib helper, do not handle downloads here

#[derive(Clone, Default)]
struct Addon {
    folder: String,
    name: String,
    author: String,
    version: String,
    description: String,
    link: String,
    image: String,
    hosted: bool,
    variants: Vec<String>,
}

#[derive(Default)]
struct State {
    game: String,
    list: Vec<Addon>,
    selected: Option<usize>,
    query: String,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static BANNERS: RefCell<HashMap<String, Option<Image>>> = RefCell::new(HashMap::new());
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let addons = main_window.global::<Addons>();
    let weak = main_window.as_weak();
    addons.on_refresh(on(&weak, refresh));
    addons.on_reveal(on(&weak, reveal));
    addons.on_open_link(on(&weak, open_link));
    let w = weak.clone();
    addons.on_select(move |index| {
        if let (Some(w), Ok(index)) = (w.upgrade(), usize::try_from(index)) {
            STATE.with_borrow_mut(|state| {
                state.selected = Some(index).filter(|index| *index < state.list.len())
            });
            show(&w);
        }
    });
    let w = weak.clone();
    addons.on_toggle(move |index| {
        if let (Some(w), Ok(index)) = (w.upgrade(), usize::try_from(index)) {
            toggle(&w, index);
        }
    });
    let w = weak.clone();
    addons.on_search(move |query| {
        if let Some(w) = w.upgrade() {
            STATE.with_borrow_mut(|state| state.query = query.to_lowercase());
            rows(&w);
        }
    });
    let w = weak.clone();
    addons.on_pick_variant(move |index| {
        if let (Some(w), Ok(index)) = (w.upgrade(), usize::try_from(index)) {
            pick_variant(&w, index);
        }
    });
}

pub fn refresh(main_window: &MainWindow) {
    let Some(engine) = engine::active() else {
        return;
    };
    let game = engine.id().to_string();
    let list = catalog(&engine.bin_dir().join("Addons"));
    STATE.with_borrow_mut(|state| {
        let keep = (state.game == game)
            .then(|| {
                state
                    .selected
                    .and_then(|index| state.list.get(index))
                    .map(|addon| addon.folder.clone())
            })
            .flatten();
        state.selected = keep
            .and_then(|folder| list.iter().position(|addon| addon.folder == folder))
            .or((!list.is_empty()).then_some(0));
        state.game = game;
        state.list = list;
    });
    let images: Vec<String> =
        STATE.with_borrow(|state| state.list.iter().map(|addon| addon.image.clone()).collect());
    for image in images {
        load_banner(main_window, &image);
    }
    rows(main_window);
    show(main_window);
}

pub fn addons_dir(game: &str) -> PathBuf {
    File::game(game).path().with_file_name("addons")
}

// [PRIVATE]
fn catalog(dir: &Path) -> Vec<Addon> {
    let mut list: Vec<Addon> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter_map(|folder| {
            let manifest = fs::read_dir(&folder)
                .ok()?
                .flatten()
                .map(|entry| entry.path())
                .find(|path| {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(MANIFEST))
                })?;
            let text = fs::read_to_string(&manifest)
                .map_err(|e| warn!("could not read {}: {e}", manifest.display()))
                .ok()?;
            Some(parse(
                folder.file_name()?.to_string_lossy().into_owned(),
                &text,
            ))
        })
        .filter(|addon| !addon.name.is_empty())
        .collect();
    list.sort_by_key(|addon| addon.name.to_lowercase());
    list
}

fn parse(folder: String, text: &str) -> Addon {
    let mut addon = Addon {
        folder,
        ..Default::default()
    };
    for line in text.lines() {
        let Some((field, value)) = line.split_once('|') else {
            continue;
        };
        let value = value.trim().to_string();
        match field.trim() {
            "NAME" => addon.name = value,
            "AUTHOR" => addon.author = value,
            "VERSION" => addon.version = value,
            "DESCRIPTION" => addon.description = value,
            "LINK" => addon.link = value,
            "IMAGE" => addon.image = value,
            "FILE" => addon.hosted = true,
            "VARIANT" => {
                addon.hosted = true;
                let label = value
                    .split_once('|')
                    .map_or(value.as_str(), |(label, _)| label)
                    .trim()
                    .to_string();
                if !addon.variants.contains(&label) {
                    addon.variants.push(label);
                }
            }
            _ => {}
        }
    }
    addon
}

fn installed(game: &str) -> BTreeMap<String, String> {
    config::get(&File::game(game), key::ADDONS_INSTALLED).unwrap_or_default()
}

fn disabled(game: &str) -> Vec<String> {
    config::get(&File::game(game), key::ADDONS_DISABLED).unwrap_or_default()
}

fn variant(game: &str, addon: &Addon) -> usize {
    let chosen: BTreeMap<String, String> =
        config::get(&File::game(game), key::ADDONS_VARIANTS).unwrap_or_default();
    chosen
        .get(&addon.folder)
        .and_then(|label| addon.variants.iter().position(|name| name == label))
        .unwrap_or(0)
}

fn has_update(addon: &Addon, installed: &BTreeMap<String, String>) -> bool {
    installed
        .get(&addon.folder)
        .is_some_and(|version| *version != addon.version)
}

fn rows(main_window: &MainWindow) {
    let model: Vec<AddonRow> = STATE.with_borrow(|state| {
        let installed = installed(&state.game);
        let disabled = disabled(&state.game);
        state
            .list
            .iter()
            .map(|addon| {
                let thumb =
                    BANNERS.with_borrow(|banners| banners.get(&addon.image).cloned().flatten());
                AddonRow {
                    name: addon.name.as_str().into(),
                    has_thumb: thumb.is_some(),
                    thumb: thumb.unwrap_or_default(),
                    author: addon.author.as_str().into(),
                    installed: installed.contains_key(&addon.folder),
                    enabled: !disabled.contains(&addon.folder),
                    update: has_update(addon, &installed),
                    shown: state.query.is_empty()
                        || addon.name.to_lowercase().contains(&state.query)
                        || addon.author.to_lowercase().contains(&state.query),
                }
            })
            .collect()
    });
    main_window
        .global::<Addons>()
        .set_rows(ModelRc::from(std::rc::Rc::new(VecModel::from(model))));
}

fn show(main_window: &MainWindow) {
    let addons = main_window.global::<Addons>();
    let Some((game, addon)) = STATE
        .with_borrow(|state| Some((state.game.clone(), state.list.get(state.selected?)?.clone())))
    else {
        addons.set_selected(-1);
        return;
    };
    let strings = main_window.global::<Strings>();
    let index = STATE.with_borrow(|state| state.selected.unwrap_or_default());
    let installed = installed(&game);
    let update = has_update(&addon, &installed);
    let is_installed = installed.contains_key(&addon.folder);
    let status = if update {
        strings.get_addons_update().to_string()
    } else if is_installed {
        format!(
            "{} · {}",
            strings.get_addons_installed(),
            installed[&addon.folder]
        )
    } else {
        strings.get_addons_not_installed().to_string()
    };
    let size = is_installed.then(|| folder_size(&addons_dir(&game).join(&addon.folder)));
    let source = if addon.hosted {
        strings.get_addons_source_host()
    } else {
        strings.get_addons_source_gamebanana()
    };
    load_banner(main_window, &addon.image);
    let banner = BANNERS.with_borrow(|banners| banners.get(&addon.image).cloned().flatten());

    addons.set_selected(index as i32);
    addons.set_detail(AddonDetail {
        name: addon.name.as_str().into(),
        version: addon.version.as_str().into(),
        description: addon.description.as_str().into(),
        author: addon.author.as_str().into(),
        source,
        link: addon.link.as_str().into(),
        size: size.map(megabytes).unwrap_or_else(|| "—".into()).into(),
        status: status.into(),
        has_banner: banner.is_some(),
        banner: banner.unwrap_or_default(),
        installed: is_installed,
        update,
    });
    let variants: Vec<MenuOption> = addon
        .variants
        .iter()
        .map(|label| MenuOption {
            text: label.as_str().into(),
            ..Default::default()
        })
        .collect();
    addons.set_variants(ModelRc::from(std::rc::Rc::new(VecModel::from(variants))));
    addons.set_variant(variant(&game, &addon) as i32);
}

fn load_banner(main_window: &MainWindow, url: &str) {
    if url.is_empty() || BANNERS.with_borrow(|banners| banners.contains_key(url)) {
        return;
    }
    let path = banner_path(url);
    if path.exists() {
        let image = Image::load_from_path(&path)
            .map_err(|_| warn!("could not decode the addon banner {}", path.display()))
            .ok();
        BANNERS.with_borrow_mut(|banners| banners.insert(url.to_string(), image));
        return;
    }
    if !downloads::online() {
        return;
    }
    BANNERS.with_borrow_mut(|banners| banners.insert(url.to_string(), None));
    let weak = main_window.as_weak();
    let url = url.to_string();
    std::thread::spawn(move || {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let result = downloads::fetch(&url, &path, |_, _| {});
        let _ = slint::invoke_from_event_loop(move || {
            if let Err(e) = result {
                warn!("could not download the addon banner {url}: {e}");
                return;
            }
            BANNERS.with_borrow_mut(|banners| banners.remove(&url));
            if let Some(w) = weak.upgrade() {
                load_banner(&w, &url);
                rows(&w);
                show(&w);
            }
        });
    });
}

fn banner_path(url: &str) -> PathBuf {
    let hash = Sha256::digest(url.as_bytes());
    let name: String = hash
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let extension = Path::new(url.split('?').next().unwrap_or(url))
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "png".into());
    config::root()
        .join("Cache")
        .join("addons")
        .join(format!("{name}.{extension}"))
}

fn toggle(main_window: &MainWindow, index: usize) {
    let Some((game, folder)) = STATE
        .with_borrow(|state| Some((state.game.clone(), state.list.get(index)?.folder.clone())))
    else {
        return;
    };
    let mut off = disabled(&game);
    match off.iter().position(|item| *item == folder) {
        Some(position) => {
            off.remove(position);
        }
        None => off.push(folder),
    }
    config::set(&File::game(&game), key::ADDONS_DISABLED, off);
    rows(main_window);
}

fn pick_variant(main_window: &MainWindow, index: usize) {
    let Some((game, addon)) = STATE
        .with_borrow(|state| Some((state.game.clone(), state.list.get(state.selected?)?.clone())))
    else {
        return;
    };
    let Some(label) = addon.variants.get(index) else {
        return;
    };
    let mut chosen: BTreeMap<String, String> =
        config::get(&File::game(&game), key::ADDONS_VARIANTS).unwrap_or_default();
    chosen.insert(addon.folder.clone(), label.clone());
    config::set(&File::game(&game), key::ADDONS_VARIANTS, chosen);
    show(main_window);
}

fn reveal(_: &MainWindow) {
    let Some(dir) = STATE.with_borrow(|state| {
        Some(addons_dir(&state.game).join(&state.list.get(state.selected?)?.folder))
    }) else {
        return;
    };
    if let Err(e) = open::that_detached(&dir) {
        warn!("could not open {}: {e}", dir.display());
    }
}

fn open_link(_: &MainWindow) {
    let Some(link) = STATE.with_borrow(|state| Some(state.list.get(state.selected?)?.link.clone()))
    else {
        return;
    };
    if !link.is_empty() {
        let _ = open::that_detached(link);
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

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

fn on(weak: &Weak<MainWindow>, run: fn(&MainWindow)) -> impl Fn() + 'static {
    let weak = weak.clone();
    move || {
        if let Some(w) = weak.upgrade() {
            run(&w);
        }
    }
}

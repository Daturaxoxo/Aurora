use crate::handlers::{colors, pages::lua, toasts};
use crate::library::effects;
use crate::{
    Build, Confirm, ConfirmKind, Games, MainWindow, MenuOption, Preferences, Strings, Theme,
    ThemeChoice, ThemeColour, ThemeFeature, Themes, Toast, ToastKind, ToastStyle, Typography,
};
use anyhow::{Context, Result, ensure};
use log::*;
use shared::{
    config::{self, File, key},
    downloads,
};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, SharedPixelBuffer, SharedString, Timer,
    TimerMode, VecModel, Weak,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const BUILTIN: [(&str, &str); 5] = [
    (
        "aurora",
        include_str!("../../../frontend/assets/themes/aurora.autheme"),
    ),
    (
        "midnight",
        include_str!("../../../frontend/assets/themes/midnight.autheme"),
    ),
    (
        "dark",
        include_str!("../../../frontend/assets/themes/dark.autheme"),
    ),
    (
        "oled",
        include_str!("../../../frontend/assets/themes/oled.autheme"),
    ),
    (
        "light",
        include_str!("../../../frontend/assets/themes/light.autheme"),
    ),
];
const PICTURES: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

type Label = fn(&Strings) -> SharedString;
type Range = (f32, f32, f32, &'static str);

const SURFACES: [(&str, usize, Label); 12] = [
    ("background", 0, |s| s.get_theme_background_top()),
    ("background", 1, |s| s.get_theme_background_bottom()),
    ("surface", 0, |s| s.get_theme_surface()),
    ("backdrop", 0, |s| s.get_theme_backdrop()),
    ("overlay", 0, |s| s.get_theme_overlay_top()),
    ("overlay", 1, |s| s.get_theme_overlay_bottom()),
    ("border", 0, |s| s.get_theme_border_top()),
    ("border", 1, |s| s.get_theme_border_bottom()),
    ("window_border", 0, |s| s.get_theme_window_border()),
    ("banner_glow", 0, |s| s.get_theme_glow_left()),
    ("banner_glow", 1, |s| s.get_theme_glow_center()),
    ("banner_glow", 2, |s| s.get_theme_glow_right()),
];
const COLOURS: [(&str, usize, Label); 12] = [
    ("primary_text", 0, |s| s.get_theme_primary_text()),
    ("secondary_text", 0, |s| s.get_theme_secondary_text()),
    ("icon_colour", 0, |s| s.get_theme_icons()),
    ("accent", 0, |s| s.get_theme_accent()),
    ("accent_strong", 0, |s| s.get_theme_accent_strong()),
    ("danger", 0, |s| s.get_theme_danger()),
    ("warning", 0, |s| s.get_theme_warning()),
    ("success", 0, |s| s.get_theme_success()),
    ("favorite", 0, |s| s.get_theme_favorite()),
    ("overhaul", 0, |s| s.get_theme_overhaul()),
    ("adjustment", 0, |s| s.get_theme_adjustment()),
    ("shadow", 0, |s| s.get_theme_shadow()),
];

const FEATURES: [(&str, Label, Option<Range>); 14] = [
    ("macos_buttons", |s| s.get_settings_mac_buttons(), None),
    ("real_layout", |s| s.get_settings_mac_real_layout(), None),
    (
        "always_show_colours",
        |s| s.get_settings_mac_colours(),
        None,
    ),
    ("app_name", |s| s.get_settings_app_name(), None),
    ("app_version", |s| s.get_settings_app_version_title(), None),
    (
        "transparent_backgrounds",
        |s| s.get_settings_whole_window(),
        None,
    ),
    ("frosted_glass", |s| s.get_settings_frosted(), None),
    (
        "blur_strength",
        |s| s.get_settings_blur(),
        Some((0.0, 10.0, 1.0, "")),
    ),
    (
        "blur_background",
        |s| s.get_settings_blur_background(),
        None,
    ),
    (
        "background_blur_strength",
        |s| s.get_theme_background_blur(),
        Some((1.0, 10.0, 1.0, "")),
    ),
    ("animations", |s| s.get_settings_enable_animations(), None),
    (
        "animation_speed",
        |s| s.get_settings_animation_speed(),
        Some((0.5, 2.0, 0.1, "x")),
    ),
    ("button_sound", |s| s.get_settings_button_sound(), None),
    (
        "sound_volume",
        |s| s.get_settings_button_volume(),
        Some((0.0, 100.0, 1.0, "%")),
    ),
];

type Undo = Box<dyn Fn(&MainWindow)>;

#[derive(Default)]
struct Edit {
    id: String,
    base: String,
    pending: Option<String>,
}

thread_local! {
    static UNDO_TOAST: Cell<i32> = const { Cell::new(0) };
    static FOUND: RefCell<Vec<String>> = RefCell::new(scan());
    static ART: RefCell<HashMap<String, Image>> = RefCell::default();
    static EDIT: RefCell<Edit> = RefCell::default();
    static SAVE: Timer = Timer::default();
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    for name in ["metadata", "backgrounds", "fonts"] {
        if let Err(e) = std::fs::create_dir_all(folder(name)) {
            warn!("could not create the themes folder {name}: {e}");
        }
    }
    list(main_window);
    apply(main_window);

    let themes = main_window.global::<Themes>();
    macro_rules! on {
        ($target:ident.$event:ident, |$w:ident $(, $arg:ident)*| $body:expr) => {
            let weak = main_window.as_weak();
            $target.$event(move |$($arg),*| {
                if let Some($w) = &weak.upgrade() {
                    $body;
                }
            });
        };
    }
    on!(main_window.on_theme_changed, |w| apply(w));
    on!(themes.on_reload, |w| {
        flush();
        ART.take();
        list(w);
        apply(w);
        features(w, &current(w).1, true);
    });
    on!(themes.on_pick, |w, id, confirmed| pick(w, id, confirmed));
    on!(themes.on_show_page, |w, page| {
        let themes = w.global::<Themes>();
        themes.set_page(page);
        themes.set_colours(ModelRc::default());
        refresh(w);
    });
    on!(themes.on_set, |w, block, key, text| {
        let text = text.replace(['\n', '\r'], " ").replace("//", "/");
        edit(w, &block, &key, text.trim())
    });
    on!(themes.on_set_colour, |w, key, index, colour| set_colour(
        w, &key, index, colour
    ));
    on!(themes.on_set_art, |w, index| {
        if let Some(name) = art_names(w).get(index as usize) {
            edit(w, "theme", "image", name);
        }
    });
    on!(themes.on_set_background, |w, index| {
        let themes = w.global::<Themes>();
        let names = art_names(w);
        let own = names
            .get(index as usize)
            .filter(|_| index != themes.get_theme_background());
        w.global::<Preferences>()
            .set_background(own.map(SharedString::from).unwrap_or_default());
    });
    on!(themes.on_set_feature, |w, key, choice, number| {
        let names = choices(&key);
        let new = match choice {
            0 => String::new(),
            _ if names.is_empty() => ((number * 10.0).round() / 10.0).to_string(),
            _ => names[choice as usize - 1].clone(),
        };
        edit(w, "features", &key, &new)
    });
    on!(themes.on_copy, |w| copy(w)
        .unwrap_or_else(|e| failed(w, &e)));
    on!(themes.on_delete, |w| delete(w)
        .unwrap_or_else(|e| failed(w, &e)));
    on!(themes.on_export, |w| export(w));
    on!(themes.on_choose_art, |w| {
        choose(w, &PICTURES, store_art, |w, name| {
            edit(w, "theme", "image", &name)
        })
    });
    on!(themes.on_import, |w| choose(
        w,
        &["autheme", "zip"],
        import,
        |w, (names, missing)| {
            list(w);
            refresh(w);
            let strings = w.global::<Strings>();
            let (kind, text) = if missing.is_empty() {
                (
                    ToastKind::Success,
                    strings.get_theme_imported_text().to_string(),
                )
            } else {
                let text = strings.get_theme_missing_art();
                (
                    ToastKind::Warning,
                    text.replace("{name}", &missing.join(", ")),
                )
            };
            let title = strings
                .get_theme_imported()
                .replace("{name}", &names.join(", "));
            toasts::show(w, kind, ToastStyle::Card, &title, &text);
        }
    ));
    themes.on_open_folder(|| {
        if let Err(e) = open::that_detached(folder("")) {
            warn!("could not open the themes folder: {e}");
        }
    });
}

pub fn ids() -> Vec<String> {
    let mut ids = config::options(&File::Settings, key::THEME, None).unwrap_or_default();
    FOUND.with_borrow(|found| ids.extend(found.iter().map(|name| format!("user/{name}"))));
    ids
}

pub fn flush() {
    EDIT.with_borrow_mut(|edit| {
        if let Some(text) = edit.pending.take()
            && let Err(e) = std::fs::write(theme_path(&edit.id), text)
        {
            error!("could not save the theme {}: {e}", edit.id);
        }
    });
}

pub fn list(main_window: &MainWindow) {
    FOUND.with_borrow_mut(|found| {
        for name in scan() {
            if !found.iter().any(|old| old.eq_ignore_ascii_case(&name)) {
                found.push(name);
            }
        }
    });
    let ids = ids();
    let choice = |id: &str| {
        let file = &text(id)?;
        let shade = |key| read(file, key, 0);
        let sum = |c: Color| u32::from(c.red()) + u32::from(c.green()) + u32::from(c.blue());
        let (glass, second) = (shade("background"), shade("primary_text"));
        Some(ThemeChoice {
            id: ids.iter().position(|name| name == id)? as i32,
            name: name(id, file).into(),
            author: value(file, "definition", "author")
                .unwrap_or_default()
                .into(),
            art: art(main_window, file),
            glass,
            accent: shade("accent"),
            second,
            third: shade("secondary_text"),
            light: sum(glass) > sum(second),
            ..Default::default()
        })
    };
    let app: Vec<_> = BUILTIN.iter().filter_map(|(id, _)| choice(id)).collect();
    let yours: Vec<_> = ids
        .iter()
        .filter(|id| id.starts_with("user/"))
        .filter_map(|id| choice(id))
        .collect();
    let themes = main_window.global::<Themes>();
    themes.set_app(ModelRc::new(VecModel::from(app)));
    themes.set_yours(ModelRc::new(VecModel::from(yours)));
}

pub fn apply(main_window: &MainWindow) {
    let theme = main_window.global::<Theme>();
    let preferences = main_window.global::<Preferences>();
    let file = &current(main_window).1;
    let get = |key: &str, index: usize| read(file, key, index);

    theme.set_background_top(get("background", 0));
    theme.set_background_bottom(get("background", 1));
    theme.set_border_top(get("border", 0));
    theme.set_border_bottom(get("border", 1));
    theme.set_shadow(get("shadow", 0));
    theme.set_primary_text(get("primary_text", 0));
    theme.set_secondary_text(get("secondary_text", 0));
    theme.set_accent(get("accent", 0));
    theme.set_accent_strong(get("accent_strong", 0));
    theme.set_danger(get("danger", 0));
    theme.set_warning(get("warning", 0));
    theme.set_success(get("success", 0));
    theme.set_favorite(get("favorite", 0));
    theme.set_overhaul(get("overhaul", 0));
    theme.set_adjustment(get("adjustment", 0));
    theme.set_banner_glow_left(get("banner_glow", 0));
    theme.set_banner_glow_center(get("banner_glow", 1));
    theme.set_banner_glow_right(get("banner_glow", 2));

    theme.set_surface(get("surface", 0));
    theme.set_backdrop(get("backdrop", 0));
    theme.set_scrim_top(get("overlay", 0));
    theme.set_scrim_bottom(get("overlay", 1));

    let border = get("window_border", 0);
    let icons = get("icon_colour", 0);
    let (radius, thickness) = frame(file);
    let font = font(main_window, file);
    theme.set_window_border(border);
    theme.set_icon_colour(icons);
    theme.set_window_border_radius(radius);
    theme.set_window_border_thickness(thickness);
    theme.set_font(font);

    let follows = |key: &str| !config::stored(&File::Settings, key);
    if follows(key::BORDER_COLOUR) {
        preferences.set_border_colour(border);
    }
    if follows(key::ICON_COLOUR) {
        preferences.set_icon_colour(icons);
    }
    if follows(key::WINDOW_RADIUS) {
        preferences.set_window_radius(radius);
    }
    if follows(key::WINDOW_BORDER) {
        preferences.set_window_border(thickness);
    }
    if follows(key::FONT) {
        preferences.set_font(font);
    }

    let image = match preferences.get_background().as_str() {
        "" => art(main_window, file),
        name => art(main_window, &put(file, "theme", "image", name)),
    };
    if theme.get_image() != image {
        theme.set_image(image);
        effects::update_frosted_image(main_window);
    }
    lua::repaint(main_window);
    refresh(main_window);
}

// [PRIVATE]
fn current(main_window: &MainWindow) -> (String, String) {
    let index = main_window.global::<Preferences>().get_theme() as usize;
    ids()
        .get(index)
        .and_then(|id| Some((id.clone(), text(id)?)))
        .unwrap_or_else(|| ("aurora".into(), text("aurora").unwrap_or_default()))
}

fn text(id: &str) -> Option<String> {
    if let Some((_, bundled)) = BUILTIN.iter().find(|(name, _)| *name == id) {
        if cfg!(debug_assertions) {
            let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../frontend/assets/themes");
            match std::fs::read_to_string(format!("{folder}/{id}.autheme")) {
                Ok(file) => return Some(file),
                Err(e) => warn!("could not read {id}.autheme, using the built-in copy: {e}"),
            }
        }
        return Some(bundled.to_string());
    }
    let pending = EDIT.with_borrow(|edit| edit.pending.clone().filter(|_| edit.id == id));
    pending.or_else(|| parse(&theme_path(id.strip_prefix("user/")?)))
}

fn parse(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    text.contains("[theme]").then(|| text.to_string())
}

fn folder(name: &str) -> PathBuf {
    config::root().join("themes").join(name)
}

fn theme_path(id: &str) -> PathBuf {
    folder("metadata").join(format!("{}.autheme", id.trim_start_matches("user/")))
}

fn has_ext(path: &Path, kinds: &[&str]) -> bool {
    path.extension()
        .is_some_and(|ext| kinds.iter().any(|kind| ext.eq_ignore_ascii_case(kind)))
}

fn files(folder: &Path, kinds: &[&str]) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = entries
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && has_ext(path, kinds))
        .collect();
    files.sort();
    files
}

fn scan() -> Vec<String> {
    files(&folder("metadata"), &["autheme"])
        .iter()
        .filter(|path| parse(path).is_some())
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .collect()
}

fn name<'a>(id: &'a str, file: &'a str) -> &'a str {
    value(file, "definition", "name").unwrap_or(id.trim_start_matches("user/"))
}

fn arts(main_window: &MainWindow) -> [(&'static str, SharedString, Image); 7] {
    let theme = main_window.global::<Theme>();
    let black_hole = main_window.global::<Strings>().get_settings_black_hole();
    let nte = main_window.global::<Games>().get_nte_art();
    [
        ("global/blackhole", black_hole, theme.get_blackhole()),
        ("global/default", "Aurora".into(), theme.get_aurora()),
        ("global/midnight", "Midnight".into(), theme.get_midnight()),
        ("global/dark", "Dark".into(), theme.get_dark()),
        ("global/light", "Light".into(), theme.get_light()),
        ("global/oled", "OLED".into(), theme.get_oled()),
        ("nte/background", "Neverness To Everness".into(), nte),
    ]
}

fn art_names(main_window: &MainWindow) -> Vec<String> {
    let own = files(&folder("backgrounds"), &PICTURES);
    let own = own.iter().filter_map(|path| path.file_name()?.to_str());
    arts(main_window)
        .iter()
        .map(|art| art.0)
        .chain(own)
        .map(String::from)
        .collect()
}

fn picture(file: &str) -> Option<&str> {
    value(file, "theme", "image")
        .filter(|name| !name.starts_with("global/") && !name.starts_with("nte/"))?
        .rsplit(['/', '\\', ':'])
        .next()
}

fn edit(main_window: &MainWindow, block: &str, key: &str, new: &str) {
    let (id, file) = current(main_window);
    let text = put(&file, block, key, new);
    if !id.starts_with("user/") || text == file {
        return;
    }
    EDIT.with_borrow_mut(|edit| edit.pending = Some(text.clone()));
    match key {
        "icon_colour" => config::remove(&File::Settings, key::ICON_COLOUR),
        "window_border" => config::remove(&File::Settings, key::BORDER_COLOUR),
        "window_border_radius" => config::remove(&File::Settings, key::WINDOW_RADIUS),
        "window_border_thickness" => config::remove(&File::Settings, key::WINDOW_BORDER),
        "font" => config::remove(&File::Settings, key::FONT),
        "image" => main_window
            .global::<Preferences>()
            .set_background("".into()),
        _ => {}
    }
    if block == "features" {
        features(main_window, &text, true);
    }
    apply(main_window);
    let weak = main_window.as_weak();
    SAVE.with(|timer| {
        timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(150),
            move || {
                flush();
                if let Some(w) = weak.upgrade() {
                    list(&w);
                }
            },
        )
    });
}

fn put(file: &str, block: &str, key: &str, new: &str) -> String {
    let mut lines: Vec<String> = file.lines().map(String::from).collect();
    let header = format!("[{block}]");
    let start = lines.iter().position(|line| line.trim() == header);
    let start = start.unwrap_or_else(|| {
        lines.extend([String::new(), header]);
        lines.len() - 1
    });
    let size = lines[start + 1..]
        .iter()
        .take_while(|line| !line.trim().starts_with('['))
        .count();
    let mut end = start + 1 + size;
    let old = (start + 1..end).find(|&i| {
        let name = lines[i].split_once(':').map(|(name, _)| name.trim());
        name == Some(key)
    });
    while lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    let note = old.and_then(|i| lines[i].split_once(" //"));
    let note = note.map_or(String::new(), |(_, note)| format!(" //{note}"));
    let line = (!new.is_empty()).then(|| format!("{key}: {new}{note}"));
    lines.splice(old.map_or(end..end, |i| i..i + 1), line);
    lines.join("\n") + "\n"
}

fn set_colour(main_window: &MainWindow, key: &str, index: i32, colour: Color) {
    let (_, file) = current(main_window);
    if read(&file, key, index as usize) == colour {
        return;
    }
    let count = match key {
        "background" | "border" | "overlay" => 2,
        "banner_glow" => 3,
        _ => 1,
    };
    let mut colours: Vec<_> = (0..count).map(|i| read(&file, key, i)).collect();
    colours[index as usize] = colour;
    let hex = |colour| colors::hex(colour, true).to_lowercase();
    let new = match colours[..] {
        [colour] => hex(colour),
        _ => format!("{:?}", colours.into_iter().map(hex).collect::<Vec<_>>()),
    };
    edit(main_window, "theme", key, &new);
}

fn choices(key: &str) -> Vec<String> {
    match key {
        "button_sound" => {
            config::options(&File::Settings, key::BUTTON_SOUND, None).unwrap_or_default()
        }
        "blur_strength" | "background_blur_strength" | "animation_speed" | "sound_volume" => {
            Vec::new()
        }
        _ => vec!["true".into(), "false".into()],
    }
}

fn options(names: impl IntoIterator<Item = SharedString>) -> ModelRc<MenuOption> {
    let options = names.into_iter().map(|text| MenuOption {
        text,
        ..Default::default()
    });
    ModelRc::new(options.collect::<VecModel<_>>())
}

fn refresh(main_window: &MainWindow) {
    let (id, file) = current(main_window);
    let themes = main_window.global::<Themes>();
    let strings = main_window.global::<Strings>();
    let editable = id.starts_with("user/");
    themes.set_editable(editable);
    themes.set_current(name(&id, &file).into());

    let names = art_names(main_window);
    let position = |name: &str| {
        let index = names.iter().position(|art| art.eq_ignore_ascii_case(name));
        index.unwrap_or(0) as i32
    };
    let art = |file: &str| position(value(file, "theme", "image").unwrap_or_default());
    let bundled = arts(main_window).map(|art| art.1);
    let own = names[bundled.len()..].iter().map(SharedString::from);
    themes.set_arts(options(bundled.into_iter().chain(own)));
    themes.set_theme_background(art(&file));
    themes.set_background(
        match main_window
            .global::<Preferences>()
            .get_background()
            .as_str()
        {
            "" => art(&file),
            name => position(name),
        },
    );
    if !editable {
        return;
    }
    EDIT.with_borrow_mut(|edit| {
        if edit.id != id {
            edit.base = value(&file, "definition", "based_on")
                .and_then(text)
                .unwrap_or_else(|| file.clone());
            edit.id = id.clone();
            edit.pending = None;
        }
    });
    let base = EDIT.with_borrow(|edit| edit.base.clone());

    themes.set_name(name(&id, &file).into());
    themes.set_author(
        value(&file, "definition", "author")
            .unwrap_or_default()
            .into(),
    );

    themes.set_art(art(&file));
    themes.set_base_art(art(&base));

    themes.set_fonts(options(
        main_window.global::<Typography>().get_families().iter(),
    ));
    themes.set_font(font(main_window, &file));
    themes.set_base_font(font(main_window, &base));

    let (radius, thickness) = frame(&file);
    themes.set_radius(radius);
    themes.set_thickness(thickness);
    let (radius, thickness) = frame(&base);
    themes.set_base_radius(radius);
    themes.set_base_thickness(thickness);

    let table = if themes.get_page() == 1 {
        SURFACES
    } else {
        COLOURS
    };
    let rows = table.map(|(key, index, label)| ThemeColour {
        key: key.into(),
        index: index as i32,
        title: label(&strings),
        value: read(&file, key, index),
        base: read(&base, key, index),
        alpha: matches!(
            key,
            "background" | "border" | "overlay" | "window_border" | "banner_glow" | "shadow"
        ),
    });
    themes.set_colours(update(themes.get_colours(), rows));

    let preferences = main_window.global::<Preferences>();
    let rows = FEATURES.map(|(key, label, range)| {
        let mut row = ThemeFeature {
            key: key.into(),
            title: label(&strings),
            ..Default::default()
        };
        let mut names = vec![strings.get_theme_not_set()];
        if let Some((minimum, maximum, step, unit)) = range {
            names.push(strings.get_theme_set());
            let set = number(&file, "features", key, minimum, maximum);
            row.range = true;
            row.choice = set.is_some() as i32;
            row.value = set.unwrap_or_else(|| match key {
                "blur_strength" => preferences.get_frost_blur() as f32,
                "background_blur_strength" => preferences.get_background_blur() as f32,
                "animation_speed" => preferences.get_animation_speed(),
                _ => preferences.get_button_volume(),
            });
            (row.minimum, row.maximum, row.step) = (minimum, maximum, step);
            row.unit = unit.into();
        } else {
            if key == "button_sound" {
                names.extend(sound_names(&strings));
            } else {
                names.extend([strings.get_theme_on(), strings.get_settings_off()]);
            }
            let set = value(&file, "features", key).unwrap_or_default();
            let index = choices(key)
                .iter()
                .position(|name| name.eq_ignore_ascii_case(set));
            row.choice = index.map_or(0, |index| index as i32 + 1);
        }
        row.options = options(names);
        row
    });
    themes.set_features(update(themes.get_features(), rows));
}

fn update<T: Clone + 'static, const N: usize>(model: ModelRc<T>, rows: [T; N]) -> ModelRc<T> {
    if model.row_count() != N {
        return ModelRc::new(VecModel::from(rows.to_vec()));
    }
    for (index, row) in rows.into_iter().enumerate() {
        model.set_row_data(index, row);
    }
    model
}

fn stem(title: &str) -> String {
    let stem = title.replace(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c), "_");
    stem.trim_matches(['.', ' ']).to_string()
}

fn select(main_window: &MainWindow, id: &str) {
    let index = ids().iter().position(|name| name.eq_ignore_ascii_case(id));
    main_window
        .global::<Preferences>()
        .set_theme(index.unwrap_or(0) as i32);
}

fn copy(main_window: &MainWindow) -> Result<()> {
    flush();
    let (id, mut file) = current(main_window);
    let strings = main_window.global::<Strings>();
    let title = strings
        .get_theme_copy_name()
        .replace("{name}", name(&id, &file));
    file = put(&file, "definition", "name", &title);
    if !id.starts_with("user/") {
        file = put(&file, "definition", "author", "");
        file = put(&file, "definition", "based_on", &id);
    }
    let saved = store("metadata", &stem(&title), "autheme", file.as_bytes())?;
    list(main_window);
    select(
        main_window,
        &format!("user/{}", saved.trim_end_matches(".autheme")),
    );
    Ok(())
}

fn delete(main_window: &MainWindow) -> Result<()> {
    let (id, file) = current(main_window);
    ensure!(id.starts_with("user/"), "built-in themes can't be deleted");
    EDIT.take();
    std::fs::remove_file(theme_path(&id))?;
    select(
        main_window,
        value(&file, "definition", "based_on").unwrap_or("aurora"),
    );
    list(main_window);
    Ok(())
}

fn store(into: &str, stem: &str, ext: &str, bytes: &[u8]) -> Result<String> {
    let mut name = format!("{stem}.{ext}");
    let mut count = 1;
    while std::fs::read(folder(into).join(&name)).is_ok_and(|old| old != bytes) {
        count += 1;
        name = format!("{stem} {count}.{ext}");
    }
    std::fs::write(folder(into).join(&name), bytes)?;
    Ok(name)
}

fn store_art(path: &Path) -> Result<String> {
    image::image_dimensions(path).context("this picture can't be read")?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    store("backgrounds", &stem, &ext, &std::fs::read(path)?)
}

fn import(path: &Path) -> Result<(Vec<String>, Vec<String>)> {
    if !has_ext(path, &["zip"]) {
        let mut found = files(path.parent().unwrap_or(path), &PICTURES);
        found.push(path.to_path_buf());
        return install(&found);
    }
    let temp = std::env::temp_dir().join(format!("aurora-theme-{}", fastrand::u64(..)));
    let result = unpack(path, &temp).and_then(|found| install(&found));
    let _ = std::fs::remove_dir_all(&temp);
    result
}

fn unpack(path: &Path, temp: &Path) -> Result<Vec<PathBuf>> {
    downloads::extract(path, temp)?;
    let (mut found, mut folders) = (Vec::new(), vec![temp.to_path_buf()]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)?.flatten() {
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                found.push(entry.path());
            }
        }
    }
    Ok(found)
}

fn install(found: &[PathBuf]) -> Result<(Vec<String>, Vec<String>)> {
    let (mut names, mut missing) = (Vec::new(), Vec::new());
    for path in found.iter().filter(|path| has_ext(path, &["autheme"])) {
        let Some(mut file) = parse(path) else {
            continue;
        };
        if let Some(wanted) = picture(&file).map(String::from) {
            let source = found
                .iter()
                .filter(|path| has_ext(path, &PICTURES))
                .find(|path| {
                    [path.file_name(), path.file_stem()]
                        .into_iter()
                        .flatten()
                        .any(|name| name.eq_ignore_ascii_case(&wanted))
                });
            if let Some(Ok(saved)) = source.map(|path| store_art(path)) {
                file = put(&file, "theme", "image", &saved);
            } else if !folder("backgrounds").join(&wanted).is_file() {
                missing.push(wanted);
            }
        }
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        store("metadata", &stem, "autheme", file.as_bytes())?;
        names.push(name(&stem, &file).to_string());
    }
    ensure!(!names.is_empty(), "no Aurora theme was found in this file");
    Ok((names, missing))
}

fn export(main_window: &MainWindow) {
    flush();
    let (id, file) = current(main_window);
    let title = name(&id, &file).to_string();
    let art = picture(&file).map(|name| folder("backgrounds").join(name));
    let art = art.filter(|path| path.is_file());
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        let mut kinds = [("Theme", "autheme"), ("Theme with background", "zip")];
        if art.is_some() {
            kinds.reverse();
        }
        let mut dialog = rfd::FileDialog::new();
        for (label, kind) in kinds {
            dialog = dialog.add_filter(label, &[kind]);
        }
        let name = format!("{}.{}", stem(&title), kinds[0].1);
        let Some(path) = dialog.set_file_name(name).save_file() else {
            return;
        };
        let left_out = art.is_some() && !has_ext(&path, &["zip"]);
        let result = save_as(&path, &title, &file, art);
        finish(weak, result, move |w, ()| {
            let strings = w.global::<Strings>();
            let (kind, text) = if left_out {
                (ToastKind::Warning, strings.get_theme_exported_no_art())
            } else {
                (ToastKind::Success, path.display().to_string().into())
            };
            let title = strings.get_theme_exported().replace("{name}", &title);
            toasts::show(w, kind, ToastStyle::Card, &title, &text);
        });
    });
}

fn save_as(path: &Path, title: &str, file: &str, art: Option<PathBuf>) -> Result<()> {
    if has_ext(path, &["zip"]) {
        let inside = format!("{}.autheme", stem(title));
        downloads::compress(
            path,
            &folder("backgrounds"),
            art.as_slice(),
            (&inside, file),
        )?;
    } else {
        std::fs::write(path, file)?;
    }
    Ok(())
}

fn choose<T: Send + 'static>(
    main_window: &MainWindow,
    kinds: &'static [&str],
    work: fn(&Path) -> Result<T>,
    done: fn(&MainWindow, T),
) {
    let weak = main_window.as_weak();
    std::thread::spawn(move || {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Aurora", kinds)
            .pick_file()
        {
            finish(weak, work(&path), done);
        }
    });
}

fn finish<T: Send + 'static>(
    weak: Weak<MainWindow>,
    result: Result<T>,
    done: impl FnOnce(&MainWindow, T) + Send + 'static,
) {
    let _ = weak.upgrade_in_event_loop(move |w| match result {
        Ok(value) => done(&w, value),
        Err(e) => failed(&w, &e),
    });
}

fn failed(main_window: &MainWindow, e: &anyhow::Error) {
    warn!("theme: {e:#}");
    let title = main_window.global::<Strings>().get_theme_failed();
    toasts::show(
        main_window,
        ToastKind::Danger,
        ToastStyle::Card,
        &title,
        &e.to_string(),
    );
}

fn pick(main_window: &MainWindow, id: i32, confirmed: bool) {
    let preferences = main_window.global::<Preferences>();
    if preferences.get_theme() == id {
        return;
    }
    flush();
    let ids = ids();
    let Some((id_name, file)) = ids.get(id as usize).and_then(|id| Some((id, text(id)?))) else {
        return;
    };
    let (changes, undo): (Vec<_>, Vec<_>) =
        features(main_window, &file, confirmed).into_iter().unzip();
    let strings = main_window.global::<Strings>();
    let name = name(id_name, &file);
    if confirmed || changes.is_empty() {
        preferences.set_theme(id);
        if !undo.is_empty() {
            main_window.global::<Toast>().invoke_leave(UNDO_TOAST.get());
            let toast = toasts::show_action(
                main_window,
                ToastKind::Info,
                ToastStyle::Card,
                &strings.get_theme_undo_title().replace("{name}", name),
                &strings.get_theme_undo_text(),
                &strings.get_theme_undo(),
                move |w| undo.iter().for_each(|undo| undo(w)),
            );
            // hardcoded to be 15, doesn't use the toggle duration setting in the settings. done because if they have the
            // setting in 3 seconds, it would expire way too fast for the user to actually test the new theme out. -d
            toasts::hold(toast, 15, &strings.get_theme_dismiss());
            UNDO_TOAST.set(toast);
        }
        return;
    }
    let confirm = main_window.global::<Confirm>();
    confirm.invoke_ask(
        8,
        ConfirmKind::Warning,
        strings
            .get_theme_switch_title()
            .replace("{name}", name)
            .into(),
        format!(
            "{}\n\n{}",
            strings.get_theme_switch_text(),
            changes.join("\n")
        )
        .into(),
        strings.get_theme_switch_button(),
    );
    confirm.set_note(strings.get_theme_switch_note());
}

fn features(main_window: &MainWindow, file: &str, set: bool) -> Vec<(String, Undo)> {
    let preferences = main_window.global::<Preferences>();
    let strings = main_window.global::<Strings>();
    let mut changes: Vec<(String, Undo)> = Vec::new();
    macro_rules! feature {
        ($label:ident, $new:expr, $get:ident, $set:ident, $show:expr) => {
            if let Some(new) = $new
                && preferences.$get() != new
            {
                let old = preferences.$get();
                changes.push((
                    format!("{}: {}", strings.$label(), $show(new)),
                    Box::new(move |w| w.global::<Preferences>().$set(old)),
                ));
                if set {
                    preferences.$set(new);
                }
            }
        };
    }

    let switch = |key: &str| value(file, "features", key)?.parse::<bool>().ok();
    let range = |key: &str, min: f32, max: f32| number(file, "features", key, min, max);
    let state = |on: bool| {
        if on {
            strings.get_theme_on()
        } else {
            strings.get_settings_off()
        }
    };

    // look man i knoooow this looks bad but it wooorks and its stableee and its lowkey coool so i wooont touch thiiiis -d
    feature! { get_settings_mac_buttons, switch("macos_buttons"), get_mac_buttons, set_mac_buttons, state }
    feature! { get_settings_mac_real_layout, switch("real_layout"), get_mac_real_layout, set_mac_real_layout, state }
    feature! { get_settings_mac_colours, switch("always_show_colours"), get_mac_colours, set_mac_colours, state }
    feature! { get_settings_app_name, switch("app_name"), get_show_app_name, set_show_app_name, state }
    if !main_window.global::<Build>().get_nightly() {
        feature! { get_settings_app_version_title, switch("app_version"), get_show_app_version, set_show_app_version, state }
    }
    feature! { get_settings_whole_window, switch("transparent_backgrounds"), get_background_whole_window, set_background_whole_window, state }
    feature! { get_settings_frosted, switch("frosted_glass"), get_frosted_glass, set_frosted_glass, state }
    let blur = range("blur_strength", 0.0, 10.0).map(|blur| blur.round() as i32);
    feature! { get_settings_blur, blur, get_frost_blur, set_frost_blur, |blur| blur }
    feature! { get_settings_blur_background, switch("blur_background"), get_blur_background, set_blur_background, state }
    let blur = range("background_blur_strength", 1.0, 10.0).map(|blur| blur.round() as i32);
    feature! { get_theme_background_blur, blur, get_background_blur, set_background_blur, |blur| blur }
    feature! { get_settings_enable_animations, switch("animations"), get_animations, set_animations, state }
    let speed = range("animation_speed", 0.5, 2.0).map(|speed| (speed * 10.0).round() / 10.0);
    feature! { get_settings_animation_speed, speed, get_animation_speed, set_animation_speed, |speed| format!("{speed}x") }
    let sound = value(file, "features", "button_sound").and_then(|name| {
        let sounds = choices("button_sound");
        let index = sounds
            .iter()
            .position(|sound| sound.eq_ignore_ascii_case(name))?;
        Some(index as i32)
    });
    let names = sound_names(&strings);
    feature! { get_settings_button_sound, sound, get_button_sound, set_button_sound, |index: i32| names[index as usize].clone() }
    let volume = range("sound_volume", 0.0, 100.0).map(f32::round);
    feature! { get_settings_button_volume, volume, get_button_volume, set_button_volume, |volume| format!("{volume}%") }
    changes
}

fn sound_names(strings: &Strings) -> [SharedString; 7] {
    [
        strings.get_settings_off(),
        strings.get_settings_sound_tap(),
        strings.get_settings_sound_click(),
        strings.get_settings_sound_pop(),
        strings.get_settings_sound_glass(),
        strings.get_settings_sound_wood(),
        strings.get_settings_sound_key(),
    ]
}

fn value<'a>(file: &'a str, block: &str, key: &str) -> Option<&'a str> {
    let mut section = "";
    file.lines().find_map(|line| {
        let line = line.split(" //").next().unwrap_or_default().trim();
        if let Some(name) = line.strip_prefix('[') {
            section = name.trim_end_matches(']');
            return None;
        }
        let (name, value) = line.split_once(':')?;
        let value = value.trim().trim_matches('"');
        (section == block && name.trim() == key && !value.is_empty()).then_some(value)
    })
}

fn art(main_window: &MainWindow, file: &str) -> Image {
    let Some(name) = picture(file) else {
        let image = value(file, "theme", "image");
        let [black_hole, others @ ..] = arts(main_window);
        let found = others.into_iter().find(|art| Some(art.0) == image);
        return found.unwrap_or(black_hole).2;
    };
    if let Some(image) = ART.with_borrow(|art| art.get(name).cloned()) {
        return image;
    }
    ART.with_borrow_mut(|art| art.insert(name.to_string(), Image::default()));
    let (weak, name) = (main_window.as_weak(), name.to_string());
    std::thread::spawn(move || {
        let pixels = image::open(folder("backgrounds").join(&name)).map(|mut image| {
            if image.width().max(image.height()) > 2560 {
                image = image.thumbnail(2560, 2560);
            }
            let image = image.into_rgb8();
            SharedPixelBuffer::clone_from_slice(image.as_raw(), image.width(), image.height())
        });
        let _ = weak.upgrade_in_event_loop(move |w| {
            let image = pixels.map(Image::from_rgb8).unwrap_or_else(|e| {
                warn!("could not load the background {name}: {e}");
                w.global::<Theme>().get_blackhole()
            });
            ART.with_borrow_mut(|art| art.insert(name, image));
            list(&w);
            apply(&w);
        });
    });
    Image::default()
}

fn number(file: &str, block: &str, key: &str, min: f32, max: f32) -> Option<f32> {
    let number: f32 = value(file, block, key)?.parse().ok()?;
    number.is_finite().then(|| number.clamp(min, max))
}

fn frame(file: &str) -> (f32, f32) {
    (
        number(file, "theme", "window_border_radius", 0.0, 24.0).unwrap_or(8.0),
        number(file, "theme", "window_border_thickness", 0.0, 4.0).unwrap_or(1.0),
    )
}

fn font(main_window: &MainWindow, file: &str) -> i32 {
    let name = value(file, "theme", "font")
        .unwrap_or("Segoe UI Variable")
        .to_lowercase();
    let families = main_window.global::<Typography>().get_families();
    let index = families
        .iter()
        .position(|family| family.to_lowercase().starts_with(&name));
    index.unwrap_or(1) as i32
}

fn read(file: &str, key: &str, index: usize) -> Color {
    let solid = || read(file, "background", 1).with_alpha(1.0);
    color(file, key, index).unwrap_or_else(|| match (key, index) {
        ("surface", _) => solid().mix(&read(file, "primary_text", 0), 0.95),
        ("backdrop", _) => solid().darker(0.35),
        ("overlay", 0) => read(file, "shadow", 0).with_alpha(0.08),
        ("overlay", _) => read(file, "shadow", 0).with_alpha(0.25),
        ("window_border", _) => read(file, "border", 0),
        ("icon_colour", _) => read(file, "secondary_text", 0),
        _ => color(BUILTIN[1].1, key, index).unwrap_or_default(),
    })
}

fn color(file: &str, key: &str, index: usize) -> Option<Color> {
    let list = value(file, "theme", key)?.trim_matches(['[', ']']);
    colors::parse(list.split(',').nth(index)?.trim().trim_matches('"'))
}

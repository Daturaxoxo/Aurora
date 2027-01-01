use crate::handlers::{colors, pages::lua, toasts};
use crate::library::effects;
use crate::{
    Build, Confirm, ConfirmKind, Games, MainWindow, Preferences, Strings, Theme, ThemeChoice,
    Themes, Toast, ToastKind, ToastStyle, Typography,
};
use log::*;
use shared::config::{self, File, key};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, VecModel};
use std::cell::Cell;

const FOLDERS: [&str; 3] = ["metadata", "backgrounds", "fonts"];
const AURORA: &str = include_str!("../../../frontend/assets/themes/aurora.autheme");
const MIDNIGHT: &str = include_str!("../../../frontend/assets/themes/midnight.autheme");
const DARK: &str = include_str!("../../../frontend/assets/themes/dark.autheme");
const OLED: &str = include_str!("../../../frontend/assets/themes/oled.autheme");
const LIGHT: &str = include_str!("../../../frontend/assets/themes/light.autheme");
const BUILTIN: [(&str, &str); 5] = [
    ("aurora", AURORA),
    ("midnight", MIDNIGHT),
    ("dark", DARK),
    ("oled", OLED),
    ("light", LIGHT),
];

const UNDO_SECONDS: i32 = 15;

type Undo = Box<dyn Fn(&MainWindow)>;

thread_local! {
    static UNDO_TOAST: Cell<i32> = const { Cell::new(0) };
}

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    for folder in FOLDERS {
        let folder = config::root().join("themes").join(folder);
        if let Err(e) = std::fs::create_dir_all(&folder) {
            warn!("could not create {}: {e}", folder.display());
        }
    }
    list(main_window);
    apply(main_window);
    let weak = main_window.as_weak();
    main_window.on_theme_changed(move || {
        if let Some(w) = weak.upgrade() {
            apply(&w);
        }
    });
    let themes = main_window.global::<Themes>();
    themes.set_reloadable(cfg!(debug_assertions));
    let weak = main_window.as_weak();
    themes.on_reload(move || {
        if let Some(w) = weak.upgrade() {
            list(&w);
            apply(&w);
            if let Some(file) = find(w.global::<Preferences>().get_theme()) {
                features(&w, &file, true);
            }
        }
    });
    let weak = main_window.as_weak();
    themes.on_pick(move |id, confirmed| {
        if let Some(w) = weak.upgrade() {
            pick(&w, id, confirmed);
        }
    });
}

pub fn list(main_window: &MainWindow) {
    let ids = config::options(&File::Settings, key::THEME, None).unwrap_or_default();
    let themes: Vec<_> = BUILTIN
        .iter()
        .filter_map(|(id, bundled)| {
            let file = &load(id, bundled);
            let shade = |key| read(file, key, 0);
            let sum = |c: Color| u32::from(c.red()) + u32::from(c.green()) + u32::from(c.blue());
            let (glass, second) = (shade("background"), shade("primary_text"));
            Some(ThemeChoice {
                id: ids.iter().position(|name| name == id)? as i32,
                name: value(file, "definition", "name").unwrap_or(id).into(),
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
        })
        .collect();
    main_window
        .global::<Themes>()
        .set_app(ModelRc::new(VecModel::from(themes)));
}

pub fn apply(main_window: &MainWindow) {
    let theme = main_window.global::<Theme>();
    let preferences = main_window.global::<Preferences>();
    let file = find(preferences.get_theme()).unwrap_or_else(|| load("aurora", AURORA));
    let file = file.as_str();
    let get = |key: &str, index: usize| read(file, key, index);

    let (bottom, text, shadow) = (
        get("background", 1),
        get("primary_text", 0),
        get("shadow", 0),
    );
    theme.set_background_top(get("background", 0));
    theme.set_background_bottom(bottom);
    theme.set_border_top(get("border", 0));
    theme.set_border_bottom(get("border", 1));
    theme.set_shadow(shadow);
    theme.set_primary_text(text);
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

    let solid = bottom.with_alpha(1.0);
    theme.set_surface(color(file, "surface", 0).unwrap_or_else(|| solid.mix(&text, 0.95)));
    theme.set_backdrop(color(file, "backdrop", 0).unwrap_or_else(|| solid.darker(0.35)));
    theme.set_scrim_top(color(file, "overlay", 0).unwrap_or_else(|| shadow.with_alpha(0.08)));
    theme.set_scrim_bottom(color(file, "overlay", 1).unwrap_or_else(|| shadow.with_alpha(0.25)));

    let border = color(file, "window_border", 0).unwrap_or_else(|| theme.get_border_top());
    let icons = color(file, "icon_colour", 0).unwrap_or_else(|| theme.get_secondary_text());
    let radius = number(file, "theme", "window_border_radius", 0.0, 24.0).unwrap_or(8.0);
    let thickness = number(file, "theme", "window_border_thickness", 0.0, 4.0).unwrap_or(1.0);
    let font = font(main_window, file).unwrap_or(1);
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

    let image = art(main_window, file);
    if theme.get_image() != image {
        theme.set_image(image);
        effects::update_frosted_image(main_window);
    }
    lua::repaint(main_window);
}

// [PRIVATE]
fn find(id: i32) -> Option<String> {
    let ids = config::options(&File::Settings, key::THEME, None)?;
    let id = ids.get(usize::try_from(id).ok()?)?;
    let (id, bundled) = BUILTIN.iter().find(|(name, _)| name == id)?;
    Some(load(id, bundled))
}

fn pick(main_window: &MainWindow, id: i32, confirmed: bool) {
    let preferences = main_window.global::<Preferences>();
    if preferences.get_theme() == id {
        return;
    }
    let file = find(id).unwrap_or_default();
    let (changes, undo): (Vec<_>, Vec<_>) =
        features(main_window, &file, confirmed).into_iter().unzip();
    let strings = main_window.global::<Strings>();
    let name = value(&file, "definition", "name").unwrap_or_default();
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
            toasts::hold(toast, UNDO_SECONDS, &strings.get_theme_dismiss());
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

    feature!(
        get_settings_mac_buttons,
        switch("macos_buttons"),
        get_mac_buttons,
        set_mac_buttons,
        state
    );
    feature!(
        get_settings_mac_real_layout,
        switch("real_layout"),
        get_mac_real_layout,
        set_mac_real_layout,
        state
    );
    feature!(
        get_settings_mac_colours,
        switch("always_show_colours"),
        get_mac_colours,
        set_mac_colours,
        state
    );
    feature!(
        get_settings_app_name,
        switch("app_name"),
        get_show_app_name,
        set_show_app_name,
        state
    );
    if !main_window.global::<Build>().get_nightly() {
        feature!(
            get_settings_app_version_title,
            switch("app_version"),
            get_show_app_version,
            set_show_app_version,
            state
        );
    }
    feature!(
        get_settings_whole_window,
        switch("transparent_backgrounds"),
        get_background_whole_window,
        set_background_whole_window,
        state
    );
    feature!(
        get_settings_frosted,
        switch("frosted_glass"),
        get_frosted_glass,
        set_frosted_glass,
        state
    );
    let blur = range("blur_strength", 0.0, 10.0).map(|blur| blur.round() as i32);
    feature!(
        get_settings_blur,
        blur,
        get_frost_blur,
        set_frost_blur,
        |blur| blur
    );
    feature!(
        get_settings_enable_animations,
        switch("animations"),
        get_animations,
        set_animations,
        state
    );
    let speed = range("animation_speed", 0.5, 2.0).map(|speed| (speed * 10.0).round() / 10.0);
    feature!(
        get_settings_animation_speed,
        speed,
        get_animation_speed,
        set_animation_speed,
        |speed| format!("{speed}x")
    );
    let sounds = config::options(&File::Settings, key::BUTTON_SOUND, None).unwrap_or_default();
    let sound = value(file, "features", "button_sound")
        .and_then(|name| {
            sounds
                .iter()
                .position(|sound| *sound == name.trim_matches('"').to_lowercase())
        })
        .map(|index| index as i32);
    let names = [
        strings.get_settings_off(),
        strings.get_settings_sound_tap(),
        strings.get_settings_sound_click(),
        strings.get_settings_sound_pop(),
        strings.get_settings_sound_glass(),
        strings.get_settings_sound_wood(),
        strings.get_settings_sound_key(),
    ];
    feature!(
        get_settings_button_sound,
        sound,
        get_button_sound,
        set_button_sound,
        |index: i32| names[index as usize].clone()
    );
    let volume = range("sound_volume", 0.0, 100.0).map(f32::round);
    feature!(
        get_settings_button_volume,
        volume,
        get_button_volume,
        set_button_volume,
        |volume| format!("{volume}%")
    );
    changes
}

fn load(id: &str, bundled: &str) -> String {
    if cfg!(debug_assertions) {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../frontend/assets/themes");
        match std::fs::read_to_string(format!("{folder}/{id}.autheme")) {
            Ok(file) => return file,
            Err(e) => warn!("could not read {id}.autheme, using the built-in copy: {e}"),
        }
    }
    bundled.to_string()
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
        (section == block && name.trim() == key && !value.trim().is_empty()).then(|| value.trim())
    })
}

fn art(main_window: &MainWindow, file: &str) -> Image {
    match value(file, "theme", "image") {
        Some("global/default") => main_window.global::<Theme>().get_aurora(),
        Some("global/midnight") => main_window.global::<Theme>().get_midnight(),
        Some("global/dark") => main_window.global::<Theme>().get_dark(),
        Some("global/light") => main_window.global::<Theme>().get_light(),
        Some("global/oled") => main_window.global::<Theme>().get_oled(),
        Some("nte/background") => main_window.global::<Games>().get_nte_art(),
        _ => main_window.global::<Theme>().get_blackhole(),
    }
}

fn number(file: &str, block: &str, key: &str, min: f32, max: f32) -> Option<f32> {
    let number: f32 = value(file, block, key)?.parse().ok()?;
    number.is_finite().then(|| number.clamp(min, max))
}

fn font(main_window: &MainWindow, file: &str) -> Option<i32> {
    let name = value(file, "theme", "font")?
        .trim_matches('"')
        .to_lowercase();
    let families = main_window.global::<Typography>().get_families();
    let index = families
        .iter()
        .position(|family| family.to_lowercase() == name)
        .or_else(|| {
            families
                .iter()
                .position(|family| family.to_lowercase().starts_with(&name))
        });
    if index.is_none() {
        warn!("the theme's font \"{name}\" isn't one of Aurora's fonts");
    }
    index.map(|index| index as i32)
}

fn read(file: &str, key: &str, index: usize) -> Color {
    color(file, key, index)
        .or_else(|| color(MIDNIGHT, key, index))
        .unwrap_or_default()
}

fn color(file: &str, key: &str, index: usize) -> Option<Color> {
    let list = value(file, "theme", key)?.trim_matches(['[', ']']);
    colors::parse(list.split(',').nth(index)?.trim().trim_matches('"'))
}

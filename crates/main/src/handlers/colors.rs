use crate::{ColorText, MainWindow};
use slint::{Color, ComponentHandle, Model, ModelRc, VecModel};

const RECENT: usize = 8;

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let colors = main_window.global::<ColorText>();

    colors.on_hex(|color, alpha| hex(color, alpha).into());
    colors.on_valid(|text| parse(text.as_str()).is_some());
    colors.on_parse(|text| parse(text.as_str()).unwrap_or_default());

    let weak = main_window.as_weak();
    colors.on_remember(move |color| {
        let Some(w) = weak.upgrade() else { return };
        let colors = w.global::<ColorText>();
        let mut recent: Vec<Color> = colors.get_recent().iter().filter(|c| *c != color).collect();
        recent.insert(0, color);
        recent.truncate(RECENT);
        colors.set_recent(ModelRc::new(VecModel::from(recent)));
    });
}

// [PRIVATE]
pub fn hex(color: Color, alpha: bool) -> String {
    if alpha && color.alpha() != 255 {
        format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            color.red(),
            color.green(),
            color.blue(),
            color.alpha()
        )
    } else {
        format!(
            "#{:02X}{:02X}{:02X}",
            color.red(),
            color.green(),
            color.blue()
        )
    }
}

pub fn parse(text: &str) -> Option<Color> {
    let digits = text.trim().trim_start_matches('#');
    if !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = match digits.len() {
        3 | 4 => digits.chars().flat_map(|c| [c, c]).collect(),
        6 | 8 => digits.to_string(),
        _ => return None,
    };
    let byte = |i: usize| u8::from_str_radix(&full[i..i + 2], 16).ok();
    let alpha = if full.len() == 8 { byte(6)? } else { 255 };
    Some(Color::from_argb_u8(alpha, byte(0)?, byte(2)?, byte(4)?))
}

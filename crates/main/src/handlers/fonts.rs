use slint::fontique_012::fontique;
use std::sync::Arc;

#[cfg(target_os = "linux")]
const FALLBACKS: &[(&[&str], &[&str])] = &[(
    &["Hani", "Hira", "Kana", "Hang"],
    &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    ],
)];

#[cfg(not(target_os = "linux"))]
const FALLBACKS: &[(&[&str], &[&str])] = &[];

pub fn register_cjk_fallbacks() {
    let mut collection = slint::fontique_012::shared_collection();
    for (scripts, paths) in FALLBACKS {
        let Some(data) = paths.iter().find_map(|path| std::fs::read(path).ok()) else {
            eprintln!("No CJK font found for {scripts:?}; those characters may not render.");
            continue;
        };
        let fonts = collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
        for script in *scripts {
            let Ok(code) = <[u8; 4]>::try_from(script.as_bytes()) else { continue };
            collection.append_fallbacks(
                fontique::FallbackKey::new(fontique::Script::from_bytes(code), None),
                fonts.iter().map(|(family, _)| *family),
            );
        }
    }
}

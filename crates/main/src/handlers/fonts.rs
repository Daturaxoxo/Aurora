use crate::{MainWindow, Typography};
use log::*;
use slint::ComponentHandle;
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

#[cfg(windows)]
const SYSTEM_FALLBACKS: &[(&str, &[&str])] = &[
    ("Hani", &["Microsoft YaHei", "Microsoft JhengHei"]),
    ("Hang", &["Malgun Gothic"]),
    ("Latn", &["Segoe UI Symbol"]),
    ("Zyyy", &["Segoe UI Symbol"]),
];

#[cfg(not(windows))]
const SYSTEM_FALLBACKS: &[(&str, &[&str])] = &[];
const BUNDLED: &[&[u8]] = &[
    include_bytes!("../../../frontend/assets/fonts/inter/Inter.ttf"),
    include_bytes!("../../../frontend/assets/fonts/inter/InterMed.ttf"),
    include_bytes!("../../../frontend/assets/fonts/inter/InterSemi.ttf"),
    include_bytes!("../../../frontend/assets/fonts/inter/InterBold.ttf"),
    include_bytes!("../../../frontend/assets/fonts/geist/Geist-Regular.otf"),
    include_bytes!("../../../frontend/assets/fonts/geist/Geist-Medium.otf"),
    include_bytes!("../../../frontend/assets/fonts/geist/Geist-SemiBold.otf"),
    include_bytes!("../../../frontend/assets/fonts/geist/Geist-Bold.otf"),
];

pub fn register(main_window: &MainWindow) {
    let typography = main_window.global::<Typography>();

    typography.on_installed(|family| {
        slint::fontique_012::shared_collection()
            .family_id(family.as_str())
            .is_some()
    });

    typography.on_add_font(|| {
        std::thread::spawn(|| {
            let picked = rfd::FileDialog::new()
                .add_filter("Fonts", &["ttf", "otf", "ttc"])
                .pick_file();
            match picked {
                Some(path) => info!("font picked: {}", path.display()),
                None => info!("font pick cancelled"),
            }
        });
    });
}

pub fn register_bundled() {
    let mut collection = slint::fontique_012::shared_collection();
    for data in BUNDLED {
        collection.register_fonts(fontique::Blob::new(Arc::new(*data)), None);
    }
}

pub fn register_cjk_fallbacks() {
    let mut collection = slint::fontique_012::shared_collection();
    for (script, families) in SYSTEM_FALLBACKS {
        let Ok(code) = <[u8; 4]>::try_from(script.as_bytes()) else {
            continue;
        };
        let ids: Vec<_> = families
            .iter()
            .filter_map(|family| collection.family_id(family))
            .collect();
        collection.append_fallbacks(
            fontique::FallbackKey::new(fontique::Script::from_bytes(code), None),
            ids.into_iter(),
        );
    }
    for (scripts, paths) in FALLBACKS {
        let Some(data) = paths.iter().find_map(|path| std::fs::read(path).ok()) else {
            eprintln!("No CJK font found for {scripts:?}; those characters may not render.");
            continue;
        };
        let fonts = collection.register_fonts(fontique::Blob::new(Arc::new(data)), None);
        for script in *scripts {
            let Ok(code) = <[u8; 4]>::try_from(script.as_bytes()) else {
                continue;
            };
            collection.append_fallbacks(
                fontique::FallbackKey::new(fontique::Script::from_bytes(code), None),
                fonts.iter().map(|(family, _)| *family),
            );
        }
    }
}

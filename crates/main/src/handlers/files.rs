use crate::{Files, MainWindow, PathKind};
use log::*;
use slint::ComponentHandle;
use std::path::Path;

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let files = main_window.global::<Files>();

    let weak = main_window.as_weak();
    files.on_browse(move |owner, start, kind| {
        let weak = weak.clone();
        let start = start.to_string();
        std::thread::spawn(move || {
            let Some(picked) = pick(&start, kind) else {
                info!("browse cancelled");
                return;
            };
            let path = picked.display().to_string();
            let _ = weak.upgrade_in_event_loop(move |w| {
                let files = w.global::<Files>();
                files.set_picked_owner(owner);
                files.set_picked_path(path.into());
                files.set_picks(files.get_picks() + 1);
            });
        });
    });

    files.on_open(|path| {
        if !path.is_empty() {
            if let Err(e) = open::that_detached(path.as_str()) {
                warn!("failed to open {path}: {e}");
            }
        }
    });

    files.on_exists(|path, kind| {
        let path = Path::new(path.as_str());
        match kind {
            PathKind::Folder => path.is_dir(),
            PathKind::File | PathKind::Image | PathKind::Archive | PathKind::ModProfile => path.is_file(),
        }
    });

    files.on_shorten(|path, max| shorten(path.as_str(), max.max(0) as usize).into());
}

// [PRIVATE]
fn pick(start: &str, kind: PathKind) -> Option<std::path::PathBuf> {
    let mut dialog = rfd::FileDialog::new();
    let start = Path::new(start);
    let folder = if start.is_dir() { Some(start) } else { start.parent().filter(|p| p.is_dir()) };
    if let Some(folder) = folder {
        dialog = dialog.set_directory(folder);
    }
    match kind {
        PathKind::Folder => dialog.pick_folder(),
        PathKind::File => dialog.pick_file(),
        PathKind::Image => dialog.add_filter("Images", &["png", "jpg", "jpeg", "webp"]).pick_file(),
        PathKind::Archive => dialog.add_filter("Archives", &["zip", "7z", "rar"]).pick_file(),
        PathKind::ModProfile => dialog.add_filter("Mod profiles", &["auprofile", "zip"]).pick_file(),
    }
}

fn shorten(path: &str, max: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if max < 8 || chars.len() <= max {
        return path.to_string();
    }
    let keep = max - 1;
    let mut head = keep * 2 / 5;
    let mut tail = keep - head;
    let tail_slice = &chars[chars.len() - tail..];
    if let Some(i) = tail_slice.iter().position(|c| *c == '\\' || *c == '/') {
        if i < tail / 2 {
            tail -= i;
            head += i;
        }
    }
    let head: String = chars[..head].iter().collect();
    let tail: String = chars[chars.len() - tail..].iter().collect();
    format!("{head}…{tail}")
}

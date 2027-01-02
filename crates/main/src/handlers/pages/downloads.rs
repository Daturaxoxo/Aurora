use super::mods::{self, open_folder};
use crate::handlers::browser::api;
use crate::handlers::browser::installer::{self, Job, Target};
use crate::library::helpers::{model, size_text, update};
use crate::library::images;
use crate::{Download, DownloadKind, DownloadState, Downloads, MainWindow};
use slint::{ComponentHandle, Image, Model};
use std::cell::RefCell;
use std::collections::HashMap;

const THUMBNAIL: f32 = 64.0;

thread_local! {
    static THUMBNAILS: RefCell<HashMap<u64, Image>> = RefCell::default();
}

// [PUBLIC]
pub fn register(w: &MainWindow) {
    let downloads = w.global::<Downloads>();
    downloads.on_pause(handler!(w, |index| edit(w, index, installer::pause)));
    downloads.on_resume(handler!(w, |index| edit(w, index, installer::resume)));
    downloads.on_retry(handler!(w, |index| edit(w, index, installer::retry)));
    downloads.on_cancel(handler!(w, |index| edit(w, index, installer::cancel)));
    downloads.on_remove(handler!(w, |index| edit(w, index, installer::cancel)));
    downloads.on_clear_finished(installer::clear_finished);
    downloads.on_open_folder(handler!(w, |index| edit(w, index, |id| {
        let job = installer::jobs().into_iter().find(|job| job.id == id);
        if let Some(path) = job.and_then(|job| job.path) {
            open_folder(w, &path);
        }
    })));
    downloads.on_view_mod(handler!(w, |index| edit(w, index, |id| {
        let job = installer::jobs().into_iter().find(|job| job.id == id);
        if let Some((game, path)) = job.and_then(|job| Some((job.game, job.path?))) {
            mods::view(w, game, path);
        }
    })));
}

pub fn refresh(w: &MainWindow) {
    let downloads = w.global::<Downloads>();
    let jobs = installer::jobs();
    THUMBNAILS.with_borrow_mut(|thumbnails| {
        thumbnails.retain(|id, _| jobs.iter().any(|job| job.id == *id))
    });
    let rows: Vec<_> = jobs.iter().rev().map(|job| row(w, job)).collect();
    let finished =
        |row: &&Download| matches!(row.state, DownloadState::Completed | DownloadState::Failed);
    downloads.set_finished(rows.iter().filter(finished).count() as i32);
    let working =
        |row: &&Download| matches!(row.state, DownloadState::Downloading | DownloadState::Installing);
    downloads.set_working(rows.iter().filter(working).count() as i32);
    let items = downloads.get_items();
    if items
        .iter()
        .map(|item| item.id)
        .eq(rows.iter().map(|row| row.id.clone()))
    {
        update(&items, |index, item| *item = rows[index as usize].clone());
    } else {
        downloads.set_items(model(rows));
    }
}

// [PRIVATE]
fn edit(w: &MainWindow, index: i32, change: impl Fn(u64)) {
    let item = w.global::<Downloads>().get_items().row_data(index as usize);
    if let Some(id) = item.and_then(|item| item.id.parse().ok()) {
        change(id);
    }
}

fn row(w: &MainWindow, job: &Job) -> Download {
    Download {
        id: job.id.to_string().into(),
        name: job.source.name.as_str().into(),
        author: job.source.author.as_str().into(),
        kind: match job.target {
            Target::Mod { .. } => DownloadKind::Mod,
            Target::Addon(..) => DownloadKind::Addon,
        },
        thumbnail: thumbnail(w, job),
        state: job.state,
        progress: job.received as f32 / job.total.max(1) as f32,
        size: size_text(job.total).into(),
        speed: if job.speed > 0 {
            format!("{}/s", size_text(job.speed)).into()
        } else {
            Default::default()
        },
        error: job.error.as_str().into(),
    }
}

fn thumbnail(w: &MainWindow, job: &Job) -> Image {
    if let Some(picture) = THUMBNAILS.with_borrow(|thumbnails| thumbnails.get(&job.id).cloned()) {
        return picture;
    }
    THUMBNAILS.with_borrow_mut(|thumbnails| thumbnails.insert(job.id, Image::default()));
    if !job.source.thumbnail.is_empty() {
        let load = match job.target {
            Target::Mod { .. } => api::picture,
            Target::Addon(..) => api::addon_picture,
        };
        
        let (id, url, scale, weak) = (
            job.id,
            job.source.thumbnail.clone(),
            w.window().scale_factor(),
            w.as_weak(),
        );
        std::thread::spawn(move || {
            let Some(picture) = load(&url) else {
                return;
            };
            let picture = images::frame(&picture, THUMBNAIL, THUMBNAIL, scale);
            let _ = weak.upgrade_in_event_loop(move |w| {
                THUMBNAILS.with_borrow_mut(|thumbnails| {
                    thumbnails.insert(id, Image::from_rgba8(picture))
                });
                refresh(&w);
            });
        });
    }
    Image::default()
}

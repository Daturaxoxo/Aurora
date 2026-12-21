use crate::bridge::{Bridge, PopupSpec, engine};
use crate::runtime;
use crate::translations::tr;
use crate::{CheckboxItem, MainWindow};
use log::*;
use shared::classes::games::launch::EpicFrontend;
use shared::config::{self, ProfileKey, ProfilePatch};
use slint::Model as _;
use std::sync::Mutex;

pub const POPUP_ID: &str = "epic-frontend";

static PENDING: Mutex<Option<bool>> = Mutex::new(None);

pub fn prompt(window: &slint::Weak<MainWindow>, with_mods: bool) {
    let name = runtime::get()
        .map(|r| r.snapshot().game.descriptor().display_name)
        .unwrap_or_default();
    *PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(with_mods);
    Bridge::show_popup_spec(
        window,
        PopupSpec {
            id: POPUP_ID.to_owned(),
            title: tr("popup.epic-frontend.title"),
            message: tr("popup.epic-frontend.message").replace("{0}", name),
            confirm_label: tr("popup.epic-frontend.heroic"),
            alt_label: tr("popup.epic-frontend.epic"),
            checkboxes: vec![CheckboxItem {
                label: tr("popup.epic-frontend.remember").into(),
                required: false,
                checked: false,
            }],
            ..PopupSpec::default()
        },
    );
}

pub fn choose(window: &slint::Weak<MainWindow>, frontend: EpicFrontend) {
    let Some(with_mods) = PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
    else {
        debug!("No launch is waiting for a launcher choice");
        return;
    };
    let remember = window
        .upgrade()
        .and_then(|w| w.get_popup_checkboxes().row_data(0))
        .is_some_and(|item| item.checked);
    if remember {
        save(window, frontend);
    }
    info!("Launching with the {} launcher", frontend.as_str());
    Bridge::finish_launch(window, engine::launch_via(with_mods, frontend));
}

pub fn cancel() {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

pub fn save(window: &slint::Weak<MainWindow>, frontend: EpicFrontend) {
    let Some(game) = runtime::get().ok().map(|r| r.snapshot().game) else {
        return;
    };
    let patch = ProfilePatch::new().set(ProfileKey::LinuxEpicLauncher, frontend.as_str());
    match config::update_profile(&game.descriptor().id, &patch) {
        Ok(()) => {
            if let Some(w) = window.upgrade() {
                w.set_epic_frontend_index(index_of(Some(frontend)));
            }
        }
        Err(e) => error!("Could not remember the launcher choice: {e:#}"),
    }
}

pub const fn index_of(frontend: Option<EpicFrontend>) -> i32 {
    match frontend {
        None => 0,
        Some(EpicFrontend::Epic) => 1,
        Some(EpicFrontend::Heroic) => 2,
    }
}

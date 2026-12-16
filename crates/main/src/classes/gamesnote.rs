use crate::MainWindow;
use crate::bridge::PopupSpec;
use crate::classes::oneclick::OneClickHandler;
use crate::translations::tr;
use shared::config::{self, key};
use std::cell::RefCell;
use std::time::Duration;
pub const POPUP_ID: &str = "startup-games-warning";
const POLL_INTERVAL: Duration = Duration::from_millis(500);

thread_local! {
    static PROMPT_TIMER: RefCell<Option<slint::Timer>> = const { RefCell::new(None) };
}

pub fn prompt_on_startup(window: &slint::Weak<MainWindow>) {
    if config::get(key::STARTUP_GAMES_WARNING).as_bool() == Some(true) {
        return;
    }

    let window = window.clone();
    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, POLL_INTERVAL, move || {
        let Some(w) = window.upgrade() else {
            return;
        };
        if w.get_popup_active()
            || w.get_progress_overlay_active()
            || OneClickHandler::request_active()
        {
            return;
        }

        PopupSpec {
            id: POPUP_ID.to_owned(),
            title: tr("popup.games-note.title"),
            message: tr("popup.games-note.message"),
            ..PopupSpec::default()
        }
        .apply(&w);
    });

    PROMPT_TIMER.with(|slot| *slot.borrow_mut() = Some(timer));
}

pub fn dismiss() {
    config::set(key::STARTUP_GAMES_WARNING, true);

    PROMPT_TIMER.with(|slot| {
        if let Some(timer) = slot.borrow().as_ref() {
            timer.stop();
        }
    });
}

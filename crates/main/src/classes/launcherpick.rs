use crate::MainWindow;
use crate::bridge::{Bridge, PopupSpec, engine};
use crate::runtime;
use crate::translations::tr;
use log::*;
use shared::classes::games::Game;
use shared::config::{ConfigChange, ProfileKey, ProfilePatch};
pub const POPUP_ID: &str = "launcher-missing";
pub fn prompt(window: &slint::Weak<MainWindow>, game: &dyn Game, file: &str) {
    let fill = |key: &str| {
        tr(key)
            .replace("{0}", file)
            .replace("{1}", game.descriptor().display_name)
    };
    Bridge::show_popup_spec(
        window,
        PopupSpec {
            id: POPUP_ID.to_owned(),
            kind: "warning".to_owned(),
            title: fill("popup.launcher-missing.title"),
            message: fill("popup.launcher-missing.message"),
            confirm_label: tr("settings.game-directory.browse"),
            ..PopupSpec::default()
        },
    );
}
pub fn browse(window: &slint::Weak<MainWindow>) {
    let Some((game, file)) = engine::missing_launcher() else {
        debug!("The launcher is no longer missing, nothing to browse for");
        return;
    };
    let window = window.clone();
    std::thread::spawn(move || {
        let Some(picked) = rfd::FileDialog::new()
            .set_title(file)
            .add_filter(file, &["exe"])
            .pick_file()
        else {
            info!("Browsing for {file} was cancelled");
            return;
        };

        let name = game.descriptor().display_name;
        let toast = |key: &str, kind: &str| {
            let text = tr(key).replace("{0}", file).replace("{1}", name);
            Bridge::show_toast(&window, &text, kind);
        };
        if !game.launcher().is_some_and(|l| l.is_launcher(&picked)) {
            warn!("{} is not the {name} launcher", picked.display());
            toast("toast.launcher-invalid", "error");
            return;
        }

        info!("Using {} to launch {name}", picked.display());
        let change = ConfigChange::new().profile(
            &game.descriptor().id,
            ProfilePatch::new().set(
                ProfileKey::LauncherPath,
                picked.to_string_lossy().into_owned(),
            ),
        );
        match runtime::get().and_then(|r| r.reconfigure(change)) {
            Ok(_) => toast("toast.launcher-selected", "success"),
            Err(e) => {
                error!("Could not save the {name} launcher: {e:#}");
                Bridge::show_toast(&window, &format!("{e:#}"), "error");
            }
        }
    });
}

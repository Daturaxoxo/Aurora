pub mod engine;
use crate::classes::pages::addons::AddonsHandler;
use crate::classes::pages::games::GamesHandler;
use crate::classes::pages::modmanager::ModManagerHandler;
use crate::classes::pages::modules::ModulesHandler;
use crate::classes::pages::screenshots::ScreenshotHandler;
use crate::classes::pages::settings::SettingsHandler;
use crate::classes::theme::ThemeHandler;
use crate::runtime::{self, GameContext, RuntimeEvent, SearchOutcome, TransitionKind, startup};
use crate::translations::tr;
use crate::{
    CheckboxItem, LaunchState, MainWindow, PopupDetail,
    classes::{instance, updater},
};
use anyhow::{Result, anyhow};
use backend::engine::contract::{NotificationKind, Readiness, SessionExit};
use backend::handler::EngineEvent;
use log::*;
use shared::classes::games::{Game, identity::GameId};
use shared::config::{self, key};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, mpsc};

fn checksum_mismatch_message(game_version: Option<&str>) -> String {
    let message = tr("popup.checksum-mismatch.message");
    match game_version {
        Some(v) => format!(
            "{message}\n\n{}",
            tr("popup.checksum-mismatch.game-version").replace("{0}", v)
        ),
        None => message,
    }
}

const INIT_WARNINGS: &[(&str, &str)] = &[
    (
        "None of the expected launchers were found",
        "Invalid game installation: no game markers were found.",
    ),
    (
        "Game path not found",
        "Your game path couldn't be found, set it manually in the settings.",
    ),
    (
        "Aurora couldn't find the game path",
        "Your game path couldn't be found, set it manually in the settings.",
    ), // dont ask me why there are 2. -daturas
];

pub fn init_warning(msg: &str) -> Option<&'static str> {
    INIT_WARNINGS
        .iter()
        .find(|(needle, _)| msg.contains(needle))
        .map(|(_, warning)| *warning)
}

#[derive(Default)]
pub struct PopupSpec {
    pub id: String,
    pub title: String,
    pub message: String,
    pub kind: String,
    pub subtitle: String,
    pub subject: String,
    pub subject_note: String,
    pub details: Vec<(String, String)>,
    pub notice: String,
    pub confirm_label: String,
    pub alt_label: String,
    pub checkboxes: Vec<CheckboxItem>,
    pub escape_locked: bool,
}

impl PopupSpec {
    pub fn apply(self, w: &MainWindow) {
        let details: Vec<PopupDetail> = self
            .details
            .into_iter()
            .map(|(label, value)| PopupDetail {
                label: label.into(),
                value: value.into(),
            })
            .collect();

        w.set_popup_id(self.id.into());
        w.set_popup_title(self.title.into());
        w.set_popup_message(self.message.into());
        w.set_popup_kind(if self.kind.is_empty() {
            "info".into()
        } else {
            self.kind.into()
        });
        w.set_popup_subtitle(self.subtitle.into());
        w.set_popup_subject(self.subject.into());
        w.set_popup_subject_note(self.subject_note.into());
        w.set_popup_details(slint::ModelRc::new(slint::VecModel::from(details)));
        w.set_popup_notice(self.notice.into());
        w.set_popup_confirm_label(self.confirm_label.into());
        w.set_popup_alt_label(self.alt_label.into());
        w.set_popup_escape_locked(self.escape_locked);
        w.set_popup_confirm_delay(0);
        w.set_popup_required_count(0);
        w.set_popup_checkboxes(slint::ModelRc::new(slint::VecModel::from(self.checkboxes)));
        w.set_popup_active(true);
    }
}

pub struct Bridge;

impl Bridge {
    pub fn game_busy() -> bool {
        engine::session_active()
    }

    pub fn quick_start() -> Result<()> {
        let events = runtime::start()?;
        let result = Self::quick_start_session(&events);
        runtime::shutdown();
        result
    }

    fn quick_start_session(events: &mpsc::Receiver<RuntimeEvent>) -> Result<()> {
        let runtime = runtime::get()?;
        let mut context = startup::initialize()
            .map_err(|e| anyhow!("Quick start failed: engine could not initialise: {e}"))?;
        while runtime.searching() && events.recv().is_ok() {}
        if let Some(current) = runtime.snapshot().context {
            context = current;
        }
        if context.readiness() != Readiness::Ready {
            return Err(anyhow!(
                "Quick start failed: engine could not initialise: no game installation"
            ));
        }
        info!("Quick start: engine ready for {}", context.tag());
        engine::launch(true)?;
        instance::serve_quick_start();
        Self::quick_start_events(events)
    }

    fn quick_start_events(events: &mpsc::Receiver<RuntimeEvent>) -> Result<()> {
        for event in events {
            let RuntimeEvent::Engine(event) = event else {
                continue;
            };
            match event {
                EngineEvent::Launched(outcome) => match outcome.result {
                    Ok(()) => info!("Quick start: launcher opened, waiting for the game to exit"),
                    Err(e) => return Err(anyhow!("Quick start launch failed: {e}")),
                },
                EngineEvent::SessionClosed(outcome)
                    if matches!(outcome.result, Ok(SessionExit::Stopped)) =>
                {
                    info!("Quick start: stopped for another instance, cleaning up");
                    engine::sanitize()?;
                }
                EngineEvent::Sanitized(outcome) => return outcome.result,
                EngineEvent::SessionClosed(_) => {
                    info!("Quick start: game closed and clean-up finished, exiting");
                    return Ok(());
                }
                EngineEvent::Notification { kind, text, .. } => match kind {
                    NotificationKind::Error => error!("Quick start: {text}"),
                    NotificationKind::Warning => warn!("Quick start: {text}"),
                    NotificationKind::Success => info!("Quick start: {text}"),
                },
                EngineEvent::EverlightFatal { message, .. } => {
                    error!("Quick start: Everlight fatal error, game was closed: {message}");
                }
                EngineEvent::ChecksumMismatch { game_version, .. } => error!(
                    "Quick start: game version mismatch (game is on {}), Aurora needs an update",
                    game_version.as_deref().unwrap_or("<unknown>")
                ),
                EngineEvent::EverlightTimeout { .. } => {
                    error!(
                        "Quick start: Everlight produced no log within the timeout, game was \
                         closed. Try switching engine methods in settings."
                    );
                }
                EngineEvent::Configured(_) | EngineEvent::Validated(_) | EngineEvent::Killed(_) => {
                }
            }
        }
        Err(anyhow!("engine event channel closed unexpectedly"))
    }

    pub fn report_configure(window: &slint::Weak<MainWindow>, result: Result<()>) {
        let Err(e) = result else { return };
        let msg = e.to_string();
        if let Some(warning) = init_warning(&msg) {
            warn!("Engine failed to initialise: {msg}");
            Self::show_toast(window, warning, "warning");
        } else {
            error!("Engine failed to initialise: {msg}");
            Self::show_toast(
                window,
                &format!("Engine error: {msg}\nCheck your game path in Settings."),
                "error",
            );
        }
    }

    pub fn setup(window: &slint::Weak<MainWindow>) {
        let events = match runtime::start() {
            Ok(events) => events,
            Err(e) => {
                error!("Failed to start the game runtime: {e}");
                updater::UpdateHandler::runtime_initialized(window, Err(e));
                return;
            }
        };

        if let Some(w) = window.upgrade() {
            w.set_launch_disabled(true);
        }

        if let Some(w) = window.upgrade() {
            let w_launch = window.clone();
            w.on_launch_clicked(move || Self::launch_clicked(&w_launch, true));
            let w_launch = window.clone();
            w.on_launch_without_mods_clicked(move || Self::launch_clicked(&w_launch, false));
        }

        let w = window.clone();
        std::thread::spawn(move || {
            let initialized = startup::initialize().map(|_| ());
            if let Err(e) = &initialized {
                debug!("Startup preparation failed: {e:#}");
            }
            updater::UpdateHandler::runtime_initialized(&w, initialized);
            shared::api::ccu::spawn();

            for event in events {
                match event {
                    RuntimeEvent::Engine(event) => Self::handle_event(&w, event),
                    RuntimeEvent::Committed {
                        kind,
                        context,
                        notice,
                    } => Self::committed(&w, kind, &context, notice),
                    RuntimeEvent::Failed {
                        kind,
                        error,
                        degraded,
                        context,
                    } => Self::failed(&w, kind, &error, degraded, context.as_deref()),
                    RuntimeEvent::SearchStarted => {
                        Self::refresh_searching(&w);
                        Self::show_toast(&w, &tr("toast.game-searching"), "info");
                    }
                    RuntimeEvent::SearchStopped => Self::refresh_searching(&w),
                    RuntimeEvent::SearchFinished { game, outcome } => {
                        Self::search_finished(&w, game, outcome);
                    }
                }
            }
        });
    }

    fn launch_clicked(window: &slint::Weak<MainWindow>, with_mods: bool) {
        #[cfg(target_os = "linux")]
        if engine::epic_frontend().is_none() {
            crate::classes::heroicpick::prompt(window, with_mods);
            return;
        }
        Self::finish_launch(window, engine::launch(with_mods));
    }

    pub fn finish_launch(window: &slint::Weak<MainWindow>, result: Result<()>) {
        if let Err(e) = result {
            if let Some((game, file)) = engine::missing_launcher() {
                warn!("Launch failed: {e}");
                crate::classes::launcherpick::prompt(window, game, file);
                return;
            }
            error!("Launch failed: {e}");
            Self::show_toast(window, &e.to_string(), "error");
            return;
        }

        let w = window.clone();
        slint::invoke_from_event_loop(move || {
            if let Some(w) = w.upgrade() {
                w.set_launch_state(LaunchState::Launching);
                w.set_launch_disabled(true);
            }
        })
        .ok();
    }

    fn refresh_searching(window: &slint::Weak<MainWindow>) {
        let w = window.clone();
        slint::invoke_from_event_loop(move || {
            if let Some(w) = w.upgrade() {
                w.set_game_searching(
                    runtime::get().is_ok_and(super::runtime::GameRuntime::searching),
                );
            }
        })
        .ok();
    }

    fn search_finished(
        window: &slint::Weak<MainWindow>,
        game: &'static dyn Game,
        outcome: SearchOutcome,
    ) {
        Self::refresh_searching(window);
        let d = game.descriptor();
        match outcome {
            SearchOutcome::Found => Self::show_toast(
                window,
                &tr("toast.game-found").replace("{0}", d.display_name),
                "success",
            ),
            SearchOutcome::NotFound => {
                Self::report_configure(window, Err(anyhow!("Game path not found")));
            }
            SearchOutcome::Cancelled | SearchOutcome::Failed => {
                debug!("The search for {} ended: {outcome:?}", d.id);
            }
        }
    }

    fn invoke_current(
        window: &slint::Weak<MainWindow>,
        generation: u64,
        f: impl FnOnce(&MainWindow) + Send + 'static,
    ) {
        let w = window.clone();
        slint::invoke_from_event_loop(move || {
            if !runtime::is_current_generation(generation) {
                debug!("Skipped a UI update for superseded generation #{generation}");
                return;
            }
            if let Some(w) = w.upgrade() {
                f(&w);
            }
        })
        .ok();
    }

    fn committed(
        w: &slint::Weak<MainWindow>,
        kind: TransitionKind,
        context: &Arc<GameContext>,
        notice: Option<String>,
    ) {
        info!("Runtime committed {} ({kind:?})", context.tag());
        if let Some(notice) = notice {
            Self::report_configure(w, Err(anyhow!(notice)));
        }

        let ready = context.readiness() == Readiness::Ready;
        let root = context
            .installation()
            .map(|facts| facts.root().to_string_lossy().into_owned());
        Self::invoke_current(w, context.generation(), move |w| {
            if let Some(root) = root {
                w.set_game_directory(root.into());
            }
            if updater::UpdateHandler::ui_locked() {
                info!("Runtime committed while an update holds the UI lock");
                return;
            }
            w.set_launch_state(LaunchState::Launch);
            w.set_launch_disabled(!ready);
        });

        Self::context_changed(w, kind, context);
        AddonsHandler::context_committed(w, context.id());
    }

    fn context_changed(
        w: &slint::Weak<MainWindow>,
        kind: TransitionKind,
        context: &Arc<GameContext>,
    ) {
        let switched = kind == TransitionKind::Switch;

        let ui_context = context.clone();
        Self::invoke_current(w, context.generation(), move |w| {
            GamesHandler::refresh(w);
            SettingsHandler::apply_context(w, &ui_context);
            crate::classes::pages::apply_capabilities(w, ui_context.game());
            if switched {
                ThemeHandler::game_changed(&slint::ComponentHandle::as_weak(w));
                w.set_show_menu(false);
                w.set_show_addons(false);
                w.set_show_modules(false);
                w.set_show_lua_scripts(false);
                w.set_show_screenshots(false);
                w.set_show_mod_manager(false);
                w.set_show_gb_browser(false);
                crate::classes::pages::gbbrowser::GbBrowserHandler::reset(w);
            }
        });

        Self::reload_pages(w, context);
        if switched {
            let name = context.game().descriptor().display_name;
            Self::show_toast(
                w,
                &tr("toast.game-switched").replace("{0}", name),
                "success",
            );
        }
    }

    fn reload_pages(w: &slint::Weak<MainWindow>, context: &GameContext) {
        static APPLIED: Mutex<Option<(GameId, Option<PathBuf>, u64)>> = Mutex::new(None);

        let root = context.installation().map(|i| i.root().to_path_buf());
        let previous = APPLIED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace((context.id().clone(), root.clone(), context.generation()));
        if previous
            .as_ref()
            .is_some_and(|(_, _, generation)| *generation == context.generation())
        {
            return;
        }
        let changed =
            previous.is_none_or(|(id, previous, _)| id != *context.id() || previous != root);

        debug!("Reloading the page models for {}", context.tag());
        if changed {
            AddonsHandler::reload(w);
        }
        if changed || root.is_some() {
            ModManagerHandler::reload(w);
        }
        ScreenshotHandler::reload(w);
        ModulesHandler::reload(w);
        Self::invoke_current(w, context.generation(), |w| {
            crate::classes::pages::lua::LuaScriptsHandler::reload(w);
        });
    }

    fn failed(
        w: &slint::Weak<MainWindow>,
        kind: TransitionKind,
        error: &str,
        degraded: bool,
        context: Option<&GameContext>,
    ) {
        Self::report_configure(w, Err(anyhow!(error.to_string())));
        slint::invoke_from_event_loop({
            let w = w.clone();
            move || {
                if let Some(w) = w.upgrade() {
                    GamesHandler::refresh(&w);
                }
            }
        })
        .ok();
        let Some(context) = context else {
            if degraded {
                let w = w.clone();
                slint::invoke_from_event_loop(move || {
                    if let Some(w) = w.upgrade()
                        && !updater::UpdateHandler::ui_locked()
                    {
                        w.set_launch_disabled(true);
                    }
                })
                .ok();
            }
            return;
        };

        info!("Runtime kept {} after a failed {kind:?}", context.tag());
        Self::reload_pages(w, context);
        AddonsHandler::context_committed(w, context.id());
        let ready = context.readiness() == Readiness::Ready && !degraded;
        let root = context
            .installation()
            .map(|facts| facts.root().to_string_lossy().into_owned());
        Self::invoke_current(w, context.generation(), move |w| {
            if let Some(root) = root {
                w.set_game_directory(root.into());
            }
            if !updater::UpdateHandler::ui_locked() {
                w.set_launch_disabled(!ready);
            }
        });
    }

    fn handle_event(w: &slint::Weak<MainWindow>, event: EngineEvent) {
        let generation = event.tag().generation;
        let w = w.clone();
        match event {
            EngineEvent::Configured(outcome) => {
                warn!("The configure reply for {} reached the bridge", outcome.tag);
            }
            EngineEvent::Launched(outcome) => match outcome.result {
                Ok(()) => {
                    let game = runtime::get().ok().map(|r| r.snapshot().game);
                    let opens_launcher = game
                        .and_then(engine::start_method)
                        .is_none_or(|method| method.opens_launcher);
                    let toast_key = if opens_launcher {
                        "toast.launcher-opened"
                    } else {
                        "toast.launch-direct"
                    };
                    let name = game.map_or("", |game| game.descriptor().display_name);
                    let toast = crate::translations::tr(toast_key).replace("{0}", name);
                    Self::show_toast(&w, &toast, "success");
                    Self::invoke_current(&w, generation, |w| {
                        w.set_launch_state(LaunchState::Running);
                    });

                    if config::get(key::UI_MINIMIZATION).as_bool().unwrap_or(true) {
                        crate::classes::tray::activate(&w, true);
                    }
                }
                Err(e) => {
                    Self::show_toast(&w, &e.to_string(), "error");
                    Self::invoke_current(&w, generation, |w| {
                        if updater::UpdateHandler::ui_locked() {
                            info!("Launch failed while an update holds the UI lock");
                            return;
                        }
                        w.set_launch_state(LaunchState::Launch);
                        w.set_launch_disabled(false);
                    });
                }
            },
            EngineEvent::SessionClosed(_) => {
                crate::classes::ingame::session_closed();
                crate::classes::tray::deactivate(&w);
                let w_ui = w.clone();
                slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_ui.upgrade() {
                        ModManagerHandler::game_closed(&w);
                    }
                })
                .ok();
                Self::invoke_current(&w, generation, |w| {
                    if updater::UpdateHandler::ui_locked() {
                        info!("Game closed while an update holds the UI lock");
                        return;
                    }
                    w.set_launch_state(LaunchState::Launch);
                    w.set_launch_disabled(false);
                });
                Self::show_toast(&w, "Game closed.", "success");
            }
            EngineEvent::Validated(outcome) => match outcome.result {
                Ok(report) if report.missing.is_empty() => {
                    info!("Validation passed, all required files are present");
                    Self::show_toast(
                        &w,
                        "Validation passed! All required files are present.",
                        "success",
                    );
                }
                Ok(report) => {
                    error!(
                        "Validation found missing files: {}",
                        report.missing.join(", ")
                    );
                    Self::show_toast(
                        &w,
                        &format!("Missing required files:\n{}", report.missing.join("\n")),
                        "error",
                    );
                }
                Err(e) => {
                    error!("Validate failed: {e}");
                    Self::show_toast(&w, &format!("Validation failed: {e}"), "error");
                }
            },
            EngineEvent::Sanitized(outcome) => {
                if let Err(e) = outcome.result {
                    error!("Sanitize failed: {e}");
                }
            }
            EngineEvent::Killed(outcome) => {
                if let Err(e) = outcome.result {
                    error!("Failed to kill the game processes: {e}");
                }
            }
            EngineEvent::Notification { kind, text, .. } => {
                Self::show_toast(&w, &text, kind.as_str());
            }
            EngineEvent::EverlightFatal { message, .. } => {
                Self::show_popup(
                    &w,
                    "everlight-fatal",
                    "Everlight fatal error",
                    &format!(
                        "Everlight ran into a fatal error and cannot continue this \
                         session:\n\n{message}\n\nThe game has been closed."
                    ),
                );
            }
            EngineEvent::EverlightTimeout { .. } => {
                Self::show_popup(
                    &w,
                    "everlight-timeout",
                    "Everlight did not start",
                    "Everlight did not produce a log file within 45 seconds, so the game \
                     has been closed.\n\nTry switching engine methods in Settings.",
                );
            }
            EngineEvent::ChecksumMismatch { game_version, .. } => {
                Self::show_popup(
                    &w,
                    "checksum-mismatch",
                    &tr("popup.checksum-mismatch.title"),
                    &checksum_mismatch_message(game_version.as_deref()),
                );
            }
        }
    }

    pub fn show_popup(window: &slint::Weak<MainWindow>, id: &str, title: &str, message: &str) {
        Self::show_popup_spec(
            window,
            PopupSpec {
                id: id.to_owned(),
                title: title.to_owned(),
                message: message.to_owned(),
                ..PopupSpec::default()
            },
        );
    }

    pub fn show_popup_spec(window: &slint::Weak<MainWindow>, spec: PopupSpec) {
        let w = window.clone();
        slint::invoke_from_event_loop(move || {
            if let Some(w) = w.upgrade() {
                spec.apply(&w);
            }
        })
        .ok();
    }

    // TODO: Refactor kind to an enum plz
    pub fn show_toast(window: &slint::Weak<MainWindow>, text: &str, kind: &str) {
        let text = text.to_string();
        let kind = kind.to_string();
        let w = window.clone();
        slint::invoke_from_event_loop(move || {
            if let Some(w) = w.upgrade() {
                w.set_toast_text(text.into());
                w.set_toast_kind(kind.into());
                w.set_toast_active(true);
            }
        })
        .ok();
    }
}

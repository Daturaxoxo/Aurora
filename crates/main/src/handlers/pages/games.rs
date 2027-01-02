use crate::handlers::{config, themes, toasts};
use crate::{
    Confirm, ConfirmKind, Game, GameState, Games, LaunchState, MainWindow, Navigation, Page,
    Strings, Theme, ToastKind, ToastStyle,
};
use engine::monitor::{self, GameStatus};
use engine::{Engine, launcher};
use log::*;
use shared::config::{File, key};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let games = main_window.global::<Games>();
    let model: Rc<VecModel<Game>> = Rc::new(games.get_supported().iter().collect());
    games.set_supported(ModelRc::from(model.clone()));
    sync(main_window, &model);
    load_art(main_window.as_weak());

    let weak = main_window.as_weak();
    monitor::start(move |id, status| {
        let _ = weak.upgrade_in_event_loop(move |w| apply_status(&w, id, status));
    });

    let weak = main_window.as_weak();
    games.on_switch(move |index| {
        static REQUEST: AtomicUsize = AtomicUsize::new(0);
        let Some(game) = model.row_data(index as usize) else {
            return;
        };
        if !selectable(&game) {
            warn!(
                "UI: {} can't be switched to (not ready or no engine)",
                game.id
            );
            return;
        }
        let request = REQUEST.fetch_add(1, Ordering::Relaxed) + 1;
        let id = game.id.to_string();
        if engine::active_id() == Some(id.as_str()) {
            return;
        }
        let weak = weak.clone();
        std::thread::spawn(move || {
            let file = File::game(&id);
            let first_run = !file.path().exists();
            shared::config::preload(file);
            let launch = File::launch(&id);
            shared::config::preload(launch.clone());
            let data = super::settings::read_launch(Some(launch));
            let _ = weak.upgrade_in_event_loop(move |w| {
                if REQUEST.load(Ordering::Relaxed) != request {
                    return;
                }
                config::save(&w, true);
                engine::set_active(&id);
                w.global::<Games>().set_active(index);
                config::reload_game(&w);
                super::settings::load_launch(&w, data);

                match w.global::<Navigation>().get_current() {
                    Page::LuaScripting => super::lua::refresh(&w),
                    Page::ThirdPartyModules => super::modules::refresh(&w),
                    Page::ModManager => super::mods::load(&w),
                    Page::Addons => super::addons::refresh(&w),
                    _ => {}
                }
                if first_run {
                    heads_up(&w, &id);
                }
            });
        });
    });

    let weak = main_window.as_weak();
    games.on_launch(move |id| {
        if let Some(engine) = engine::get(&id) {
            launch(weak.clone(), engine, false);
        }
    });
    let weak = main_window.as_weak();
    games.on_launch_anyway(move |id| {
        if let Some(engine) = engine::get(&id) {
            launch(weak.clone(), engine, true);
        }
    });
    let weak = main_window.as_weak();
    games.on_pick_launcher(move |id| {
        if let Some(engine) = engine::get(&id) {
            pick_launcher(weak.clone(), engine);
        }
    });
    games.on_stop(|id| {
        if let Some(engine) = engine::get(&id) {
            stop(engine);
        }
    });
    let weak = main_window.as_weak();
    main_window.on_launch(move || {
        if let Some(engine) = engine::active() {
            launch(weak.clone(), engine, false);
        }
    });
    main_window.on_stop(|| {
        if let Some(engine) = engine::active() {
            stop(engine);
        }
    });
}

// [PRIVATE]
fn load_art(window: slint::Weak<MainWindow>) {
    std::thread::spawn(move || {
        let decode = |bytes: &[u8], set: fn(&MainWindow, slint::Image)| {
            let image = match image::load_from_memory(bytes) {
                Ok(image) => image.into_rgb8(),
                Err(e) => {
                    warn!("Could not decode game background: {e}");
                    return;
                }
            };
            let pixels = slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(
                image.as_raw(),
                image.width(),
                image.height(),
            );
            let _ = window.upgrade_in_event_loop(move |w| set(&w, slint::Image::from_rgb8(pixels)));
        };
        
        decode(
            include_bytes!("../../../../frontend/assets/backgrounds/global/default.png"),
            |w, art| {
                w.global::<Theme>().set_aurora(art);
                themes::list(w);
                themes::apply(w);
            },
        );
        decode(
            include_bytes!("../../../../frontend/assets/backgrounds/nte/background.jpg"),
            |w, art| {
                w.global::<Games>().set_nte_art(art);
                themes::list(w);
                themes::apply(w);
            },
        );
        decode(
            include_bytes!("../../../../frontend/assets/backgrounds/sp/background.jpg"),
            |w, art| w.global::<Games>().set_sp_art(art),
        );
    });
}

fn launch(window: slint::Weak<MainWindow>, engine: &'static dyn Engine, allow_mismatch: bool) {
    std::thread::spawn(move || {
        if engine.launcher().is_some_and(|l| l.missing_launcher()) {
            let _ = window.upgrade_in_event_loop(move |w| ask_launcher(&w, engine.id()));
            return;
        }
        match launcher::launch(engine, false, allow_mismatch) {
            Ok(None) => {
                let _ = window.upgrade_in_event_loop(move |w| {
                    w.global::<Games>().set_waiting(engine.id().into())
                });
                while monitor::status(engine) == GameStatus::Launching {
                    std::thread::sleep(Duration::from_millis(250));
                }
                if monitor::status(engine) == GameStatus::Idle {
                    let _ = window.upgrade_in_event_loop(move |w| {
                        w.global::<Games>().set_waiting("".into());
                        let message = w.global::<Strings>().get_app_launch_timeout();
                        launch_failed(&w, engine.id(), &message);
                    });
                    return;
                }
                while !monitor::game_opened(engine) && monitor::status(engine) != GameStatus::Idle {
                    std::thread::sleep(Duration::from_millis(250));
                }
                let opened = monitor::game_opened(engine);
                let _ = window.upgrade_in_event_loop(move |w| {
                    w.global::<Games>().set_waiting("".into());
                    if opened {
                        super::home::record_launch(&w);
                    }
                });
            }
            Ok(Some(file)) => {
                let file = file.display().to_string();
                let _ = window.upgrade_in_event_loop(move |w| ask_mismatch(&w, engine.id(), &file));
            }
            Err(e) => {
                error!("Failed to launch: {e:#}");
                let message = format!("{e:#}");
                let _ = window
                    .upgrade_in_event_loop(move |w| launch_failed(&w, engine.id(), &message));
            }
        }
    });
}

fn launch_failed(main_window: &MainWindow, id: &'static str, message: &str) {
    toasts::show(
        main_window,
        ToastKind::Danger,
        ToastStyle::Card,
        &main_window.global::<Strings>().get_app_launch_failed(),
        message,
    );
    set_state(main_window, id, Some(LaunchState::Idle), LaunchState::Failed);
    let weak = main_window.as_weak();
    slint::Timer::single_shot(Duration::from_secs(5), move || {
        if let Some(w) = weak.upgrade() {
            set_state(&w, id, Some(LaunchState::Failed), LaunchState::Idle);
        }
    });
}

fn ask_mismatch(main_window: &MainWindow, id: &str, file: &str) {
    let strings = main_window.global::<Strings>();
    let confirm = main_window.global::<Confirm>();
    main_window.global::<Games>().set_mismatched(id.into());
    confirm.invoke_ask(
        51,
        ConfirmKind::Warning,
        strings.get_confirm_mismatch(),
        strings.get_confirm_mismatch_text(),
        strings.get_confirm_mismatch_button(),
    );
    confirm.set_note(file.into());
}

fn ask_launcher(main_window: &MainWindow, id: &str) {
    let strings = main_window.global::<Strings>();
    main_window.global::<Games>().set_launcherless(id.into());
    main_window.global::<Confirm>().invoke_ask(
        52,
        ConfirmKind::Warning,
        strings.get_confirm_launcher(),
        strings.get_confirm_launcher_text(),
        strings.get_confirm_launcher_button(),
    );
}

fn pick_launcher(window: slint::Weak<MainWindow>, engine: &'static dyn Engine) {
    std::thread::spawn(move || {
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Launcher.exe", &["exe"])
            .pick_file()
        else {
            return;
        };
        if !engine.launcher().is_some_and(|l| l.is_launcher(&file)) {
            warn!("{} is not the {engine} launcher", file.display());
            let _ = window.upgrade_in_event_loop(|w| {
                let strings = w.global::<Strings>();
                toasts::show(
                    &w,
                    ToastKind::Danger,
                    ToastStyle::Card,
                    &strings.get_confirm_launcher_wrong(),
                    &strings.get_confirm_launcher_wrong_text(),
                );
            });
            return;
        }
        info!("Using {} to launch {engine}", file.display());
        shared::config::set(&File::game(engine.id()), key::LAUNCHER_PATH, file);
        launch(window, engine, false);
    });
}

fn stop(engine: &'static dyn Engine) {
    std::thread::spawn(move || {
        if let Err(e) = monitor::stop(engine) {
            error!("Failed to stop {engine}: {e:#}");
        }
    });
}

fn apply_status(main_window: &MainWindow, id: &str, status: GameStatus) {
    let state = match status {
        GameStatus::Idle => LaunchState::Idle,
        GameStatus::Launching => LaunchState::Launching,
        GameStatus::Running => LaunchState::Running,
        GameStatus::Stopping => LaunchState::Stopping,
    };
    set_state(main_window, id, None, state);
}

fn set_state(main_window: &MainWindow, id: &str, from: Option<LaunchState>, state: LaunchState) {
    let games = main_window.global::<Games>();
    for model in [games.get_supported(), games.get_installed()] {
        let rows: Vec<(usize, Game)> = model
            .iter()
            .enumerate()
            .filter(|(_, game)| game.id == id && from.is_none_or(|from| game.launch_state == from))
            .collect();
        for (index, mut game) in rows {
            game.launch_state = state;
            model.set_row_data(index, game);
        }
    }
}

fn heads_up(main_window: &MainWindow, id: &str) {
    let mut seen: Vec<String> =
        shared::config::get(&File::State, key::GAMES_SEEN).unwrap_or_default();
    if seen.iter().any(|game| game == id) {
        return;
    }
    seen.push(id.to_string());
    shared::config::set(&File::State, key::GAMES_SEEN, seen);
    let strings = main_window.global::<Strings>();
    main_window.global::<Confirm>().invoke_ask(
        20,
        ConfirmKind::Info,
        strings.get_confirm_new_game(),
        strings.get_confirm_new_game_text(),
        strings.get_confirm_new_game_button(),
    );
}

fn selectable(game: &Game) -> bool {
    game.state == GameState::Installed && engine::get(&game.id).is_some()
}

fn sync(main_window: &MainWindow, model: &Rc<VecModel<Game>>) {
    let games = main_window.global::<Games>();
    let installed: VecModel<Game> = model.iter().filter(|game| game.state == GameState::Installed).collect();
    games.set_installed(ModelRc::new(installed));

    let stored = engine::active_id();
    let index = model
        .iter()
        .position(|game| selectable(&game) && Some(game.id.as_str()) == stored)
        .or_else(|| model.iter().position(|game| selectable(&game)));
    let chosen = index.and_then(|i| model.row_data(i));

    if let Some(game) = &chosen
        && Some(game.id.as_str()) != stored
    {
        engine::set_active(&game.id);
        config::reload_game(main_window);
    }
    games.set_active(index.map_or(-1, |i| i as i32));
}

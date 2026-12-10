use crate::handlers::config;
use crate::{Confirm, ConfirmKind, Game, GameState, Games, MainWindow, Strings};
use engine::{Engine, launcher};
use log::*;
use shared::config::{File, key};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;

// [PUBLIC]
pub fn register(main_window: &MainWindow) {
    let games = main_window.global::<Games>();
    let model: Rc<VecModel<Game>> = Rc::new(games.get_supported().iter().collect());
    games.set_supported(ModelRc::from(model.clone()));
    sync(main_window, &model);

    let weak = main_window.as_weak();
    games.on_switch(move |index| {
        let Some(w) = weak.upgrade() else { return };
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
        info!("UI: Trying to switch to game: {}", game.name);
        config::save(&w);
        engine::set_active(&game.id);
        w.global::<Games>().set_active(index);
        config::reload(&w);
        super::settings::load_launch(&w);
        super::lua::refresh(&w);
        super::modules::refresh(&w);
        super::addons::refresh(&w);
        heads_up(&w, &game.id);
    });

    let weak = main_window.as_weak();
    games.on_launch(move |id| {
        let Some(w) = weak.upgrade() else { return };
        let Some(engine) = engine::get(&id) else {
            return;
        };
        launch(&w, engine);
    });

    let weak = main_window.as_weak();
    main_window.on_launch(move || {
        let Some(w) = weak.upgrade() else { return };
        let Some(engine) = engine::active() else {
            return;
        };
        launch(&w, engine);
    });
}

// [PRIVATE]
fn launch(_main_window: &MainWindow, engine: &'static dyn Engine) {
    if let Err(e) = launcher::launch(engine) {
        // @daturas display a nice toast error here plz
        error!("Failed to launch: {e}");
    }
}

fn heads_up(main_window: &MainWindow, id: &str) {
    let mut seen: Vec<String> =
        shared::config::get(&File::State, key::GAMES_SEEN).unwrap_or_default();
    if seen.iter().any(|game| game == id) || File::game(id).path().exists() {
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

fn ready(state: GameState) -> bool {
    matches!(state, GameState::Installed | GameState::UpdateAvailable)
}

fn selectable(game: &Game) -> bool {
    ready(game.state) && engine::get(&game.id).is_some()
}

fn sync(main_window: &MainWindow, model: &Rc<VecModel<Game>>) {
    let games = main_window.global::<Games>();
    let installed: VecModel<Game> = model.iter().filter(|game| ready(game.state)).collect();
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
        config::reload(main_window);
    }
    games.set_active(index.map_or(-1, |i| i as i32));
}

use crate::handlers::config;
use crate::{Confirm, ConfirmKind, Game, GameState, Games, MainWindow, Strings};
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
        let Some(game) = model.row_data(index as usize).filter(|game| ready(game.state)) else { return };
        config::save(&w);
        w.global::<Games>().set_active(index);
        config::reload(&w);
        super::settings::load_launch(&w);
        super::lua::refresh(&w);
        heads_up(&w, &game.id);
    });
}

// [PRIVATE]
fn heads_up(main_window: &MainWindow, id: &str) {
    let mut seen: Vec<String> = shared::config::get(&File::State, key::GAMES_SEEN).unwrap_or_default();
    if seen.iter().any(|game| game == id) || File::game(id).path().exists() {
        return;
    }
    seen.push(id.to_string());
    shared::config::set(&File::State, key::GAMES_SEEN, seen);
    let strings = main_window.global::<Strings>();
    main_window.global::<Confirm>().invoke_ask(20, ConfirmKind::Info, strings.get_confirm_new_game(), strings.get_confirm_new_game_text(), strings.get_confirm_new_game_button());
}

fn ready(state: GameState) -> bool {
    matches!(state, GameState::Installed | GameState::UpdateAvailable)
}

fn sync(main_window: &MainWindow, model: &Rc<VecModel<Game>>) {
    let games = main_window.global::<Games>();
    let installed: VecModel<Game> = model.iter().filter(|game| ready(game.state)).collect();
    games.set_installed(ModelRc::new(installed));

    let active = games.get_active();
    let valid = active >= 0 && model.row_data(active as usize).is_some_and(|game| ready(game.state));
    if !valid {
        let first = model.iter().position(|game| ready(game.state)).map_or(-1, |i| i as i32);
        games.set_active(first);
    }
}

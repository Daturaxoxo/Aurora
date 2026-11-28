use crate::{Game, GameState, Games, MainWindow};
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
        if model.row_data(index as usize).is_some_and(|game| ready(game.state)) {
            w.global::<Games>().set_active(index);
        }
    });
}

// [PRIVATE]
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

use super::{Admission, GameContext, GameRuntime, Reconfigured, RuntimeEvent};
use log::*;
use shared::classes::games::Game;
use shared::config::{ConfigChange, ProfileKey, ProfilePatch};
use shared::pathfind::scan_for_installation;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchOutcome {
    Found,
    NotFound,
    Cancelled,
    Failed,
}

pub(super) struct Search {
    game: &'static dyn Game,
    cancel: Arc<AtomicBool>,
}

impl GameRuntime {
    pub fn searching(&self) -> bool {
        self.search
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    pub fn cancel_search(&self) {
        let search = self
            .search
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(search) = search {
            info!(
                "Stopping the search for {}",
                search.game.descriptor().id
            );
            search.cancel.store(true, Ordering::SeqCst);
            self.events.send(RuntimeEvent::SearchStopped).ok();
        }
    }

    pub(super) fn update_search(&'static self, context: &GameContext, start: bool) {
        let running = self
            .search
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|s| s.game.descriptor().id == *context.id());
        if running && context.installation().is_none() {
            return;
        }
        self.cancel_search();
        if start {
            self.start_search(context.game());
        }
    }

    fn start_search(&'static self, game: &'static dyn Game) {
        let cancel = Arc::new(AtomicBool::new(false));
        *self.search.lock().unwrap_or_else(PoisonError::into_inner) = Some(Search {
            game,
            cancel: cancel.clone(),
        });
        self.events.send(RuntimeEvent::SearchStarted).ok();

        let spawned = thread::Builder::new()
            .name("game-search".into())
            .spawn(move || {
                let outcome = match scan_for_installation(game, &cancel) {
                    _ if cancel.load(Ordering::SeqCst) => SearchOutcome::Cancelled,
                    Some(root) => self.use_found(game, &root, &cancel),
                    None => SearchOutcome::NotFound,
                };
                self.finish_search(game, &cancel, outcome);
            });
        if let Err(e) = spawned {
            error!("Could not start the search for {}: {e}", game.descriptor().id);
            self.cancel_search();
        }
    }

    fn use_found(
        &'static self,
        game: &'static dyn Game,
        root: &Path,
        cancel: &AtomicBool,
    ) -> SearchOutcome {
        let state = self
            .drained
            .wait_while(self.lock_state(), |s| {
                matches!(s.admission, Admission::Starting | Admission::Transitioning)
            })
            .unwrap_or_else(PoisonError::into_inner);
        drop(state);
        if cancel.load(Ordering::SeqCst) {
            return SearchOutcome::Cancelled;
        }

        let id = &game.descriptor().id;
        info!("Found {id} at {}", root.display());
        let change = ConfigChange::new().profile(
            id,
            ProfilePatch::new().set(ProfileKey::GamePath, root.to_string_lossy().into_owned()),
        );
        match self.reconfigure(change) {
            Ok(Reconfigured::Applied(_) | Reconfigured::Deferred) => SearchOutcome::Found,
            Err(e) => {
                warn!("Could not use {} for {id}: {e:#}", root.display());
                SearchOutcome::Failed
            }
        }
    }

    fn finish_search(
        &self,
        game: &'static dyn Game,
        cancel: &Arc<AtomicBool>,
        outcome: SearchOutcome,
    ) {
        {
            let mut search = self.search.lock().unwrap_or_else(PoisonError::into_inner);
            if search
                .as_ref()
                .is_some_and(|s| Arc::ptr_eq(&s.cancel, cancel))
            {
                search.take();
            }
        }
        self.events
            .send(RuntimeEvent::SearchFinished { game, outcome })
            .ok();
    }
}

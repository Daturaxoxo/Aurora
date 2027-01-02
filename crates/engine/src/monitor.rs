use crate::{ENGINES, Engine, Launcher, Region};

use anyhow::{Context, Result, anyhow};
use log::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{Process, ProcessRefreshKind, ProcessesToUpdate, System};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
const SPAWN_GRACE: Duration = Duration::from_secs(30);
const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum GameStatus {
    #[default]
    Idle,
    Launching,
    Running,
    Stopping,
}

#[derive(Default)]
struct Tracked {
    status: GameStatus,
    ours: bool,
    opened: bool,
    since: Option<Instant>,
}

type Listener = Box<dyn Fn(&'static str, GameStatus) + Send>;

static TRACKED: LazyLock<Mutex<HashMap<&'static str, Tracked>>> = LazyLock::new(Default::default);
static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

// [PUBLIC]
pub fn start(listener: impl Fn(&'static str, GameStatus) + Send + 'static) {
    let mut slot = LISTENER.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_some() {
        warn!("Game monitor is already running");
        return;
    }
    *slot = Some(Box::new(listener));
    drop(slot);

    if let Err(e) = thread::Builder::new()
        .name("game-monitor".into())
        .spawn(watch)
    {
        error!("Failed to start the game monitor: {e}");
    }
}

pub fn status(engine: &dyn Engine) -> GameStatus {
    tracked()
        .get(engine.id())
        .map(|t| t.status)
        .unwrap_or_default()
}

pub fn game_opened(engine: &dyn Engine) -> bool {
    tracked().get(engine.id()).is_some_and(|t| t.opened)
}

pub fn is_running(engine: &dyn Engine) -> Result<bool> {
    let launcher = engine
        .launcher()
        .with_context(|| format!("{engine} does not support launching"))?;
    let mut system = System::new().map_err(|e| anyhow!("failed to read processes: {e}"))?;
    refresh(&mut system);
    let names = launcher.game_processes(region(engine));
    Ok(matching(&system, &names).next().is_some())
}

pub fn stop(engine: &dyn Engine) -> Result<()> {
    let launcher = engine
        .launcher()
        .with_context(|| format!("{engine} does not support launching"))?;
    let stopping = update(engine.id(), |t| {
        (t.status == GameStatus::Running).then(|| {
            t.since = Some(Instant::now());
            GameStatus::Stopping
        })
    });
    if !stopping {
        return Err(anyhow!("{engine} is not running"));
    }

    let mut system = System::new().map_err(|e| anyhow!("failed to read processes: {e}"))?;
    refresh(&mut system);
    let names = launcher.game_processes(region(engine));
    #[cfg(windows)]
    {
        let pids = matching(&system, &names)
            .map(|p| p.pid().as_u32())
            .collect();
        let launcher = engine
            .install_dir()
            .and_then(|root| launcher.find_launcher(&root));

        let action = ipc::Action::Stop { pids, launcher };
        if let Err(e) = crate::deployment::request(engine.id(), action, &[]) {
            update(engine.id(), |t| {
                (t.status == GameStatus::Stopping).then_some(GameStatus::Running)
            });
            return Err(e);
        }
    }

    #[cfg(not(windows))]
    for process in matching(&system, &names) {
        let name = process.name().to_string_lossy();
        if process.kill() {
            info!("Killed {name} ({})", process.pid());
        } else {
            warn!("Failed to kill {name} ({})", process.pid());
        }
    }
    Ok(())
}

// [CRATE]
pub(crate) fn begin_launch(engine: &dyn Engine) -> bool {
    update(engine.id(), |t| {
        (t.status == GameStatus::Idle).then(|| {
            t.ours = true;
            t.opened = false;
            t.since = None;
            GameStatus::Launching
        })
    })
}

pub(crate) fn launch_spawned(engine: &dyn Engine) {
    if let Some(t) = tracked().get_mut(engine.id())
        && t.status == GameStatus::Launching
    {
        t.since = Some(Instant::now());
    }
}

pub(crate) fn launch_failed(engine: &dyn Engine) {
    update(engine.id(), |t| {
        (t.status == GameStatus::Launching).then(|| {
            t.ours = false;
            t.since = None;
            GameStatus::Idle
        })
    });
}

// [PRIVATE]
fn watch() {
    let mut system = match System::new() {
        Ok(system) => system,
        Err(e) => {
            error!("Game monitor could not read processes: {e}");
            return;
        }
    };
    for engine in ENGINES.iter().filter(|engine| engine.launcher().is_some()) {
        let _ = crate::install(*engine);
    }
    info!("Game monitor started");

    loop {
        refresh(&mut system);
        for engine in ENGINES.iter().copied() {
            let Some(launcher) = engine.launcher() else {
                continue;
            };
            let names = launcher.game_processes(region(engine));
            let alive = matching(&system, &names).next().is_some();
            if matching(&system, launcher.client_processes())
                .next()
                .is_some()
            {
                tracked().entry(engine.id()).or_default().opened = true;
            }
            tick(engine, launcher, alive);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn tick(engine: &'static dyn Engine, launcher: &dyn Launcher, alive: bool) {
    let mut cleanup = false;
    update(engine.id(), |t| {
        let since = t.since;
        let elapsed = |grace| since.is_some_and(|since| since.elapsed() > grace);
        match (t.status, alive) {
            (GameStatus::Idle, true) => {
                t.ours = false;
                t.since = None;
                Some(GameStatus::Running)
            }
            (GameStatus::Launching, true) => {
                t.since = None;
                Some(GameStatus::Running)
            }
            (GameStatus::Launching, false) if elapsed(SPAWN_GRACE) => {
                warn!("{engine} was launched but none of its processes showed up");
                t.ours = false;
                t.since = None;
                Some(GameStatus::Idle)
            }
            (GameStatus::Stopping, true) if elapsed(STOP_GRACE) => {
                warn!("{engine} is still running after being stopped");
                t.since = None;
                Some(GameStatus::Running)
            }
            (GameStatus::Running | GameStatus::Stopping, false) if t.ours => {
                cleanup = true;
                t.since = None;
                Some(GameStatus::Stopping)
            }
            (GameStatus::Running | GameStatus::Stopping, false) => {
                t.since = None;
                Some(GameStatus::Idle)
            }
            _ => None,
        }
    });

    if !cleanup {
        return;
    }
    info!("{engine} stopped, running its after-game steps");
    if let Err(e) = launcher.after_game_stopped() {
        error!("After-game steps for {engine} failed: {e:#}");
    }
    update(engine.id(), |t| {
        t.ours = false;
        Some(GameStatus::Idle)
    });
}

fn update(id: &'static str, change: impl FnOnce(&mut Tracked) -> Option<GameStatus>) -> bool {
    let changed = {
        let mut tracked = tracked();
        let t = tracked.entry(id).or_default();
        let previous = t.status;
        match change(t) {
            Some(next) => {
                t.status = next;
                (next != previous).then_some(next)
            }
            None => None,
        }
    };
    let Some(status) = changed else {
        return false;
    };
    debug!("{id} is now {status:?}");
    if let Some(listener) = LISTENER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
    {
        listener(id, status);
    }
    true
}

fn tracked() -> MutexGuard<'static, HashMap<&'static str, Tracked>> {
    TRACKED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn region(engine: &dyn Engine) -> Region {
    crate::cached_install(engine).map_or(Region::Unknown, |install| install.region)
}

fn refresh(system: &mut System) {
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
}

fn matching<'a>(system: &'a System, names: &'a [&str]) -> impl Iterator<Item = &'a Process> {
    system.processes().values().filter(|process| {
        let name = process.name().to_string_lossy();
        names.iter().any(|wanted| name.eq_ignore_ascii_case(wanted))
    })
}

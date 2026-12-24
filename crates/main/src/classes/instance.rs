use crate::classes::dialog::notify;
use crate::runtime;
use anyhow::{Context as _, Result, anyhow};
use ipc::lock::SingletonLock;
use ipc::protocol::{self, IpcStream, Message};
use log::{error, info, warn};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const CONTACT_TIMEOUT: Duration = Duration::from_secs(5);
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const KILL_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const LAUNCH_GRACE: Duration = Duration::from_secs(10);

pub fn resolve_blocked(lock: &Path, focus: bool) -> Option<SingletonLock> {
    let deadline = Instant::now() + CONTACT_TIMEOUT;
    loop {
        if let Ok(Some(lock)) = SingletonLock::acquire(lock) {
            return Some(lock);
        }

        if focus
            && protocol::send_and_confirm(
                &ipc::oneclick_pipe_name(),
                &Message::Focus,
                ipc::ONECLICK_ACK_TIMEOUT,
            )
            .is_ok()
        {
            info!("Aurora is already open; brought its window to the front");
            return None;
        }

        match request_takeover() {
            Ok(Message::Stopping) => {
                info!("Replacing an idle Quick Start");
                return replace(lock);
            }
            Ok(Message::Busy) => {
                info!("Quick Start is waiting on the game or its launcher; exiting");
                notify("dialog.quick-start-busy");
                return None;
            }
            Ok(other) => warn!("Quick Start sent an unexpected reply: {other:?}"),
            Err(e) if Instant::now() >= deadline => {
                warn!("Could not reach the running instance: {e:#}");
            }
            Err(_) => {}
        }

        if Instant::now() >= deadline {
            notify("dialog.already-running");
            return None;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

pub fn serve_quick_start() {
    let launched = Instant::now();
    thread::spawn(move || {
        let listener = match protocol::listen(&ipc::quick_start_pipe_name()) {
            Ok(listener) => listener,
            Err(e) => {
                error!("Quick start: could not listen for other instances: {e}");
                return;
            }
        };
        loop {
            match protocol::accept(&listener) {
                Ok(stream) => {
                    if let Err(e) = answer(stream, launched) {
                        warn!("Quick start: could not answer another instance: {e:#}");
                    }
                }
                Err(e) => {
                    error!("Quick start: instance listener failed: {e}");
                    return;
                }
            }
        }
    });
}

fn request_takeover() -> Result<Message> {
    let stream = Arc::new(protocol::connect(&ipc::quick_start_pipe_name())?);
    protocol::write_message(&mut &*stream, &Message::TakeOver)?;
    receive(&stream)
}

fn receive(stream: &Arc<IpcStream>) -> Result<Message> {
    let stream = stream.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(protocol::read_message(&mut &*stream)).ok());
    Ok(rx.recv_timeout(REPLY_TIMEOUT)??)
}

fn answer(stream: IpcStream, launched: Instant) -> Result<()> {
    let stream = Arc::new(stream);
    let message = receive(&stream)?;
    if message != Message::TakeOver {
        return Err(anyhow!("unexpected message {message:?}"));
    }

    if launched.elapsed() < LAUNCH_GRACE || game_running()? {
        protocol::write_message(&mut &*stream, &Message::Busy)?;
        return Ok(());
    }

    info!("Quick start: another instance is taking over");
    protocol::write_message(&mut &*stream, &Message::Stopping)?;
    runtime::get()?.stop_session()
}

fn game_running() -> Result<bool> {
    let context = runtime::get()?
        .snapshot()
        .context
        .context("no game is configured")?;
    let mut names = context.game().descriptor().processes.to_vec();
    if let Some((pak, installation)) = context.game().pak().zip(context.installation()) {
        let layout = pak.layout(installation);
        names.extend([layout.launcher_process, layout.game_process]);
        names.extend(layout.helper_processes);
    }
    #[cfg(not(target_os = "windows"))]
    names.push("wineserver");
    Ok(backend::engine::pak::any_running(&names))
}

fn replace(path: &Path) -> Option<SingletonLock> {
    if let Some(lock) = wait_for_lock(path, STOP_TIMEOUT) {
        return Some(lock);
    }

    warn!("Quick Start did not exit within {STOP_TIMEOUT:?}, killing it");
    if let Err(e) = kill_holder(path) {
        error!("Could not kill Quick Start: {e:#}");
    }

    let lock = wait_for_lock(path, KILL_TIMEOUT);
    if lock.is_none() {
        notify("dialog.already-running");
    }
    lock
}

fn wait_for_lock(path: &Path, timeout: Duration) -> Option<SingletonLock> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(lock)) = SingletonLock::acquire(path) {
            return Some(lock);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn kill_holder(path: &Path) -> Result<()> {
    let pid = Pid::from_u32(std::fs::read_to_string(path)?.trim().parse()?);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let process = system
        .process(pid)
        .with_context(|| format!("process {pid} is gone"))?;

    let own_exe = std::env::current_exe()?;
    if process.exe().and_then(Path::file_name) != own_exe.file_name() {
        return Err(anyhow!("process {pid} is not Aurora"));
    }
    if !process.kill() {
        return Err(anyhow!("process {pid} could not be terminated"));
    }
    Ok(())
}

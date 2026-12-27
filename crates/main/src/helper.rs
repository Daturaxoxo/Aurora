use crate::MainWindow;
use anyhow::{Result, bail, ensure};
use slint::ComponentHandle;
use std::os::windows::{
    ffi::OsStrExt,
    io::{FromRawHandle, OwnedHandle},
};
use windows_sys::{Win32::UI::Shell::*, core::w};

fn start(window: slint::Weak<MainWindow>) {
    std::thread::spawn(move || {
        match run() {
            Ok(()) => log::warn!("AuroraHelper exited"),
            Err(e) => log::error!("AuroraHelper failed: {e:#}"),
        }
        let _ = window.upgrade_in_event_loop(|w| w.set_helper_pending(true));
    });
}

fn run() -> Result<()> {
    let path = std::env::current_exe()?.with_file_name("AuroraHelper.exe");
    let file: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let args: Vec<_> = std::process::id()
        .to_string()
        .encode_utf16()
        .chain([0])
        .collect();
    let pipe = ipc::listen()?;

    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut launch) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }

    ensure!(!launch.hProcess.is_null(), "Missing helper process");

    ipc::supervise(pipe, unsafe {
        OwnedHandle::from_raw_handle(launch.hProcess)
    })
}

pub fn connect() -> Result<()> {
    let helper = std::thread::spawn(run);
    while ipc::ready().is_err() {
        if helper.is_finished() {
            helper.join().expect("AuroraHelper thread panicked")?;
            bail!("AuroraHelper exited");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

pub fn register(window: &MainWindow) {
    let weak = window.as_weak();
    window.on_retry_helper(move || start(weak.clone()));

    let mut pending = Some(window.as_weak());
    let notifier = window.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::AfterRendering)
            && let Some(weak) = pending.take()
        {
            let _ = weak.upgrade_in_event_loop(|w| start(w.as_weak()));
        }
    });
    if notifier.is_err() {
        let _ = window
            .as_weak()
            .upgrade_in_event_loop(|w| start(w.as_weak()));
    }
}

use crate::MainWindow;
use anyhow::{Result, ensure};
use slint::ComponentHandle;
use std::os::windows::{
    ffi::OsStrExt,
    io::{FromRawHandle, OwnedHandle},
};
use windows_sys::{Win32::UI::Shell::*, core::w};

pub fn start(window: slint::Weak<MainWindow>) {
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

pub fn register(window: &MainWindow) {
    let weak = window.as_weak();
    window.on_retry_helper(move || start(weak.clone()));
    start(window.as_weak());
}

use crate::translations::tr;

pub fn notify(key: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Aurora")
        .set_description(tr(key))
        .show();
}

#[cfg(not(target_os = "windows"))]
pub fn confirm(message: &str, accept: &str, decline: &str) -> bool {
    use rfd::MessageDialogResult;

    match rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Info)
        .set_title("Aurora")
        .set_description(message)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(
            accept.to_string(),
            decline.to_string(),
        ))
        .show()
    {
        MessageDialogResult::Ok | MessageDialogResult::Yes => true,
        MessageDialogResult::Custom(label) => label == accept,
        _ => false,
    }
}

#[cfg(target_os = "windows")]
#[allow(clippy::cast_possible_truncation)]
pub fn confirm(message: &str, accept: &str, decline: &str) -> bool {
    use windows_sys::Win32::UI::Controls::{
        TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_INFORMATION_ICON,
        TDF_ALLOW_DIALOG_CANCELLATION, TDF_SIZE_TO_CONTENT, TaskDialogIndirect,
    };

    const ACCEPT: i32 = 1000;
    const DECLINE: i32 = 1001;

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
    let title = wide("Aurora");
    let message = wide(message);
    let accept = wide(accept);
    let decline = wide(decline);
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: ACCEPT,
            pszButtonText: accept.as_ptr(),
        },
        TASKDIALOG_BUTTON {
            nButtonID: DECLINE,
            pszButtonText: decline.as_ptr(),
        },
    ];
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_SIZE_TO_CONTENT,
        pszWindowTitle: title.as_ptr(),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_INFORMATION_ICON,
        },
        pszContent: message.as_ptr(),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ACCEPT,
        pfCallback: Some(keep_on_top),
        ..Default::default()
    };

    let mut pressed = 0;
    let result = unsafe {
        TaskDialogIndirect(
            &raw const config,
            &raw mut pressed,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if result < 0 {
        log::warn!("Could not show a dialog (hresult {result:#x})");
        return false;
    }
    pressed == ACCEPT
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn keep_on_top(
    window: windows_sys::Win32::Foundation::HWND,
    event: u32,
    _: usize,
    _: isize,
    _: isize,
) -> i32 {
    use windows_sys::Win32::UI::Controls::TDN_CREATED;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    };

    if event == TDN_CREATED.cast_unsigned() {
        unsafe { SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE) };
    }
    0
}

//! Asks which headphones the icon should stand for.
//!
//! It opens by itself the first time pods runs, and again whenever "Choose headphones…" is
//! picked from the menu or pods.exe is run a second time.

use crate::bluetooth::Headphones;
use crate::settings;
use windows::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TDCBF_CANCEL_BUTTON,
    TDCBF_OK_BUTTON, TDF_ENABLE_HYPERLINKS, TDF_VERIFICATION_FLAG_CHECKED, TDN_HYPERLINK_CLICKED, TaskDialogIndirect,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{IDOK, SW_SHOWNORMAL};
use windows::core::{BOOL, HRESULT, HSTRING, PCWSTR, w};

/// Shows the list with `current` already selected. Returns the id of the headphones the user
/// picked, or None if they closed the window without choosing.
pub fn ask(all: &[Headphones], current: Option<&str>) -> Option<String> {
    // Each pair of headphones gets a button, numbered by its place in the list.
    let names: Vec<HSTRING> = all.iter().map(|headphones| HSTRING::from(&headphones.name)).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> = (names.iter().enumerate())
        .map(|(place, name)| TASKDIALOG_BUTTON { nButtonID: place as i32, pszButtonText: PCWSTR(name.as_ptr()) })
        .collect();
    let current = all.iter().position(|headphones| Some(headphones.id.as_str()) == current);

    // Starting with Windows is on unless the user has been here before and said otherwise.
    let first_time = settings::chosen().is_none();
    let start_with_windows = first_time || settings::starts_with_windows();
    let ticked = if start_with_windows { TDF_VERIFICATION_FLAG_CHECKED } else { Default::default() };

    let window = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        hInstance: unsafe { GetModuleHandleW(None).unwrap_or_default().into() },
        Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: PCWSTR(1 as _) }, // the app's own icon
        pszWindowTitle: w!("pods"),
        pszMainInstruction: w!("Which headphones should pods control?"),
        cRadioButtons: buttons.len() as u32,
        pRadioButtons: buttons.as_ptr(),
        nDefaultRadioButton: current.unwrap_or(0) as i32,
        pszVerificationText: w!("Start pods when I sign in to Windows"),
        pszFooter: w!("Can't see pods by the clock? <a>Show it on the taskbar</a>"),
        dwFlags: ticked | TDF_ENABLE_HYPERLINKS,
        dwCommonButtons: TDCBF_OK_BUTTON | TDCBF_CANCEL_BUTTON,
        pfCallback: Some(on_event),
        ..Default::default()
    };

    let (mut pressed, mut picked, mut start_with_windows) = (0, 0, BOOL(0));
    unsafe {
        TaskDialogIndirect(&window, Some(&mut pressed), Some(&mut picked), Some(&mut start_with_windows)).ok()?;
    }
    if pressed != IDOK.0 {
        return None;
    }

    settings::start_with_windows(start_with_windows.as_bool());
    Some(all.get(picked as usize)?.id.clone())
}

/// The link in the window opens the Windows page where tray icons are shown and hidden.
unsafe extern "system" fn on_event(_: HWND, event: u32, _: WPARAM, _: LPARAM, _: isize) -> HRESULT {
    if event == TDN_HYPERLINK_CLICKED.0 as u32 {
        unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:taskbar"), None, None, SW_SHOWNORMAL) };
    }
    S_OK
}

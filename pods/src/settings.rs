//! The few things pods remembers, all kept in the registry under the current user.

use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey,
    RegDeleteKeyValueW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

const OWN: PCWSTR = w!("Software\\pods");
const STARTUP: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const THEME: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

/// The id of the headphones the tray icon stands for.
pub fn chosen() -> Option<String> {
    read_text(OWN, w!("Headphones"))
}

pub fn choose(id: &str) {
    write_text(OWN, w!("Headphones"), id);
}

pub fn starts_with_windows() -> bool {
    read_text(STARTUP, w!("pods")).is_some()
}

pub fn start_with_windows(on: bool) {
    if !on {
        unsafe { _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, STARTUP, w!("pods")) };
    } else if let Ok(exe) = std::env::current_exe() {
        write_text(STARTUP, w!("pods"), &format!("\"{}\"", exe.display()));
    }
}

/// The keyboard shortcut that connects or disconnects the headphones, as `shortcut` writes it. Zero means none.
pub fn shortcut() -> u32 {
    read_number(OWN, w!("Shortcut"))
}

pub fn set_shortcut(shortcut: u32) {
    unsafe {
        _ = RegSetKeyValueW(HKEY_CURRENT_USER, OWN, w!("Shortcut"), REG_DWORD.0, Some((&raw const shortcut).cast()), 4);
    }
}

/// Asks Windows 11 to keep the icon on the taskbar instead of under the ^ arrow.
///
/// Windows has no official way for an app to ask this. It does keep a note about every tray
/// icon, filed under the app's location, and the note has a "show on taskbar" tick: the same
/// one the Taskbar settings page ticks. This is done once, on the first run, so that hiding
/// the icon afterwards is respected. If Windows ever stops keeping these notes, nothing happens.
pub fn show_on_taskbar() {
    const ICONS: PCWSTR = w!("Control Panel\\NotifyIconSettings");
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = exe.display().to_string();

    unsafe {
        let mut icons = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, ICONS, None, KEY_READ, &mut icons).is_err() {
            return;
        }
        for index in 0.. {
            let mut name = [0u16; 64];
            let mut length = name.len() as u32;
            if RegEnumKeyExW(icons, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None).is_err() {
                break;
            }
            let note = format!("Control Panel\\NotifyIconSettings\\{}", String::from_utf16_lossy(&name[..length as usize]));
            let note = HSTRING::from(note);
            let note = PCWSTR(note.as_ptr());

            if read_text(note, w!("ExecutablePath")).is_some_and(|path| path.eq_ignore_ascii_case(&exe)) {
                let shown = 1u32;
                _ = RegSetKeyValueW(HKEY_CURRENT_USER, note, w!("IsPromoted"), REG_DWORD.0, Some((&raw const shown).cast()), 4);
            }
        }
        _ = RegCloseKey(icons);
    }
}

/// True when the taskbar is light, so the icon should be dark.
pub fn light_taskbar() -> bool {
    read_number(THEME, w!("SystemUsesLightTheme")) == 1
}

fn read_number(key: PCWSTR, name: PCWSTR) -> u32 {
    let mut number = 0u32;
    let mut size = size_of::<u32>() as u32;
    unsafe {
        _ = RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut number).cast()),
            Some(&mut size),
        );
    }
    number
}

fn read_text(key: PCWSTR, name: PCWSTR) -> Option<String> {
    let mut text = [0u16; 512];
    let mut size = size_of_val(&text) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()
        .ok()?;
    }
    let length = text.iter().position(|&unit| unit == 0)?;
    Some(String::from_utf16_lossy(&text[..length]))
}

fn write_text(key: PCWSTR, name: PCWSTR, text: &str) {
    let text = HSTRING::from(text);
    let bytes = (text.len() as u32 + 1) * 2;
    unsafe {
        _ = RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(text.as_ptr().cast()), bytes);
    }
}

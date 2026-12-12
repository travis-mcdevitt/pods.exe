//! The tray icon: shows whether your headphones are connected, and connects them when clicked.

use crate::bluetooth::{self, Headphones, Link};
use crate::{chooser, glyph, settings, shortcut};
use std::sync::{Mutex, MutexGuard, PoisonError};
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCSTR, w};

/// The user clicked the icon; `lparam` says with which button.
const CLICKED: u32 = WM_APP + 1;
/// An audio device came or went.
const CHANGED: u32 = WM_APP + 2;
/// An attempt to connect finished; `wparam` is 1 if it worked.
const CONNECTED: u32 = WM_APP + 3;
/// Time to ask which headphones the icon should stand for.
const CHOOSE: u32 = WM_APP + 4;

/// Timers: one looks at the battery now and then, one draws each frame of the spinner.
const BATTERY_CHECK: usize = 1;
const SPINNER: usize = 2;

/// The spinner goes round about once a second.
const FRAMES_PER_TURN: u32 = 16;

#[derive(Clone, Copy, PartialEq)]
enum Busy {
    No,
    Connecting,
    Disconnecting,
}

/// What the icon currently shows.
struct Shown {
    all: Vec<Headphones>,
    mine: Option<Headphones>,
    busy: Busy,
    /// How many frames the spinner has drawn since it started.
    frame: u32,
    /// One of the app's two small windows is open, so a second must not open on top of it.
    asking: bool,
}

static SHOWN: Mutex<Shown> = Mutex::new(Shown { all: Vec::new(), mine: None, busy: Busy::No, frame: 0, asking: false });

/// Everything here runs on one thread, taking turns, so this never has to wait.
fn state() -> MutexGuard<'static, Shown> {
    SHOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Puts the icon in the tray and runs until the user quits.
pub fn run() {
    unsafe {
        // One tray icon is enough. Running pods again opens the first one's chooser instead.
        if let Ok(running) = FindWindowW(w!("pods"), None) {
            _ = PostMessageW(Some(running), CHOOSE, WPARAM(0), LPARAM(0));
            return;
        }
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            return;
        }
        allow_dark_menu();

        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            lpszClassName: w!("pods"),
            ..Default::default()
        };
        RegisterClassW(&class);

        // The window is never shown; it only receives the icon's messages.
        let window = CreateWindowExW(
            Default::default(),
            class.lpszClassName,
            w!("pods"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(class.hInstance),
            None,
        );
        let Ok(window) = window else { return };

        let address = window.0 as usize;
        _ = bluetooth::watch(move || _ = PostMessageW(Some(HWND(address as _)), CHANGED, WPARAM(0), LPARAM(0)));
        use_shortcut(window, settings::shortcut());
        refresh(window);

        // If pods.exe has been moved, starting with Windows should follow it to its new place.
        if settings::starts_with_windows() {
            settings::start_with_windows(true);
        }

        // A first run with no headphones to choose from: say so, or the app would seem to do nothing.
        if settings::chosen().is_none() && state().all.is_empty() {
            choose(window);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
}

extern "system" fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        CLICKED if lparam.0 as u32 == WM_LBUTTONUP => toggle(window),
        CLICKED if lparam.0 as u32 == WM_RBUTTONUP => show_menu(window),
        CLICKED => {}
        WM_HOTKEY => toggle(window),
        CONNECTED => connected(window, wparam.0 == 1),
        CHOOSE => choose(window),
        WM_TIMER if wparam.0 == SPINNER => spin(window),
        CHANGED | WM_TIMER => refresh(window),
        // The taskbar may have changed colour, or restarted and lost the icon.
        WM_SETTINGCHANGE => draw(window),
        message if message == taskbar_restarted() => draw(window),
        WM_DESTROY => unsafe {
            _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(window));
            PostQuitMessage(0);
        },
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// Looks at the headphones again and redraws the icon to match.
fn refresh(window: HWND) {
    // Device changes arrive in bursts; one look covers every change still waiting in the queue.
    let mut waiting = MSG::default();
    while unsafe { PeekMessageW(&mut waiting, Some(window), CHANGED, CHANGED, PM_REMOVE) }.as_bool() {}

    let all = bluetooth::scan();
    let chosen = settings::chosen();

    // Until the user chooses, stand for the likeliest pair: `scan` lists those first.
    let mine = (all.iter().find(|headphones| Some(&headphones.id) == chosen.as_ref()))
        .or(all.first())
        .cloned();

    unsafe {
        // The battery level changes without telling anyone, so look once a minute while connected.
        if mine.as_ref().is_some_and(|mine| mine.link == Link::Connected) {
            SetTimer(Some(window), BATTERY_CHECK, 60_000, None);
        } else {
            _ = KillTimer(Some(window), BATTERY_CHECK);
        }
        // On a first run, ask which headphones to control as soon as there are some.
        if chosen.is_none() && !all.is_empty() {
            _ = PostMessageW(Some(window), CHOOSE, WPARAM(0), LPARAM(0));
        }
    }

    let mut shown = state();
    *shown = Shown { all, mine, ..*shown };
    drop(shown);
    draw(window);
}

/// Starts the spinner for something that takes a while.
fn start(window: HWND, busy: Busy) {
    let mut shown = state();
    (shown.busy, shown.frame) = (busy, 0);
    drop(shown);

    unsafe { SetTimer(Some(window), SPINNER, 1000 / FRAMES_PER_TURN, None) };
    draw(window);
}

/// Draws the spinner's next frame.
fn spin(window: HWND) {
    let mut shown = state();
    shown.frame += 1;

    // Disconnecting is quick and never fails, so its spinner goes round three times and stops.
    let finished = shown.busy == Busy::Disconnecting && shown.frame >= 3 * FRAMES_PER_TURN;
    drop(shown);

    if finished {
        settle(window);
        refresh(window);
    } else {
        draw(window);
    }
}

/// Stops the spinner.
fn settle(window: HWND) {
    state().busy = Busy::No;
    unsafe { _ = KillTimer(Some(window), SPINNER) };
}

/// Puts the icon and its tooltip in the tray, as they should look right now.
fn draw(window: HWND) {
    let shown = state();
    let link = shown.mine.as_ref().map_or(Link::Unavailable, |mine| mine.link);
    let tip = describe(shown.mine.as_ref(), shown.busy);
    let turn = (shown.frame % FRAMES_PER_TURN) as f32 / FRAMES_PER_TURN as f32;

    let (link, spin) = match shown.busy {
        Busy::No => (link, None),
        Busy::Connecting => (link, Some(turn)),
        // Headphones on their way out keep looking connected until the spinner stops.
        Busy::Disconnecting => (Link::Connected, Some(-turn)),
    };
    drop(shown);

    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let mut icon = tray_icon(window);
        icon.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        icon.uCallbackMessage = CLICKED;
        icon.hIcon = glyph::icon(link, settings::light_taskbar(), size, spin).unwrap_or_default();
        write(&mut icon.szTip, &tip);

        if !Shell_NotifyIconW(NIM_MODIFY, &icon).as_bool() {
            _ = Shell_NotifyIconW(NIM_ADD, &icon);
        }
        _ = DestroyIcon(icon.hIcon);
    }
}

fn describe(headphones: Option<&Headphones>, busy: Busy) -> String {
    let Some(Headphones { name, link, battery, .. }) = headphones else {
        return "No Bluetooth headphones paired".into();
    };
    match (busy, link, battery) {
        (Busy::Connecting, ..) => format!("{name} · Connecting…"),
        (Busy::Disconnecting, ..) => format!("{name} · Disconnecting…"),
        (_, Link::Connected, Some(level)) => format!("{name} · Connected · {level}%"),
        (_, Link::Connected, None) => format!("{name} · Connected"),
        (_, Link::Disconnected, _) => format!("{name} · Not connected"),
        (_, Link::Unavailable, _) => format!("{name} · Bluetooth is off"),
    }
}

/// A click on the icon or a press of the keyboard shortcut: connect if disconnected,
/// disconnect if connected.
fn toggle(window: HWND) {
    let shown = state();
    let (mine, busy) = (shown.mine.clone(), shown.busy);
    drop(shown);

    match mine {
        _ if busy != Busy::No => {}
        Some(Headphones { id, link: Link::Connected, .. }) => {
            start(window, Busy::Disconnecting);
            bluetooth::disconnect(&id);
        }
        Some(Headphones { id, link: Link::Disconnected, .. }) => {
            start(window, Busy::Connecting);

            // Connecting takes a few seconds, so it happens off to the side.
            let address = window.0 as usize;
            let started = std::thread::Builder::new().spawn(move || unsafe {
                let worked = bluetooth::connect(&id);
                _ = PostMessageW(Some(HWND(address as _)), CONNECTED, WPARAM(worked as usize), LPARAM(0));
            });
            if started.is_err() {
                connected(window, false);
            }
        }
        _ => open_bluetooth_settings(),
    }
}

/// The attempt to connect has finished, one way or the other.
fn connected(window: HWND, worked: bool) {
    settle(window);
    refresh(window);

    let Some(mine) = state().mine.clone() else { return };
    if !worked {
        notify(window, &mine.name, "Couldn't connect. Are they switched on and nearby?");
    } else if let Some(speaker) = mine.speaker {
        _ = bluetooth::make_default(&speaker);
    }
}

/// Asks which headphones the icon should stand for, and remembers the answer.
fn choose(window: HWND) {
    let mut shown = state();
    if shown.all.is_empty() {
        drop(shown);
        return notify(window, "pods", "Pair your Bluetooth headphones with Windows, then click this icon.");
    }
    if shown.asking {
        return;
    }
    shown.asking = true;
    let (mut all, mine) = (shown.all.clone(), shown.mine.clone());
    drop(shown);

    // Leave out headphones that can't be reached at all, unless that is every one of them.
    if all.iter().any(|headphones| headphones.link != Link::Unavailable) {
        all.retain(|headphones| headphones.link != Link::Unavailable);
    }

    // Closing the window without choosing keeps whatever the icon stands for now.
    let first_time = settings::chosen().is_none();
    let current = mine.map(|mine| mine.id);
    let answer = chooser::ask(&all, current.as_deref());

    // On the first run, bring the icon out onto the taskbar. Windows only notices when the
    // icon is taken away and put back.
    if first_time && answer.is_some() {
        settings::show_on_taskbar();
        unsafe { _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(window)) };
    }
    if let Some(id) = answer.or(current) {
        settings::choose(&id);
    }

    state().asking = false;
    refresh(window);
}

fn show_menu(window: HWND) {
    const CHOOSE_HEADPHONES: usize = 1;
    const KEYBOARD_SHORTCUT: usize = 2;
    const START_WITH_WINDOWS: usize = 3;
    const BLUETOOTH_SETTINGS: usize = 4;
    const QUIT: usize = 5;

    // The tab pushes the shortcut itself to the right-hand edge of the menu.
    let shortcut = HSTRING::from(format!("Keyboard shortcut\t{}", shortcut::name(settings::shortcut())));
    let ticked = if settings::starts_with_windows() { MF_CHECKED } else { MF_UNCHECKED };

    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        _ = AppendMenuW(menu, MF_STRING, CHOOSE_HEADPHONES, w!("Choose headphones…"));
        _ = AppendMenuW(menu, MF_STRING, KEYBOARD_SHORTCUT, &shortcut);
        _ = AppendMenuW(menu, ticked, START_WITH_WINDOWS, w!("Start with Windows"));
        _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        _ = AppendMenuW(menu, MF_STRING, BLUETOOTH_SETTINGS, w!("Bluetooth settings"));
        _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit"));

        let mut pointer = POINT::default();
        _ = GetCursorPos(&mut pointer);
        _ = SetForegroundWindow(window); // without this the menu won't close when you click away
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pointer.x, pointer.y, None, window, None);
        _ = DestroyMenu(menu);

        match picked.0 as usize {
            CHOOSE_HEADPHONES => choose(window),
            KEYBOARD_SHORTCUT => change_shortcut(window),
            START_WITH_WINDOWS => settings::start_with_windows(!settings::starts_with_windows()),
            BLUETOOTH_SETTINGS => open_bluetooth_settings(),
            QUIT => _ = DestroyWindow(window),
            _ => {}
        }
    }
}

/// Asks for a new keyboard shortcut and switches to it.
fn change_shortcut(window: HWND) {
    if std::mem::replace(&mut state().asking, true) {
        return;
    }
    // Let go of the current shortcut first, so that pressing it again can be heard.
    unsafe { _ = UnregisterHotKey(Some(window), 1) };
    let current = settings::shortcut();
    use_shortcut(window, shortcut::ask(current).unwrap_or(current));

    state().asking = false;
}

/// Makes a shortcut work from anywhere in Windows, and remembers it. Zero means no shortcut.
fn use_shortcut(window: HWND, shortcut: u32) {
    let (held, key) = shortcut::parts(shortcut);

    unsafe {
        _ = UnregisterHotKey(Some(window), 1);
        let taken = shortcut != 0 && RegisterHotKey(Some(window), 1, HOT_KEY_MODIFIERS(held) | MOD_NOREPEAT, key).is_err();

        settings::set_shortcut(if taken { 0 } else { shortcut });
        if taken {
            notify(window, &shortcut::name(shortcut), "Another app already uses this shortcut. Try a different one.");
        }
    }
}

fn open_bluetooth_settings() {
    unsafe { ShellExecuteW(None, w!("open"), w!("ms-settings:bluetooth"), None, None, SW_SHOWNORMAL) };
}

/// Shows a notification from the icon.
fn notify(window: HWND, title: &str, text: &str) {
    let mut icon = tray_icon(window);
    icon.uFlags = NIF_INFO;
    write(&mut icon.szInfoTitle, title);
    write(&mut icon.szInfo, text);
    unsafe { _ = Shell_NotifyIconW(NIM_MODIFY, &icon) };
}

/// The blank form Windows wants filled in for anything to do with our icon.
fn tray_icon(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    }
}

/// Copies text into one of Windows' fixed-size text fields, cutting it short if need be.
fn write(field: &mut [u16], text: &str) {
    let room = field.len() - 1;
    for (slot, unit) in field.iter_mut().zip(text.encode_utf16().take(room).chain([0])) {
        *slot = unit;
    }
}

/// The message Windows sends when the taskbar restarts and every tray icon must be put back.
fn taskbar_restarted() -> u32 {
    unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
}

/// Lets the right-click menu follow dark mode. Windows has no documented way to ask for this,
/// so this calls the function that File Explorer itself uses, known only by its number.
fn allow_dark_menu() {
    unsafe {
        // The number only means this function from Windows 10 version 1903 onwards.
        let mut windows = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
        _ = RtlGetVersion(&mut windows);
        if windows.dwBuildNumber < 18362 {
            return;
        }

        let Ok(theme) = LoadLibraryW(w!("uxtheme.dll")) else { return };
        if let Some(set_preferred_app_mode) = GetProcAddress(theme, PCSTR(135 as _)) {
            let set_preferred_app_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(set_preferred_app_mode);
            set_preferred_app_mode(1);
        }
    }
}

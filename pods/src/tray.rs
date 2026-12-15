//! The tray icon: shows whether your headphones are connected, and connects them when clicked.

use crate::bluetooth::{self, Headphones, Link};
use crate::glyph::Appearance;
use crate::radio::{RadioStatus, RadioWatcher};
use crate::{chooser, device, glyph, settings, shortcut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCSTR, w};

/// The user clicked the icon; `lparam` says with which button.
const CLICKED: u32 = WM_APP + 1;
/// An attempt to connect finished; `wparam` is 1 if it worked.
const CONNECTED: u32 = WM_APP + 3;
/// Time to ask which headphones the icon should stand for.
const CHOOSE: u32 = WM_APP + 4;
/// A background refresh finished and placed a fresh snapshot in `WORKER`.
const REFRESHED: u32 = WM_APP + 5;

/// Timers: battery check while connected, spinner frames, and bounded fallback refresh.
const BATTERY_CHECK: usize = 1;
const SPINNER: usize = 2;
const FALLBACK_REFRESH: usize = 3;

const FALLBACK_INTERVAL_MS: u32 = 15_000;

/// The spinner goes round about once a second.
const FRAMES_PER_TURN: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Busy {
    No,
    Connecting,
    Disconnecting,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Selected {
    Found(Headphones),
    Missing { id: String, name: Option<String> },
    None,
}

impl Selected {
    fn id(&self) -> Option<&str> {
        match self {
            Selected::Found(h) => Some(&h.id),
            Selected::Missing { id, .. } => Some(id),
            Selected::None => None,
        }
    }

    fn name(&self) -> Option<&str> {
        match self {
            Selected::Found(h) => Some(&h.name),
            Selected::Missing { name, .. } => name.as_deref(),
            Selected::None => None,
        }
    }

    fn found(&self) -> Option<&Headphones> {
        match self {
            Selected::Found(h) => Some(h),
            _ => None,
        }
    }
}

struct Snapshot {
    scan_ok: bool,
    all: Vec<Headphones>,
    radio: RadioStatus,
    radio_watched: bool,
    for_click: bool,
}

struct WorkerState {
    pending: bool,
    for_click: bool,
    stop: bool,
    latest: Option<Snapshot>,
}

#[derive(Clone)]
struct WorkerSignal {
    inner: Arc<(Mutex<WorkerState>, Condvar)>,
}

impl WorkerSignal {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(WorkerState {
                    pending: true,
                    for_click: false,
                    stop: false,
                    latest: None,
                }),
                Condvar::new(),
            )),
        }
    }

    fn clone_handle(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }

    fn request(&self, for_click: bool) {
        let (lock, cv) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.pending = true;
        state.for_click |= for_click;
        cv.notify_one();
    }

    fn take_latest(&self) -> Option<Snapshot> {
        let (lock, _) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.latest.take()
    }

    fn stop(&self) {
        let (lock, cv) = &*self.inner;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.stop = true;
        cv.notify_one();
    }
}

/// What the icon currently shows.
struct Shown {
    all: Vec<Headphones>,
    selected: Selected,
    last_chosen_name: Option<String>,
    scan_ok: bool,
    radio: RadioStatus,
    pnp_watched: bool,
    first_refresh_done: bool,
    pending_click: bool,
    busy: Busy,
    /// How many frames the spinner has drawn since it started.
    frame: u32,
    /// One of the app's two small windows is open, so a second must not open on top of it.
    asking: bool,
    worker: Option<WorkerSignal>,
}

static SHOWN: Mutex<Shown> = Mutex::new(Shown {
    all: Vec::new(),
    selected: Selected::None,
    last_chosen_name: None,
    scan_ok: true,
    radio: RadioStatus::Unknown,
    pnp_watched: false,
    first_refresh_done: false,
    pending_click: false,
    busy: Busy::No,
    frame: 0,
    asking: false,
    worker: None,
});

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

        let signal = WorkerSignal::new();
        let worker_thread = spawn_refresh_worker(window, signal.clone_handle());

        let audio_signal = signal.clone_handle();
        let _audio_watch = bluetooth::watch(move || audio_signal.request(false)).ok();

        let pnp_signal = signal.clone_handle();
        let pnp_watch = device::watch_bluetooth_interfaces(move || pnp_signal.request(false));

        {
            let mut shown = state();
            shown.pnp_watched = pnp_watch.is_some();
            shown.worker = Some(signal.clone_handle());
        }

        use_shortcut(window, settings::shortcut());
        draw(window);

        // If pods.exe has been moved, starting with Windows should follow it to its new place.
        if settings::starts_with_windows() {
            settings::start_with_windows(true);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }

        // Clean shutdown: stop worker thread and drop event subscriptions deterministically.
        signal.stop();
        state().worker = None;
        if let Some(handle) = worker_thread {
            _ = handle.join();
        }
        drop(pnp_watch);
        drop(_audio_watch);
    }
}

fn spawn_refresh_worker(window: HWND, signal: WorkerSignal) -> Option<std::thread::JoinHandle<()>> {
    let address = window.0 as usize;
    std::thread::Builder::new()
        .name("pods-refresh".into())
        .spawn(move || {
            unsafe {
                if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                    return;
                }
            }
            let mut radio_watcher = RadioWatcher::new();
            let (lock, cv) = &*signal.inner;

            loop {
                let for_click = {
                    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    while !guard.pending && !guard.stop {
                        guard = cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
                    }
                    if guard.stop {
                        break;
                    }
                    guard.pending = false;
                    let click = guard.for_click;
                    guard.for_click = false;
                    click
                };

                let (scan_ok, all) = match bluetooth::scan() {
                    Ok(devices) => (true, devices),
                    Err(_) => (false, Vec::new()),
                };

                let radio_signal = signal.clone_handle();
                let radio = radio_watcher.observe(move || radio_signal.request(false));

                {
                    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    let carry_click = guard.latest.as_ref().is_some_and(|s| s.for_click);
                    guard.latest = Some(Snapshot {
                        scan_ok,
                        all,
                        radio: radio.status,
                        radio_watched: radio.subscribed,
                        for_click: for_click || carry_click,
                    });
                }

                unsafe {
                    _ = PostMessageW(Some(HWND(address as _)), REFRESHED, WPARAM(0), LPARAM(0));
                }
            }
        })
        .ok()
}

fn request_refresh(for_click: bool) {
    if let Some(worker) = state().worker.as_ref().map(WorkerSignal::clone_handle) {
        worker.request(for_click);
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
        REFRESHED => apply_refresh(window),
        WM_TIMER if wparam.0 == SPINNER => spin(window),
        WM_TIMER if wparam.0 == BATTERY_CHECK || wparam.0 == FALLBACK_REFRESH => request_refresh(false),
        WM_POWERBROADCAST
            if wparam.0 == PBT_APMRESUMEAUTOMATIC as usize
                || wparam.0 == PBT_APMRESUMESUSPEND as usize =>
        {
            request_refresh(false);
        }
        // The taskbar may have changed colour, or restarted and lost the icon.
        WM_SETTINGCHANGE => draw(window),
        message if message == taskbar_restarted() => draw(window),
        WM_DESTROY => unsafe {
            _ = KillTimer(Some(window), BATTERY_CHECK);
            _ = KillTimer(Some(window), SPINNER);
            _ = KillTimer(Some(window), FALLBACK_REFRESH);
            _ = Shell_NotifyIconW(NIM_DELETE, &tray_icon(window));
            PostQuitMessage(0);
        },
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// Applies the latest background snapshot on the UI thread and redraws the tray icon.
fn apply_refresh(window: HWND) {
    let mut waiting = MSG::default();
    while unsafe { PeekMessageW(&mut waiting, Some(window), REFRESHED, REFRESHED, PM_REMOVE) }.as_bool() {}

    let snapshot = {
        let shown = state();
        shown.worker.as_ref().and_then(WorkerSignal::take_latest)
    };
    let Some(snapshot) = snapshot else { return };

    let chosen = settings::chosen();

    let (should_prompt_first_run, should_prompt_chooser, run_click, is_connected, needs_fallback) = {
        let mut shown = state();
        let selected = resolve_selection(
            chosen.as_deref(),
            &snapshot.all,
            shown.last_chosen_name.as_deref(),
        );
        if let Selected::Found(ref h) = selected
            && chosen.is_some()
        {
            shown.last_chosen_name = Some(h.name.clone());
        }

        let first_run = !shown.first_refresh_done;
        shown.first_refresh_done = true;
        shown.scan_ok = snapshot.scan_ok;
        shown.all = snapshot.all;
        shown.selected = selected;
        shown.radio = snapshot.radio;

        let run_click = snapshot.for_click && shown.pending_click && shown.busy == Busy::No;
        if snapshot.for_click {
            shown.pending_click = false;
        }

        let is_connected = shown.selected.found().is_some_and(|h| h.link == Link::Connected);
        let needs_fallback = !snapshot.radio_watched
            || !shown.pnp_watched
            || snapshot.radio == RadioStatus::Unknown;
        let prompt_empty_first_run = first_run && chosen.is_none() && shown.all.is_empty();
        let prompt_chooser = chosen.is_none() && !shown.all.is_empty();

        (prompt_empty_first_run, prompt_chooser, run_click, is_connected, needs_fallback)
    };

    unsafe {
        if is_connected {
            SetTimer(Some(window), BATTERY_CHECK, 60_000, None);
        } else {
            _ = KillTimer(Some(window), BATTERY_CHECK);
        }
        if needs_fallback {
            SetTimer(Some(window), FALLBACK_REFRESH, FALLBACK_INTERVAL_MS, None);
        } else {
            _ = KillTimer(Some(window), FALLBACK_REFRESH);
        }
        if should_prompt_chooser {
            _ = PostMessageW(Some(window), CHOOSE, WPARAM(0), LPARAM(0));
        }
    }

    draw(window);

    if should_prompt_first_run {
        choose(window);
    }
    if run_click {
        perform_toggle(window);
    }
}

/// Preserves an explicitly chosen device across temporary disappearances rather than silently
/// switching to a different paired device.
fn resolve_selection(
    chosen: Option<&str>,
    all: &[Headphones],
    last_chosen_name: Option<&str>,
) -> Selected {
    if let Some(chosen_id) = chosen {
        if let Some(found) = all.iter().find(|h| bluetooth::same_device_id(&h.id, chosen_id)) {
            Selected::Found(found.clone())
        } else {
            Selected::Missing {
                id: chosen_id.to_string(),
                name: last_chosen_name.map(str::to_string),
            }
        }
    } else if let Some(first) = all.first() {
        Selected::Found(first.clone())
    } else {
        Selected::None
    }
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
        request_refresh(false);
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
    let (appearance, tip) = present_status(shown.scan_ok, &shown.selected, shown.radio, shown.busy);
    let turn = (shown.frame % FRAMES_PER_TURN) as f32 / FRAMES_PER_TURN as f32;

    let (appearance, spin) = match shown.busy {
        Busy::No => (appearance, None),
        Busy::Connecting => (appearance, Some(turn)),
        // Headphones on their way out keep looking connected until the spinner stops.
        Busy::Disconnecting => (Appearance::Connected, Some(-turn)),
    };
    drop(shown);

    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        let mut icon = tray_icon(window);
        icon.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        icon.uCallbackMessage = CLICKED;
        icon.hIcon = glyph::icon(appearance, settings::light_taskbar(), size, spin).unwrap_or_default();
        write(&mut icon.szTip, &tip);

        if !Shell_NotifyIconW(NIM_MODIFY, &icon).as_bool() {
            _ = Shell_NotifyIconW(NIM_ADD, &icon);
        }
        _ = DestroyIcon(icon.hIcon);
    }
}

/// Pure status presentation combining audio endpoint state with independent Bluetooth radio state.
fn present_status(
    scan_ok: bool,
    selected: &Selected,
    radio: RadioStatus,
    busy: Busy,
) -> (Appearance, String) {
    let label = selected.name().unwrap_or("Selected headphones");

    match busy {
        Busy::Connecting => return (Appearance::Disconnected, format!("{label} · Connecting…")),
        Busy::Disconnecting => return (Appearance::Connected, format!("{label} · Disconnecting…")),
        Busy::No => {}
    }

    // Active playback remains visibly connected even when radio status is unknown.
    if let Selected::Found(Headphones { name, link: Link::Connected, battery, .. }) = selected {
        let tip = match battery {
            Some(level) => format!("{name} · Connected · {level}%"),
            None => format!("{name} · Connected"),
        };
        return (Appearance::Connected, tip);
    }

    if !scan_ok {
        return match radio {
            RadioStatus::Off => (
                Appearance::RadioOff,
                "Bluetooth is off · Unable to check audio devices".into(),
            ),
            RadioStatus::Disabled => (
                Appearance::RadioOff,
                "Bluetooth is disabled · Unable to check audio devices".into(),
            ),
            _ => (Appearance::Unavailable, "Unable to check Bluetooth audio devices".into()),
        };
    }

    match radio {
        RadioStatus::Off => {
            let tip = match selected.name() {
                Some(name) => format!("{name} · Bluetooth is off"),
                None => "Bluetooth is off".into(),
            };
            return (Appearance::RadioOff, tip);
        }
        RadioStatus::Disabled => {
            let tip = match selected.name() {
                Some(name) => format!("{name} · Bluetooth is disabled"),
                None => "Bluetooth is disabled".into(),
            };
            return (Appearance::RadioOff, tip);
        }
        RadioStatus::NoAdapter => {
            return (Appearance::Unavailable, "No Bluetooth adapter found".into());
        }
        RadioStatus::On | RadioStatus::Unknown => {}
    }

    let unknown_suffix = if radio == RadioStatus::Unknown {
        " · Bluetooth status unknown"
    } else {
        ""
    };

    match selected {
        Selected::Found(Headphones { name, link: Link::Disconnected, .. }) => {
            (Appearance::Disconnected, format!("{name} · Not connected"))
        }
        Selected::Found(Headphones { name, link: Link::CaptureOnly, .. }) => (
            Appearance::Unavailable,
            format!("{name} · Playback unavailable (mic active)"),
        ),
        Selected::Found(Headphones { name, link: Link::Unavailable, .. }) => (
            Appearance::Unavailable,
            format!("{name} · Unavailable{unknown_suffix}"),
        ),
        Selected::Missing { name, .. } => {
            let name = name.as_deref().unwrap_or("Selected headphones");
            (Appearance::Unavailable, format!("{name} · Unavailable{unknown_suffix}"))
        }
        Selected::None => (
            Appearance::Unavailable,
            format!("No Bluetooth headphones found{unknown_suffix}"),
        ),
        Selected::Found(Headphones { link: Link::Connected, .. }) => unreachable!(),
    }
}

/// Refreshes state off the UI thread before acting on a click or shortcut press.
fn toggle(window: HWND) {
    let mut shown = state();
    if shown.busy != Busy::No || shown.pending_click {
        return;
    }
    shown.pending_click = true;
    let worker = shown.worker.as_ref().map(WorkerSignal::clone_handle);
    drop(shown);

    if let Some(worker) = worker {
        worker.request(true);
    } else {
        state().pending_click = false;
        perform_toggle(window);
    }
}

/// A click on the icon or a press of the keyboard shortcut: connect if disconnected,
/// disconnect if connected.
fn perform_toggle(window: HWND) {
    let shown = state();
    let (selected, busy, radio) = (shown.selected.clone(), shown.busy, shown.radio);
    drop(shown);

    if busy != Busy::No {
        return;
    }
    if matches!(radio, RadioStatus::Off | RadioStatus::Disabled | RadioStatus::NoAdapter)
        && !selected.found().is_some_and(|h| h.link == Link::Connected)
    {
        open_bluetooth_settings();
        return;
    }

    match selected {
        Selected::Found(Headphones { id, link: Link::Connected, .. }) => {
            start(window, Busy::Disconnecting);
            bluetooth::disconnect(&id);
        }
        Selected::Found(Headphones { id, link: Link::Disconnected, .. }) => {
            start(window, Busy::Connecting);

            // Connecting takes a few seconds, so it happens off to the side.
            let address = window.0 as usize;
            let started = std::thread::Builder::new().spawn(move || unsafe {
                _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                let worked = bluetooth::connect(&id);
                if worked
                    && let Ok(all) = bluetooth::scan()
                    && let Some(speaker) = all
                        .into_iter()
                        .find(|h| bluetooth::same_device_id(&h.id, &id))
                        .and_then(|h| h.speaker)
                {
                    _ = bluetooth::make_default(&speaker);
                }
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
    request_refresh(false);

    if !worked
        && let Some(name) = state().selected.name().map(str::to_string)
    {
        notify(window, &name, "Couldn't connect. Are they switched on and nearby?");
    }
}

/// Asks which headphones the icon should stand for, and remembers the answer.
fn choose(window: HWND) {
    let mut shown = state();
    if !shown.scan_ok {
        drop(shown);
        return notify(
            window,
            "pods",
            "Couldn't read Windows audio devices. Open Bluetooth settings or try again.",
        );
    }
    if shown.all.is_empty() {
        let radio = shown.radio;
        drop(shown);
        let text = match radio {
            RadioStatus::Off => "Bluetooth is turned off. Turn on Bluetooth in Windows settings.",
            RadioStatus::Disabled => "Bluetooth is disabled in Windows.",
            RadioStatus::NoAdapter => "No Bluetooth adapter was found on this PC.",
            RadioStatus::On | RadioStatus::Unknown => {
                "No Bluetooth headphones found. Pair headphones in Windows Bluetooth settings, then click this icon."
            }
        };
        return notify(window, "pods", text);
    }
    if shown.asking {
        return;
    }
    shown.asking = true;
    let (mut all, current) = (shown.all.clone(), shown.selected.id().map(str::to_string));
    drop(shown);

    // Leave out headphones that can't be reached at all, unless that is every one of them.
    if all.iter().any(|headphones| headphones.link != Link::Unavailable) {
        all.retain(|headphones| headphones.link != Link::Unavailable);
    }

    // Closing the window without choosing keeps whatever the icon stands for now.
    let first_time = settings::chosen().is_none();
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
    request_refresh(false);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(id: &str, name: &str, link: Link, battery: Option<u8>) -> Headphones {
        Headphones {
            id: id.into(),
            name: name.into(),
            link,
            speaker: (link == Link::Connected).then(|| "speaker-id".into()),
            battery,
            last_connected: 1,
        }
    }

    #[test]
    fn chosen_device_is_preserved_when_temporarily_missing() {
        let other = sample("{BBBBBBBB-BBBB-BBBB-BBBB-BBBBBBBBBBBB}", "Other", Link::Disconnected, None);
        let selected = resolve_selection(
            Some("{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}"),
            &[other],
            Some("My Headphones"),
        );
        assert_eq!(
            selected,
            Selected::Missing {
                id: "{AAAAAAAA-AAAA-AAAA-AAAA-AAAAAAAAAAAA}".into(),
                name: Some("My Headphones".into()),
            }
        );
    }

    #[test]
    fn connected_playback_stays_visible_even_when_radio_is_unknown() {
        let h = sample("{1}", "Travis's headphones", Link::Connected, Some(85));
        let (appearance, tip) = present_status(true, &Selected::Found(h), RadioStatus::Unknown, Busy::No);
        assert_eq!(appearance, Appearance::Connected);
        assert_eq!(tip, "Travis's headphones · Connected · 85%");
    }

    #[test]
    fn unavailable_device_never_claims_bluetooth_is_off_unless_radio_is_confirmed_off() {
        let h = sample("{1}", "Travis's headphones", Link::Unavailable, None);

        let (app_on, tip_on) = present_status(true, &Selected::Found(h.clone()), RadioStatus::On, Busy::No);
        assert_eq!(app_on, Appearance::Unavailable);
        assert_eq!(tip_on, "Travis's headphones · Unavailable");

        let (app_unk, tip_unk) = present_status(true, &Selected::Found(h.clone()), RadioStatus::Unknown, Busy::No);
        assert_eq!(app_unk, Appearance::Unavailable);
        assert_eq!(tip_unk, "Travis's headphones · Unavailable · Bluetooth status unknown");

        let (app_off, tip_off) = present_status(true, &Selected::Found(h.clone()), RadioStatus::Off, Busy::No);
        assert_eq!(app_off, Appearance::RadioOff);
        assert_eq!(tip_off, "Travis's headphones · Bluetooth is off");

        let (app_dis, tip_dis) = present_status(true, &Selected::Found(h), RadioStatus::Disabled, Busy::No);
        assert_eq!(app_dis, Appearance::RadioOff);
        assert_eq!(tip_dis, "Travis's headphones · Bluetooth is disabled");
    }

    #[test]
    fn capture_only_does_not_claim_connected_playback() {
        let h = sample("{1}", "Travis's headphones", Link::CaptureOnly, None);
        let (appearance, tip) = present_status(true, &Selected::Found(h), RadioStatus::On, Busy::No);
        assert_eq!(appearance, Appearance::Unavailable);
        assert_eq!(tip, "Travis's headphones · Playback unavailable (mic active)");
    }

    #[test]
    fn empty_scan_and_scan_errors_and_no_adapter_are_distinct_and_truthful() {
        let (app_none, tip_none) = present_status(true, &Selected::None, RadioStatus::On, Busy::No);
        assert_eq!(app_none, Appearance::Unavailable);
        assert_eq!(tip_none, "No Bluetooth headphones found");

        let (app_unk, tip_unk) = present_status(true, &Selected::None, RadioStatus::Unknown, Busy::No);
        assert_eq!(app_unk, Appearance::Unavailable);
        assert_eq!(tip_unk, "No Bluetooth headphones found · Bluetooth status unknown");

        let (app_no_hw, tip_no_hw) = present_status(true, &Selected::None, RadioStatus::NoAdapter, Busy::No);
        assert_eq!(app_no_hw, Appearance::Unavailable);
        assert_eq!(tip_no_hw, "No Bluetooth adapter found");

        let (app_err, tip_err) = present_status(false, &Selected::None, RadioStatus::On, Busy::No);
        assert_eq!(app_err, Appearance::Unavailable);
        assert_eq!(tip_err, "Unable to check Bluetooth audio devices");
    }
}

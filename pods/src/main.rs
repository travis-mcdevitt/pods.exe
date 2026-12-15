//! pods: a tiny tray icon that is your Bluetooth headphones.
//!
//!   tray       the icon, the click, the menu, the shortcut
//!   chooser    asks which headphones the icon should stand for
//!   shortcut   asks for the keyboard shortcut that connects or disconnects them
//!   bluetooth  finds headphones, connects and disconnects them
//!   radio      observes Bluetooth radio power independently of audio endpoints
//!   device     reads PnP ancestry, container identity, battery, and last-connected facts
//!   glyph      draws the icon
//!   settings   remembers your choices

#![windows_subsystem = "windows"]

mod bluetooth;
mod chooser;
mod device;
mod glyph;
mod radio;
mod settings;
mod shortcut;
mod tray;

fn main() {
    tray::run();
}

#[cfg(test)]
mod live_probe {
    use crate::{bluetooth, device, radio};
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    /// Read-only hardware diagnostic: prints discovered Bluetooth headphones, adapter presence,
    /// and radio observation without changing Bluetooth state or audio routing.
    /// Run manually with: `cargo test live_read_only_snapshot -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_read_only_snapshot() {
        unsafe {
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let emulated = radio::is_emulated_architecture();
        let adapters = device::bluetooth_adapter_presence();
        let mut watcher = radio::RadioWatcher::new();
        let obs = watcher.observe(|| {});
        let devices = bluetooth::scan().expect("Core Audio scan should succeed");

        println!("arch={} emulated={emulated} adapters={adapters:?} radio={obs:?}", std::env::consts::ARCH);
        println!("discovered_count={}", devices.len());
        for d in &devices {
            println!(
                "  name={:?} id={} link={:?} speaker={:?} battery={:?} last_connected={}",
                d.name, d.id, d.link, d.speaker, d.battery, d.last_connected
            );
        }
    }
}

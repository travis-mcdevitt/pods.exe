//! pods: a tiny tray icon that is your Bluetooth headphones.
//!
//!   tray       the icon, the click, the menu, the shortcut
//!   chooser    asks which headphones the icon should stand for
//!   shortcut   asks for the keyboard shortcut that connects or disconnects them
//!   bluetooth  finds headphones, connects and disconnects them
//!   device     reads a device's battery level and when it last connected
//!   glyph      draws the icon
//!   settings   remembers your choices

#![windows_subsystem = "windows"]

mod bluetooth;
mod chooser;
mod device;
mod glyph;
mod settings;
mod shortcut;
mod tray;

fn main() {
    tray::run();
}

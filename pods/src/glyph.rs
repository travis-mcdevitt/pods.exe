//! Draws the tray icon: a single earbud.
//!
//!   connected      solid
//!   disconnected   faded
//!   unavailable    dimmed neutral (no slash)
//!   radio off      faded, with a slash through it (confirmed off/disabled radio only)
//!   busy           smaller, with a spinner turning around it: clockwise while connecting,
//!                  the other way while disconnecting
//!
//! The shapes are described by distance: for any point, how far is it from the edge of the
//! earbud? Points inside are painted, points near the edge are painted partly, and that gives
//! smooth outlines at any size without a graphics library.

use std::f32::consts::TAU;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
use windows::core::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Connected,
    Disconnected,
    Unavailable,
    RadioOff,
}

/// The icon for a state, coloured to suit the taskbar. The caller destroys it.
/// `spin` is how far round the spinner is, from 0 to 1, or None for no spinner.
/// A negative `spin` turns the other way.
pub fn icon(appearance: Appearance, light_taskbar: bool, size: i32, spin: Option<f32>) -> Result<HICON> {
    let pixels = paint(appearance, light_taskbar, size as usize, spin);
    let mask = vec![0u8; pixels.len() / 4];

    unsafe {
        let colour = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr().cast()));
        let mask = CreateBitmap(size, size, 1, 1, Some(mask.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: true.into(),
            hbmColor: colour,
            hbmMask: mask,
            ..Default::default()
        });
        _ = DeleteObject(colour.into());
        _ = DeleteObject(mask.into());
        icon
    }
}

/// Paints the icon as rows of blue, green, red, alpha bytes.
fn paint(appearance: Appearance, light_taskbar: bool, size: usize, spin: Option<f32>) -> Vec<u8> {
    let ink = if light_taskbar { 0 } else { 255 };
    let strength = match appearance {
        Appearance::Connected => 1.0,
        Appearance::Disconnected | Appearance::RadioOff => 0.43,
        Appearance::Unavailable => 0.28,
    };
    let zoom = size as f32 / 16.0;

    // While the spinner turns, the earbud shrinks towards the middle to make room for it.
    let shrink = if spin.is_some() { 0.68 } else { 1.0 };

    let mut pixels = Vec::with_capacity(size * size * 4);
    for row in 0..size {
        for column in 0..size {
            // Every shape is drawn on a 16 by 16 grid with (0, 0) at the centre.
            let (x, y) = ((column as f32 + 0.5) / zoom - 8.0, (row as f32 + 0.5) / zoom - 8.0);

            let mut alpha = coverage(earbud(x / shrink, y / shrink) * shrink, zoom) * strength;
            if appearance == Appearance::RadioOff {
                alpha = alpha.max(coverage(slash(x, y), zoom));
            }
            if let Some(turn) = spin {
                // Turning the other way is the same picture seen in a mirror.
                alpha = alpha.max(coverage(ring(x, y), zoom) * tail(x * turn.signum(), y, turn.abs()));
            }
            pixels.extend([ink, ink, ink, (alpha * 255.0) as u8]);
        }
    }
    pixels
}

/// How much of a pixel is inside a shape, given the pixel's distance from the shape's edge.
/// Negative distances are inside.
fn coverage(distance: f32, zoom: f32) -> f32 {
    (0.5 - distance * zoom).clamp(0.0, 1.0)
}

/// Distance from the earbud: a round head that sits in the ear, and a stem hanging below it.
fn earbud(x: f32, y: f32) -> f32 {
    let head = (x + 0.9).hypot(y + 2.9) - 3.6;
    let stem = line(x, y, (1.5, -2.6), (1.5, 5.2)) - 1.45;
    head.min(stem)
}

/// Distance from the diagonal stroke that crosses the icon out.
fn slash(x: f32, y: f32) -> f32 {
    line(x, y, (-5.8, 6.0), (5.8, -5.6)) - 0.75
}

/// Distance from the circle the spinner travels along.
fn ring(x: f32, y: f32) -> f32 {
    (x.hypot(y) - 7.1).abs() - 0.6
}

/// How bright the spinner is at a point: brightest at its head, fading away behind it.
fn tail(x: f32, y: f32, turn: f32) -> f32 {
    let angle = y.atan2(x) / TAU;
    (angle - turn).rem_euclid(1.0)
}

/// Distance from a point to the straight line between two others.
fn line(x: f32, y: f32, from: (f32, f32), to: (f32, f32)) -> f32 {
    let (along_x, along_y) = (to.0 - from.0, to.1 - from.1);
    let along = ((x - from.0) * along_x + (y - from.1) * along_y) / (along_x * along_x + along_y * along_y);
    let along = along.clamp(0.0, 1.0);

    (x - from.0 - along * along_x).hypot(y - from.1 - along * along_y)
}

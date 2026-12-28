//! Generates 16x16 RGBA tray badge icons per state so zero external binary assets are needed.

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
use tray_icon::Icon;

use crate::menu::TrayIconState;

const ICON_SIZE: usize = 16;

/// Returns `(r, g, b)` accent color matching each `TrayIconState`.
pub const fn state_rgb(state: TrayIconState) -> (u8, u8, u8) {
    match state {
        TrayIconState::Idle => (76, 141, 246),
        TrayIconState::Syncing => (38, 198, 162),
        TrayIconState::Paused => (156, 163, 175),
        TrayIconState::Warning => (245, 158, 11),
    }
}

/// Renders an anti-aliased circular RGBA badge icon for the active tray state.
#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
pub fn render_tray_icon(state: TrayIconState) -> Result<Icon, tray_icon::BadIcon> {
    let (r, g, b) = state_rgb(state);
    let mut rgba = Vec::with_capacity(ICON_SIZE * ICON_SIZE * 4);
    let center = (ICON_SIZE as f32 - 1.0) / 2.0;
    let radius = 6.2_f32;

    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let alpha = ((radius + 0.6 - dist).clamp(0.0, 1.0) * 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
    }
    Icon::from_rgba(rgba, ICON_SIZE as u32, ICON_SIZE as u32)
}

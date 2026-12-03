//! The video settings ([`crate::draw::video`]) on the winit window.

use crate::draw::video::{clamp_to_panel, set_modes, video, Mode, Video};
use winit::dpi::PhysicalSize;
use winit::window::{Fullscreen, Window, WindowAttributes};

/// The window as the saved settings describe it. Exclusive full screen opens borderless; its video
/// mode is picked once the monitor is known ([`apply`]).
pub(super) fn attributes(v: &Video) -> WindowAttributes {
    let attributes = Window::default_attributes().with_title("Postal 2 Rust").with_inner_size(PhysicalSize::new(v.width, v.height));
    match v.mode {
        Mode::Windowed => attributes,
        Mode::Borderless | Mode::Fullscreen => attributes.with_fullscreen(Some(Fullscreen::Borderless(None))),
    }
}

/// Lists the monitor's video modes for the options menu.
pub(super) fn list_modes(window: &Window) {
    if let Some(monitor) = window.current_monitor() {
        set_modes(monitor.video_modes().map(|m| (m.size().width, m.size().height, m.refresh_rate_millihertz())));
    }
}

/// Gives the window the mode and size now wanted. VSync is a property of the GL surface and takes
/// effect at the next start.
pub(super) fn apply(window: &Window) {
    let mut v = video();
    let monitor = window.current_monitor();
    clamp_to_panel(&mut v, monitor.as_ref().map(|m| (m.size().width, m.size().height)));
    let now = window.inner_size();
    println!("video: apply {}x{} {:?} vsync {} grade {} (window {}x{} scale {})", v.width, v.height, v.mode, v.vsync, crate::draw::video::grade(&v).is_some(), now.width, now.height, window.scale_factor());
    let fullscreen = match v.mode {
        Mode::Windowed => None,
        Mode::Borderless => Some(Fullscreen::Borderless(None)),
        Mode::Fullscreen => monitor
            .and_then(|m| m.video_modes().filter(|m| m.size() == PhysicalSize::new(v.width, v.height) && m.bit_depth() >= 24).max_by_key(|m| m.refresh_rate_millihertz()))
            .map_or(Some(Fullscreen::Borderless(None)), |m| Some(Fullscreen::Exclusive(m))),
    };
    if window.fullscreen() != fullscreen {
        window.set_fullscreen(fullscreen);
    }
    if v.mode == Mode::Windowed && (now.width, now.height) != (v.width, v.height) {
        let _ = window.request_inner_size(PhysicalSize::new(v.width, v.height));
    }
}

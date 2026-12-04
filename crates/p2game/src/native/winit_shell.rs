//! The game in a winit window (X11).

use super::app::{App, Shell};
use super::display;
use crate::draw::video;
use p2gles::bridge;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{CursorGrabMode, Window, WindowId};

struct WinitApp {
    app: App,
    window: Option<Window>,
    /// The window's size, kept from `Resized`: on X11 `inner_size` is a server round trip
    /// (XGetGeometry), and the frame asked for it every time.
    size: (u32, u32),
}

struct WinitShell<'a> {
    window: &'a Window,
    events: &'a ActiveEventLoop,
    size: (u32, u32),
}

impl Shell for WinitShell<'_> {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn apply_video(&self) {
        display::apply(self.window);
    }
    fn warp_cursor(&self, x: f32, y: f32) {
        let _ = self.window.set_cursor_position(winit::dpi::PhysicalPosition::new(x, y));
    }
    fn grab(&self, on: bool) {
        if on {
            if self.window.set_cursor_grab(CursorGrabMode::Locked).is_err() {
                let _ = self.window.set_cursor_grab(CursorGrabMode::Confined);
            }
        } else {
            let _ = self.window.set_cursor_grab(CursorGrabMode::None);
        }
        self.window.set_cursor_visible(!on);
    }
    fn focused(&self) -> bool {
        self.window.has_focus()
    }
    fn exit(&self) {
        self.events.exit();
    }
    fn exiting(&self) -> bool {
        self.events.exiting()
    }
}

/// Runs the game in a winit window until it closes; Err if there is no window system.
pub(super) fn run(app: App) -> Result<App, (App, String)> {
    let events = match EventLoop::new() {
        Ok(e) => e,
        Err(e) => return Err((app, format!("no window system: {e}"))),
    };
    events.set_control_flow(ControlFlow::Poll);
    let mut w = WinitApp { app, window: None, size: (0, 0) };
    if let Err(e) = events.run_app(&mut w) {
        eprintln!("window loop: {e}");
    }
    // GL before the window.
    w.app.close();
    drop(w.window.take());
    Ok(w.app)
}

impl ApplicationHandler for WinitApp {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.app.is_open() {
            return;
        }
        let opened = (|| {
            let settings = video::video();
            let window = events.create_window(display::attributes(&settings)).map_err(|e| format!("window: {e}"))?;
            display::list_modes(&window);
            let size = window.inner_size();
            self.size = (size.width, size.height);
            // SAFETY: the window is dropped only after `App::close` has dropped the GL link.
            let surfaces = unsafe { bridge::surfaces(&window, (size.width, size.height), settings.vsync) }?;
            self.window = Some(window);
            self.app.open(surfaces)
        })();
        if let Err(e) = opened {
            super::fail(&format!("cannot open the OpenGL ES 3.0 window: {e}"));
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        self.app.input.window(&event);
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Resized(s) => self.size = (s.width, s.height),
            WindowEvent::RedrawRequested => {
                if let Some(window) = &self.window {
                    self.app.frame(&WinitShell { window, events, size: self.size });
                }
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        self.app.input.device(&event);
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

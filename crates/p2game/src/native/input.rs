//! winit events gathered into one frame of input.

use crate::draw::pilot::PilotInput;
use p2input::pad::Pads;
use p2input::raw::{RawFrame, Wheel, PIXELS_PER_NOTCH};
use p2input::winit_map::{char_from_keycode, key_from_keycode, key_from_mouse};
use p2input::{InputEvent, Key};
use winit::event::{DeviceEvent, ElementState, MouseScrollDelta, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

#[derive(Default)]
pub(super) struct Input {
    raw: RawFrame,
    /// Keys and buttons currently down: released when the window loses focus.
    held: Vec<Key>,
    shift: [bool; 2],
    typed: Vec<char>,
    wheel: Wheel,
    scroll: (f32, bool),
    /// Cursor position in window pixels, while it is over the window.
    pub(super) cursor: Option<(f32, f32)>,
    /// A pilot plays: the OS keyboard and mouse are ignored.
    piloted: bool,
    /// Gamepads (none while a pilot plays).
    pads: Option<Pads>,
}

/// One frame's worth of input.
pub(super) struct Taken {
    pub(super) events: Vec<InputEvent>,
    pub(super) typed: Vec<char>,
    /// A gamepad asked to quit (Start+Select).
    pub(super) quit: bool,
}

impl Input {
    pub(super) fn new(piloted: bool) -> Input {
        Input { piloted, pads: (!piloted).then(Pads::new), ..Input::default() }
    }

    pub(super) fn window(&mut self, event: &WindowEvent) {
        if self.piloted {
            return;
        }
        match event {
            WindowEvent::KeyboardInput { event, .. } if !event.repeat => {
                let PhysicalKey::Code(code) = event.physical_key else { return };
                let down = event.state == ElementState::Pressed;
                match code {
                    KeyCode::ShiftLeft => self.shift[0] = down,
                    KeyCode::ShiftRight => self.shift[1] = down,
                    _ => {}
                }
                if down {
                    self.typed.extend(char_from_keycode(code, self.shift.contains(&true)));
                }
                if let Some(key) = key_from_keycode(code) {
                    self.button(key, down);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(key) = key_from_mouse(*button) {
                    self.button(key, *state == ElementState::Pressed);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (lines, pixels) = match delta {
                    MouseScrollDelta::LineDelta(_, y) => (*y, false),
                    MouseScrollDelta::PixelDelta(p) => (p.y as f32 / PIXELS_PER_NOTCH, true),
                };
                self.scroll(lines, pixels);
            }
            WindowEvent::CursorMoved { position, .. } => self.cursor = Some((position.x as f32, position.y as f32)),
            WindowEvent::CursorLeft { .. } => self.cursor = None,
            WindowEvent::Focused(false) => self.focus_lost(),
            _ => {}
        }
    }

    pub(super) fn device(&mut self, event: &DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && !self.piloted
        {
            self.motion(delta.0 as f32, delta.1 as f32);
        }
    }

    /// Relative mouse motion in pixels, y down.
    pub(super) fn motion(&mut self, x: f32, y: f32) {
        self.raw.motion.0 += x;
        self.raw.motion.1 += y;
    }

    /// Wheel movement in notches (`pixels`: the device reported pixels).
    pub(super) fn scroll(&mut self, lines: f32, pixels: bool) {
        self.scroll = (self.scroll.0 + lines, pixels);
    }

    pub(super) fn typed(&mut self, c: char) {
        self.typed.push(c);
    }

    /// Everything held is released (the window lost the keyboard).
    pub(super) fn focus_lost(&mut self) {
        self.shift = [false; 2];
        for key in std::mem::take(&mut self.held) {
            self.raw.released.push(key);
        }
    }

    pub(super) fn piloted(&self) -> bool {
        self.piloted
    }

    /// Input from the pilot, as if the window had sent it.
    pub(super) fn pilot(&mut self, input: PilotInput) {
        match input {
            PilotInput::Key(key, down) => self.button(key, down),
            PilotInput::Motion(x, y) => self.motion(x, y),
            PilotInput::Cursor(x, y) => self.cursor = Some((x, y)),
        }
    }

    pub(super) fn button(&mut self, key: Key, down: bool) {
        let was = self.held.iter().position(|&k| k == key);
        match (down, was) {
            (true, None) => {
                self.held.push(key);
                self.raw.pressed.push(key);
            }
            (false, Some(i)) => {
                self.held.swap_remove(i);
                self.raw.released.push(key);
            }
            _ => {}
        }
    }

    /// What happened since the last call.
    pub(super) fn take(&mut self) -> Taken {
        let (lines, pixels) = std::mem::take(&mut self.scroll);
        let mut raw = std::mem::take(&mut self.raw);
        raw.wheel = self.wheel.add(lines, pixels);
        // Scripted test runs (P2GAME_EXEC/HOLD) ignore the OS keyboard and mouse.
        if std::env::var_os("P2GAME_EXEC").is_some() || std::env::var_os("P2GAME_HOLD").is_some() {
            self.typed.clear();
            return Taken { events: Vec::new(), typed: Vec::new(), quit: false };
        }
        let mut events = raw.events();
        let mut quit = false;
        if let Some(pads) = &mut self.pads {
            events.extend(pads.events());
            quit = pads.quit_wanted();
        }
        Taken { events, typed: std::mem::take(&mut self.typed), quit }
    }
}

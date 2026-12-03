//! One frame of raw input, whatever window backend gathered it, as UE2 events.

use crate::input::InputEvent;
use crate::keys::{Action, Key};

/// What the keyboard, mouse and pads did since the previous frame.
#[derive(Default)]
pub struct RawFrame {
    /// Keys and buttons that went down, in the backend's order.
    pub pressed: Vec<Key>,
    /// Keys and buttons that came up.
    pub released: Vec<Key>,
    /// Relative mouse motion in window coordinates (y down).
    pub motion: (f32, f32),
    /// Whole wheel notches, positive up (see [`Wheel`]).
    pub wheel: f32,
}

impl RawFrame {
    /// Presses, releases, `IST_Axis` for mouse X/Y (Y inverted: UE2 mouse Y grows upward) and
    /// wheel notches as press+release of MouseWheelUp/Down.
    pub fn events(&self) -> Vec<InputEvent> {
        let mut out = Vec::new();
        out.extend(self.pressed.iter().map(|&key| InputEvent { key, action: Action::Press, delta: 0.0 }));
        out.extend(self.released.iter().map(|&key| InputEvent { key, action: Action::Release, delta: 0.0 }));
        let (x, y) = self.motion;
        if x != 0.0 {
            out.push(InputEvent { key: Key::MOUSE_X, action: Action::Axis, delta: x });
        }
        if y != 0.0 {
            out.push(InputEvent { key: Key::MOUSE_Y, action: Action::Axis, delta: -y });
        }
        if self.wheel != 0.0 {
            let key = if self.wheel > 0.0 { Key::MOUSE_WHEEL_UP } else { Key::MOUSE_WHEEL_DOWN };
            for _ in 0..(self.wheel.abs().round().max(1.0) as usize) {
                out.push(InputEvent { key, action: Action::Press, delta: 0.0 });
                out.push(InputEvent { key, action: Action::Release, delta: 0.0 });
            }
        }
        out
    }
}

/// Pixel scroll deltas (touchpads, smooth scrolling) to one notch.
pub const PIXELS_PER_NOTCH: f32 = 20.0;

/// Whole wheel notches from a device that may report many small fractions per notch: every one of
/// them counting as a full step ran the weapon selector from end to end on a light roll. Fractions
/// add up across frames; reversing direction drops the remainder.
#[derive(Default)]
pub struct Wheel {
    remainder: f32,
    logged: u32,
}

impl Wheel {
    /// Adds this frame's scroll in notches (`pixels`: the device reported pixels, for the log) and
    /// returns the whole notches to deliver now.
    pub fn add(&mut self, lines: f32, pixels: bool) -> f32 {
        if lines != 0.0 {
            // The first events go to the log, to tell a jumpy selector from a jumpy device
            // (`P2GAME_WHEEL_LOG=0` silences it).
            if self.logged < 200 && std::env::var("P2GAME_WHEEL_LOG").map_or(true, |v| v != "0") {
                self.logged += 1;
                println!("wheel: {} {lines:.3}", if pixels { "pixels" } else { "lines" });
            }
            if self.remainder * lines < 0.0 {
                self.remainder = 0.0;
            }
            self.remainder += lines;
        }
        let whole = self.remainder.trunc();
        self.remainder -= whole;
        whole
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_add_up_to_whole_notches() {
        let mut w = Wheel::default();
        assert_eq!(w.add(0.4, false), 0.0);
        assert_eq!(w.add(0.4, false), 0.0);
        assert_eq!(w.add(0.4, false), 1.0);
        // Reversing drops what was left.
        assert_eq!(w.add(-0.9, false), 0.0);
        assert_eq!(w.add(-0.2, false), -1.0);
    }

    #[test]
    fn mouse_up_is_positive_for_the_script() {
        let f = RawFrame { motion: (0.0, 3.0), wheel: -2.0, ..Default::default() };
        let e = f.events();
        assert_eq!((e[0].key, e[0].delta), (Key::MOUSE_Y, -3.0));
        assert_eq!(e.len(), 5);
        assert!(e[1..].iter().all(|e| e.key == Key::MOUSE_WHEEL_DOWN));
    }
}

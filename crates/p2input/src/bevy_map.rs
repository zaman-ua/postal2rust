//! Bevy keyboard/mouse/gamepad to UE2 `EInputKey` mapping (feature `bevy`).

use crate::keys::Key;
use crate::raw::RawFrame;
use bevy::input::gamepad::GamepadButton;
use bevy::input::keyboard::KeyCode;
use bevy::input::mouse::MouseButton;

crate::keytable::key_tables!(KeyCode);

pub use crate::input::InputEvent;

pub fn key_from_mouse(b: MouseButton) -> Option<Key> {
    Some(match b {
        MouseButton::Left => Key::LEFT_MOUSE,
        MouseButton::Right => Key::RIGHT_MOUSE,
        MouseButton::Middle => Key::MIDDLE_MOUSE,
        MouseButton::Back => Key::MOUSE4,
        MouseButton::Forward => Key::MOUSE5,
        _ => return None,
    })
}

/// Gamepad buttons map to Joy1..Joy16 in DirectInput order (A, B, X, Y, LB, RB, Back, Start,
/// LS, RS, then the d-pad as Joy11..14 and the triggers as Joy15/16).
pub fn key_from_gamepad(b: GamepadButton) -> Option<Key> {
    use GamepadButton as G;
    let n = match b {
        G::South => 1,
        G::East => 2,
        G::West => 3,
        G::North => 4,
        G::LeftTrigger => 5,
        G::RightTrigger => 6,
        G::Select => 7,
        G::Start => 8,
        G::LeftThumb => 9,
        G::RightThumb => 10,
        G::DPadUp => 11,
        G::DPadDown => 12,
        G::DPadLeft => 13,
        G::DPadRight => 14,
        G::LeftTrigger2 => 15,
        G::RightTrigger2 => 16,
        _ => return None,
    };
    Key::joy(n)
}

/// This frame's UE2 events from Bevy's button inputs, mouse motion and whole wheel notches.
pub fn collect_events(
    keys: &bevy::input::ButtonInput<KeyCode>,
    mouse: &bevy::input::ButtonInput<MouseButton>,
    motion: bevy::math::Vec2,
    wheel: f32,
    pads: &[&bevy::input::ButtonInput<GamepadButton>],
) -> Vec<InputEvent> {
    let mut f = RawFrame { motion: (motion.x, motion.y), wheel, ..Default::default() };
    f.pressed.extend(keys.get_just_pressed().filter_map(|k| key_from_keycode(*k)));
    f.released.extend(keys.get_just_released().filter_map(|k| key_from_keycode(*k)));
    f.pressed.extend(mouse.get_just_pressed().filter_map(|b| key_from_mouse(*b)));
    f.released.extend(mouse.get_just_released().filter_map(|b| key_from_mouse(*b)));
    for p in pads {
        f.pressed.extend(p.get_just_pressed().filter_map(|b| key_from_gamepad(*b)));
        f.released.extend(p.get_just_released().filter_map(|b| key_from_gamepad(*b)));
    }
    f.events()
}

/// The character typed for `KeyType` events (Bevy text input), if printable.
pub fn typed_char(text: &str) -> Option<char> {
    text.chars().next().filter(|c| !c.is_control())
}

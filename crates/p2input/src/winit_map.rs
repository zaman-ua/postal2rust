//! winit keyboard and mouse to UE2 `EInputKey` mapping (feature `winit`).

use crate::keys::Key;
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

crate::keytable::key_tables!(KeyCode);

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

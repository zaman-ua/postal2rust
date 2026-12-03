//! Tables shared by the window backends: Bevy's and winit's key codes carry the same variant
//! names, so one table serves both.

/// Defines `key_from_keycode` (UE2 key for a physical key, US layout names like the original) and
/// `char_from_keycode` (the character a key types on that layout) for a `KeyCode` type.
macro_rules! key_tables {
    ($key_code:ty) => {
        /// UE2 key for a key code (physical key positions, US layout names like the original).
        pub fn key_from_keycode(k: $key_code) -> Option<crate::keys::Key> {
            use crate::keys::Key;
            type K = $key_code;
            Some(match k {
                K::Backspace => Key::BACKSPACE,
                K::Tab => Key::TAB,
                K::Enter | K::NumpadEnter => Key::ENTER,
                K::ShiftLeft => Key::SHIFT,
                K::ShiftRight => Key::SHIFT,
                K::ControlLeft | K::ControlRight => Key::CTRL,
                K::AltLeft | K::AltRight => Key::ALT,
                K::Pause => Key::PAUSE,
                K::CapsLock => Key::CAPS_LOCK,
                K::Escape => Key::ESCAPE,
                K::Space => Key::SPACE,
                K::PageUp => Key::PAGE_UP,
                K::PageDown => Key::PAGE_DOWN,
                K::End => Key::END,
                K::Home => Key::HOME,
                K::ArrowLeft => Key::LEFT,
                K::ArrowUp => Key::UP,
                K::ArrowRight => Key::RIGHT,
                K::ArrowDown => Key::DOWN,
                K::PrintScreen => Key::PRINT_SCRN,
                K::Insert => Key::INSERT,
                K::Delete => Key::DELETE,
                K::Digit0 => Key(0x30),
                K::Digit1 => Key(0x31),
                K::Digit2 => Key(0x32),
                K::Digit3 => Key(0x33),
                K::Digit4 => Key(0x34),
                K::Digit5 => Key(0x35),
                K::Digit6 => Key(0x36),
                K::Digit7 => Key(0x37),
                K::Digit8 => Key(0x38),
                K::Digit9 => Key(0x39),
                K::KeyA => Key(b'A'),
                K::KeyB => Key(b'B'),
                K::KeyC => Key(b'C'),
                K::KeyD => Key(b'D'),
                K::KeyE => Key(b'E'),
                K::KeyF => Key(b'F'),
                K::KeyG => Key(b'G'),
                K::KeyH => Key(b'H'),
                K::KeyI => Key(b'I'),
                K::KeyJ => Key(b'J'),
                K::KeyK => Key(b'K'),
                K::KeyL => Key(b'L'),
                K::KeyM => Key(b'M'),
                K::KeyN => Key(b'N'),
                K::KeyO => Key(b'O'),
                K::KeyP => Key(b'P'),
                K::KeyQ => Key(b'Q'),
                K::KeyR => Key(b'R'),
                K::KeyS => Key(b'S'),
                K::KeyT => Key(b'T'),
                K::KeyU => Key(b'U'),
                K::KeyV => Key(b'V'),
                K::KeyW => Key(b'W'),
                K::KeyX => Key(b'X'),
                K::KeyY => Key(b'Y'),
                K::KeyZ => Key(b'Z'),
                K::Numpad0 => Key(0x60),
                K::Numpad1 => Key(0x61),
                K::Numpad2 => Key(0x62),
                K::Numpad3 => Key(0x63),
                K::Numpad4 => Key(0x64),
                K::Numpad5 => Key(0x65),
                K::Numpad6 => Key(0x66),
                K::Numpad7 => Key(0x67),
                K::Numpad8 => Key(0x68),
                K::Numpad9 => Key(0x69),
                K::NumpadMultiply => Key::GREY_STAR,
                K::NumpadAdd => Key::GREY_PLUS,
                K::NumpadSubtract => Key::GREY_MINUS,
                K::NumpadDecimal => Key::NUMPAD_PERIOD,
                K::NumpadDivide => Key::GREY_SLASH,
                K::F1 => Key(0x70),
                K::F2 => Key(0x71),
                K::F3 => Key(0x72),
                K::F4 => Key(0x73),
                K::F5 => Key(0x74),
                K::F6 => Key(0x75),
                K::F7 => Key(0x76),
                K::F8 => Key(0x77),
                K::F9 => Key(0x78),
                K::F10 => Key(0x79),
                K::F11 => Key(0x7A),
                K::F12 => Key(0x7B),
                K::NumLock => Key::NUM_LOCK,
                K::ScrollLock => Key::SCROLL_LOCK,
                K::Semicolon => Key::SEMICOLON,
                K::Equal => Key::EQUALS,
                K::Comma => Key::COMMA,
                K::Minus => Key::MINUS,
                K::Period => Key::PERIOD,
                K::Slash => Key::SLASH,
                K::Backquote => Key::TILDE,
                K::BracketLeft => Key::LEFT_BRACKET,
                K::Backslash => Key::BACKSLASH,
                K::BracketRight => Key::RIGHT_BRACKET,
                K::Quote => Key::SINGLE_QUOTE,
                _ => return None,
            })
        }

        /// Printable character for a key press (US layout), for `KeyType`.
        pub fn char_from_keycode(k: $key_code, shift: bool) -> Option<char> {
            type K = $key_code;
            let pick = |plain: char, shifted: char| if shift { shifted } else { plain };
            Some(match k {
                K::Space => ' ',
                K::Digit0 => pick('0', ')'),
                K::Digit1 => pick('1', '!'),
                K::Digit2 => pick('2', '@'),
                K::Digit3 => pick('3', '#'),
                K::Digit4 => pick('4', '$'),
                K::Digit5 => pick('5', '%'),
                K::Digit6 => pick('6', '^'),
                K::Digit7 => pick('7', '&'),
                K::Digit8 => pick('8', '*'),
                K::Digit9 => pick('9', '('),
                K::Minus => pick('-', '_'),
                K::Equal => pick('=', '+'),
                K::Period => pick('.', '>'),
                K::Comma => pick(',', '<'),
                K::Slash => pick('/', '?'),
                K::Semicolon => pick(';', ':'),
                K::Quote => pick('\'', '"'),
                _ => {
                    let name = format!("{k:?}");
                    let l = name.strip_prefix("Key")?;
                    let ch = l.chars().next().filter(|_| l.len() == 1)?;
                    pick(ch.to_ascii_lowercase(), ch.to_ascii_uppercase())
                }
            })
        }
    };
}

pub(crate) use key_tables;

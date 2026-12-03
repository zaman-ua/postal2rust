//! [`crate::draw::pilot`] through Bevy's keyboard and mouse messages.

use crate::draw::pilot::{Pilot, PilotInput};
use crate::window::Sim;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key as LogicalKey, KeyboardInput, NativeKey};
use bevy::input::mouse::{MouseButtonInput, MouseMotion};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use p2input::Key;

pub(crate) struct PilotPlugin;

impl Plugin for PilotPlugin {
    fn build(&self, app: &mut App) {
        if let Some(p) = Pilot::from_env() {
            app.insert_non_send(p);
            app.add_systems(PreUpdate, pilot.before(bevy::input::InputSystems));
        }
    }
}

/// The key code the pilot's keys are typed with.
fn code(key: Key) -> Option<KeyCode> {
    use KeyCode as C;
    const CODES: [KeyCode; 50] = [
        C::Space, C::Enter, C::Escape, C::Tab, C::ShiftLeft, C::ControlLeft, C::BracketLeft, C::BracketRight, C::F3, C::F10, C::F11, C::Delete, C::End, C::ArrowUp,
        C::KeyA, C::KeyB, C::KeyC, C::KeyD, C::KeyE, C::KeyF, C::KeyG, C::KeyH, C::KeyI, C::KeyJ, C::KeyK, C::KeyL, C::KeyM, C::KeyN, C::KeyO, C::KeyP, C::KeyQ, C::KeyR,
        C::KeyS, C::KeyT, C::KeyU, C::KeyV, C::KeyW, C::KeyX, C::KeyY, C::KeyZ,
        C::Digit0, C::Digit1, C::Digit2, C::Digit3, C::Digit4, C::Digit5, C::Digit6, C::Digit7, C::Digit8, C::Digit9,
    ];
    CODES.into_iter().find(|&c| p2input::bevy_map::key_from_keycode(c) == Some(key))
}

#[allow(clippy::too_many_arguments)]
fn pilot(
    mut p: NonSendMut<Pilot>,
    mut sim: NonSendMut<Sim>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut keys: ResMut<Messages<KeyboardInput>>,
    mut buttons: ResMut<Messages<MouseButtonInput>>,
    mut motion: ResMut<Messages<MouseMotion>>,
    mut commands: Commands,
    mut out: Local<Vec<PilotInput>>,
) {
    for path in p.take_shots() {
        if let Some(dir) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        commands.spawn(bevy::render::view::screenshot::Screenshot::primary_window()).observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
    }
    if std::env::var_os("P2GAME_REAL").is_none() {
        keys.drain().for_each(drop);
        buttons.drain().for_each(drop);
        motion.drain().for_each(drop);
    }
    let Ok((window, mut win)) = windows.single_mut() else { return };
    p.run(&mut sim.game, &mut out);
    for input in out.drain(..) {
        match input {
            PilotInput::Key(key, down) => {
                let state = if down { ButtonState::Pressed } else { ButtonState::Released };
                if key == Key::LEFT_MOUSE {
                    buttons.write(MouseButtonInput { button: MouseButton::Left, state, window });
                } else if let Some(key_code) = code(key) {
                    keys.write(KeyboardInput { key_code, logical_key: LogicalKey::Unidentified(NativeKey::Unidentified), state, text: None, repeat: false, window });
                }
            }
            PilotInput::Motion(x, y) => {
                motion.write(MouseMotion { delta: Vec2::new(x, y) });
            }
            PilotInput::Cursor(x, y) => win.set_cursor_position(Some(Vec2::new(x, y))),
        }
    }
}

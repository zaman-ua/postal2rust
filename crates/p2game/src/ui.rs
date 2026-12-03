//! Windowed-mode 2D layer: the POSTAL 2 HUD, menus (UWindow shell), console and screens drawn by
//! the original script through the Canvas natives, and player input through p2input.
//!
//! The engine side (interaction graph, key routing, PlayerTick, HUD/menu render passes) is the
//! Bevy-free [`p2game::frontend::Frontend`], shared with `--smoke`. This module adapts it to Bevy:
//! keyboard/mouse become UE2 input events, the canvas items it produced go to p2canvas's overlay
//! renderer, and the OS cursor follows script mouse warps.
//!
//! While a menu or screen wants the mouse, the OS cursor drives the UWindow cursor and
//! [`UiInput::captured`] is set so the fly camera stays still.

use crate::draw::characters::OwnBody;
use p2game::frontend::{draw_scene_titles, player_camera, FrameInput, Frontend};
use crate::window::Sim;
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll};
use bevy::prelude::*;
use p2canvas::natives;
use p2canvas::{CanvasPlugin, HudCanvas};
use uscript::vm::ObjId;

/// Input state shared with the fly camera: true while a menu/screen/console owns input.
#[derive(Resource, Default)]
pub(crate) struct UiInput {
    pub(crate) captured: bool,
    /// The game owns the mouse (in-game first-person look); the fly camera should not move.
    pub(crate) game_look: bool,
    /// The 3D view is the player's eye, including while a pause menu or screen is up (the
    /// player's own head and glasses stay hidden then, FIDELITY #20).
    pub(crate) player_view: bool,
}

/// The front end for the running game (non-send: it holds VM-side state).
pub(crate) struct UiState {
    pub(crate) front: Frontend,
    /// `--smoke --windowed`: scripted input and stage checks replace the user's input.
    pub(crate) smoke: Option<crate::smoke::WindowedSmoke>,
}

pub(crate) struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        // `ui_frame` itself is chained into window.rs's frame (after the script tick).
        app.init_resource::<UiInput>();
    }
}

/// Builds the UI layer for a running game: canvas renderer, natives, extension host. Call from
/// `window::run` before the app starts (the first level is already booted).
pub(crate) fn install(app: &mut App, sim: &mut Sim, game_root: &std::path::Path) {
    let lib = sim.game.host.lib.clone();
    let drive_player = !std::env::args().any(|a| a == "--fly");
    let front = Frontend::install(&mut sim.game, game_root, 1600, 900, drive_player);
    app.add_plugins(CanvasPlugin { lib, clear: None, bevy_flush: !crate::gles::hud_direct() }).insert_non_send(UiState { front, smoke: crate::smoke::WindowedSmoke::from_args() });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ui_frame(
    mut sim: NonSendMut<Sim>,
    mut ui: NonSendMut<UiState>,
    mut hud: ResMut<HudCanvas>,
    mut capture: ResMut<UiInput>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    mut wheel: Local<p2input::raw::Wheel>,
    mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut commands: Commands,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(mut win) = windows.single_mut() else { return };
    let _t = crate::window::SysTimer::new("ui_frame");
    let (w, h) = (win.physical_width().max(1) as i32, win.physical_height().max(1) as i32);
    let dt = time.delta_secs().clamp(0.0, 0.2);
    let pixels = scroll.unit == bevy::input::mouse::MouseScrollUnit::Pixel;
    let lines = if pixels { scroll.delta.y / p2input::raw::PIXELS_PER_NOTCH } else { scroll.delta.y };
    let mut events = p2input::bevy_map::collect_events(&keys, &mouse, motion.delta, wheel.add(lines, pixels), &[]);
    let shift = keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight);
    let mut typed: Vec<char> = keys.get_just_pressed().filter_map(|k| p2input::bevy_map::char_from_keycode(*k, shift)).collect();
    let mut mouse_pos = win.cursor_position().map(|p| (p.x, p.y));
    // Scripted test runs (P2GAME_EXEC/HOLD) ignore the OS keyboard and mouse: whatever window
    // has focus on the desktop would otherwise move, fire or even suicide the player. (P2GAME_REAL
    // and P2GAME_PILOT inject their input as OS input and drop the real OS input themselves.)
    let synthetic = std::env::var_os("P2GAME_REAL").is_some() || std::env::var_os("P2GAME_PILOT").is_some();
    if !synthetic && (std::env::var_os("P2GAME_EXEC").is_some() || std::env::var_os("P2GAME_HOLD").is_some()) {
        events.clear();
        typed.clear();
        mouse_pos = None;
    }
    let ui = &mut *ui;
    if let Some(smoke) = ui.smoke.as_mut() {
        let (ev, m) = smoke.input(&mut sim.game, &ui.front, dt);
        events = ev;
        mouse_pos = Some(m);
    }
    let out = ui.front.frame(&mut sim.game, FrameInput { events: &events, typed: &typed, mouse: mouse_pos, width: w, height: h, dt });
    capture.captured = out.captured;
    capture.game_look = out.game_look;
    capture.player_view = out.player_view;
    if let Some(p) = out.mouse_warp {
        win.set_cursor_position(Some(Vec2::new(p.0, p.1)));
    }
    // Matinee `SubActionTitle` overlays (the intro's credit titles): the engine draws camera
    // effects over the rendered frame, after the HUD.
    draw_scene_titles(w, h);
    hud.0.items = natives::with_context(|ctx| std::mem::take(&mut ctx.canvas.items));
    // `P2GAME_ITEMS=frame`: lists the canvas items drawn on that frame.
    if std::env::var("P2GAME_ITEMS").ok().and_then(|s| s.parse::<u32>().ok()) == Some(ui.front.frames) {
        for (i, it) in hud.0.items.iter().enumerate() {
            println!("ITEM {i} {}.{} xywh {:.0},{:.0},{:.0},{:.0} uv {:.2},{:.2}-{:.2},{:.2} color {:?} style {}", it.material.pkg.name, it.material.pkg.name(it.material.pkg.exports[it.material.export].name), it.x, it.y, it.w, it.h, it.u0, it.v0, it.u1, it.v1, it.color.0, it.style);
        }
    }
    if std::env::var_os("P2GAME_UI_TRACE").is_some() && (ui.front.frames < 6 || ui.front.frames % 30 == 0) {
        let vm = &sim.game.world.vm;
        let root = ui.front.root();
        let rs = root.map(|r| {
            let names = ["bWindowVisible", "WinWidth", "WinHeight", "GUIScale", "ActiveWindow", "FirstChildWindow", "LastChildWindow"];
            names.iter().map(|n| format!("{n}={:?}", vm.get_prop(r, n))).collect::<Vec<_>>().join(" ")
        });
        println!("UI frame {} size {w}x{h} items {} menu_up {} root {} {:?}", ui.front.frames, hud.0.items.len(), out.menu_up, root.map(|r| vm.state_name(r)).unwrap_or_default(), rs);
        if let Some(r) = root {
            let mut c = vm.get_prop(r, "FirstChildWindow").and_then(|v| v.as_obj());
            while let Some(o) = c {
                println!("   child {} visible {:?}", vm.object_name(o), vm.get_prop(o, "bWindowVisible"));
                c = vm.get_prop(o, "NextSiblingWindow").and_then(|v| v.as_obj());
            }
            thread_local!(static SEEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
            let from = SEEN.with(|s| s.replace(vm.log.len())).min(vm.log.len());
            for l in vm.log.iter().skip(from).filter(|l| !l.contains("Accessed None")) {
                println!("   log {l}");
            }
        }
    }
    if let Some(smoke) = ui.smoke.as_mut() {
        let wanted = smoke.after(&mut sim.game, &ui.front, out.menu_up);
        for path in wanted.shots {
            commands.spawn(bevy::render::view::screenshot::Screenshot::primary_window()).observe(bevy::render::view::screenshot::save_to_disk(path));
        }
        if let Some(passed) = wanted.passed {
            exit.write(if passed { AppExit::Success } else { AppExit::from_code(1) });
        }
    }
    if ui.front.frames == 2 && std::env::var_os("P2GAME_UI_TRACE").is_some() {
        println!("ui: {} canvas items, menu {}, pc {:?}", hud.0.items.len(), out.menu_up, sim.game.player_controller.map(|p| sim.game.world.vm.object_name(p)));
    }
}

/// In game, the 3D camera views from the player ([`player_camera`]), so script-driven movement and
/// look are what the player sees.
pub(crate) fn follow_player(mut sim: NonSendMut<Sim>, ui: Res<UiInput>, mut cams: Query<&mut Transform, With<crate::window::FlyCam>>) {
    let Some(pc) = sim.game.player_controller else { return };
    let Some((eye, rot)) = player_camera(&mut sim.game.world.vm, pc, ui.game_look, ui.player_view) else { return };
    let Ok(mut tf) = cams.single_mut() else { return };
    tf.translation = p2view::scene::to_bevy(eye);
    tf.look_to(Vec3::from(p2game::frontend::view_forward(rot)), Vec3::Y);
}

/// Hides the player's own body ([`OwnBody`]) while the camera looks through the pawn's eyes.
pub(crate) fn hide_own_body(sim: NonSend<Sim>, ui: Res<UiInput>, rigs: Query<&crate::rigs::VmRig>, mut vis: Query<&mut Visibility, Without<crate::rigs::VmRig>>) {
    let vm = &sim.game.world.vm;
    let Some(own) = OwnBody::hidden(vm, sim.game.player_controller, ui.player_view) else { return };
    for r in rigs.iter().filter(|r| own.contains(vm, r.actor)) {
        for &s in &r.sections {
            if let Ok(mut v) = vis.get_mut(s) {
                *v = Visibility::Hidden;
            }
        }
    }
}

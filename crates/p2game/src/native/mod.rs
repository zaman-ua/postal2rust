//! The game window (feature `window`): winit on X11 or SDL2 on a bare KMS display, p2gles for drawing, the engine-free game
//! session and front end. It replaced the Bevy frontend.
//!
//! Here: the baked world, the sky, movers and decorations, characters and props, particles and
//! decals, the first-person view, the HUD and menus from script, keyboard and mouse, the player and
//! cutscene cameras, zone fog, saves and travel, the video settings, the pilot and the windowed
//! smoke test. Gone with Bevy: the developer overlay and menu, `--tour`, `P2GAME_REAL` and the
//! free camera (`--fly` only leaves the camera alone).

mod app;
mod characters;
mod display;
mod fx;
mod input;
mod props;
mod scenery;
mod sdl_shell;
mod store;
mod winit_shell;
mod world;

use crate::Args;
use p2game::config::BootConfig;

pub fn run(cfg: BootConfig, args: Args) {
    let started = std::time::Instant::now();
    quit_on_signals();
    let (mut game, _) = crate::session::boot(cfg, &args, Some(crate::draw::level::build_scene_ahead), move || started.elapsed().as_secs_f32());
    // The window starts from the saved video settings; the options menu changes them.
    crate::draw::video::start(&mut game);
    let app = app::App::new(game, &args, started);
    let app = if sdl_shell::wanted() {
        sdl_shell::run(app).unwrap_or_else(|(_, e)| fail(&format!("no SDL window: {e}")))
    } else {
        match winit_shell::run(app) {
            Ok(app) => app,
            // No X11/Wayland after all: try SDL on the bare display.
            Err((app, e)) => {
                eprintln!("{e}; trying SDL");
                sdl_shell::run(app).unwrap_or_else(|(_, e2)| fail(&format!("{e}; no SDL window either: {e2}")))
            }
        }
    };
    // Close the audio stream while the process is still whole (see `audio::shutdown_device`).
    p2game::audio::shutdown_device();
    if app.status != 0 {
        std::process::exit(app.status);
    }
}

/// SIGTERM / SIGINT / SIGHUP (a launcher's kill, Ctrl+C, closed terminal) close the game the
/// way menu Quit does, so the window gives the display its video mode back and the audio stream
/// closes. A second signal ends the process at once (a game stuck in loading).
fn quit_on_signals() {
    extern "C" fn on_signal(_: i32) {
        use std::sync::atomic::Ordering;
        if p2game::host::QUIT_REQUESTED.swap(true, Ordering::SeqCst) {
            unsafe { _exit(130) };
        }
    }
    unsafe extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
        fn _exit(status: i32) -> !;
    }
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    for sig in [SIGHUP, SIGINT, SIGTERM] {
        unsafe { signal(sig, on_signal) };
    }
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

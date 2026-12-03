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
    crate::sampler::register_current("main");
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
    crate::sampler::finish();
    // Close the audio stream while the process is still whole (see `audio::shutdown_device`).
    p2game::audio::shutdown_device();
    if app.status != 0 {
        std::process::exit(app.status);
    }
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1)
}

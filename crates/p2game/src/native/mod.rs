//! The game window (feature `window`): a winit window, p2gles for drawing, the engine-free game
//! session and front end. It replaced the Bevy frontend (docs/BEVY_REMOVAL_PLAN.md).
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
mod store;
mod world;

use crate::Args;
use p2game::config::BootConfig;
use winit::event_loop::{ControlFlow, EventLoop};

pub fn run(cfg: BootConfig, args: Args) {
    let started = std::time::Instant::now();
    crate::sampler::register_current("main");
    let (mut game, _) = crate::session::boot(cfg, &args, Some(crate::draw::level::build_scene_ahead), move || started.elapsed().as_secs_f32());
    // The window starts from the saved video settings; the options menu changes them.
    crate::draw::video::start(&mut game);
    let events = EventLoop::new().unwrap_or_else(|e| fail(&format!("no window system: {e}")));
    events.set_control_flow(ControlFlow::Poll);
    let mut app = app::App::new(game, &args, started);
    if let Err(e) = events.run_app(&mut app) {
        eprintln!("window loop: {e}");
    }
    app.close();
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

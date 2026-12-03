//! Running a game under a window, whichever frontend owns it: booting from the command line, one
//! frame of the world with its save requests, and level changes asked for by script.

use crate::{open_map, Args};
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::level::World;
use std::time::Instant;

/// Whether the command line or environment asks for a scripted run (tests, screenshots, captures).
fn scripted(argv: &[String]) -> bool {
    ["P2GAME_MUTE", "P2GAME_SHOTS", "P2GAME_EXIT", "P2GAME_EXIT_SECS", "P2GAME_EXEC", "P2GAME_REAL", "P2GAME_PILOT", "P2GAME_DEMO_GOTO"].iter().any(|v| std::env::var_os(v).is_some())
        || argv.iter().any(|x| x == "--profile-secs" || x == "--screenshot")
}

/// Boots the script world on the requested map (the startup map without `--map`) and begins play.
/// `on_map` sees the map before its level is instantiated (work that depends on the map alone can
/// start on another thread). `since` is the process start, for the load report.
pub(crate) fn boot(cfg: BootConfig, args: &Args, on_map: Option<p2game::physics::MapHook>, since: impl Fn() -> f32) -> (Game, String) {
    let argv: Vec<String> = std::env::args().collect();
    let url = args.map.clone().unwrap_or_else(|| cfg.startup_map.clone());
    let (map, url_opts) = p2game::boot::split_url(&url);
    let mut options = format!("{url_opts}{}", args.options);
    // Scripted runs start on Monday (`SetDay=1`, P2GameInfoSingle's 1-based ForceDayOnStartup)
    // unless a day was given, so benchmarks and screenshots see the same day every time.
    // `P2GAME_TEST_DAY=N` picks another.
    let scripted = scripted(&argv);
    if scripted && args.map.is_some() && args.game_class.is_none() && p2game::boot::url_option(&options, "Game").is_none() {
        // A bare `--map` picks the map's default game (AWPGameInfo on suburbs-3: the weekend,
        // which has no Monday). Tests play the classic week.
        options.push_str("?Game=GameTypes.GameSinglePlayer");
    }
    if scripted && p2game::boot::url_option(&options, "SetDay").is_none() {
        let day = std::env::var("P2GAME_TEST_DAY").ok().and_then(|s| s.parse::<i32>().ok()).unwrap_or(1);
        options.push_str(&format!("?SetDay={day}"));
    }
    let game_class = args.game_class.clone().or_else(|| p2game::boot::url_option(&options, "Game"));

    // Script world first: if the map cannot boot there is nothing to show.
    let mut world = World::new(cfg).unwrap_or_else(|e| panic!("VM init failed: {e}"));
    let pkg = open_map(&world, &map).unwrap_or_else(|| panic!("map {map} not found"));
    if let Some(hook) = on_map {
        p2game::physics::on_prefetch(hook);
    }
    p2game::physics::prefetch(world.library(), pkg.clone());
    let level = world.load_level(pkg);
    println!("{map}: {} actors instantiated ({:.2} s since boot)", level.stats.actors, since());
    let mut game = Game::new(world, level, game_class.as_deref());
    println!("load: game set up ({:.2} s since boot)", since());
    game.begin_play(&options);
    game.drain_log(false);
    println!("begin play done: {} live actors, GameInfo {} ({:.2} s since boot)", game.live_actors(), game.game_class, since());
    // `P2GAME_SCRIPT_PROFILE=1`: time every script function, native and event; the frame report
    // prints the most expensive per frame.
    if std::env::var_os("P2GAME_SCRIPT_PROFILE").is_some() {
        game.world.vm.profile = true;
        game.world.vm.profile_script = true;
    }
    (game, map)
}

/// Seconds to advance the world by for a frame that took `delta`: long frames (asset upload stalls)
/// are clamped the way the engine caps its tick delta.
pub(crate) fn clamp_dt(delta: f32) -> f32 {
    delta.clamp(0.0, 0.2)
}

/// What a frame of the world did.
pub(crate) enum Step {
    /// The engine sends TravelPostAccept at login, before the level's first tick; our front end
    /// sends it from its first frame. The world is held until then, so level-start script (AW intro
    /// cinematics unpossessing the player) runs after the day-start setup (#54).
    Held,
    Ticked {
        /// A save load replaced the level: everything built for the old one is stale.
        loaded_save: bool,
    },
}

/// One frame of the world: the script tick, then SaveGame / LoadGame console commands. `frame`
/// counts ticked frames across levels.
pub(crate) fn step(game: &mut Game, dt: f32, frame: u64) -> Step {
    if !p2game::frontend::travel_accepted(game.level_serial, game.player_controller) {
        return Step::Held;
    }
    let t_tick = Instant::now();
    game.tick(dt);
    if let Some(lim) = std::env::var("P2GAME_SPIKES").ok().and_then(|s| s.parse::<f64>().ok()) {
        let ms = t_tick.elapsed().as_secs_f64() * 1000.0;
        if ms > lim {
            println!("SPIKE world tick {ms:.1} ms");
        }
    }
    game.drain_log(false);
    // `P2GAME_AUTOLOAD=N`: loads save slot N at script frame 40 (measure the view of a player's
    // save on the board without the menu).
    if frame == 40 {
        if let Some(n) = std::env::var("P2GAME_AUTOLOAD").ok().and_then(|s| s.trim().parse::<i32>().ok()) {
            p2game::save::request_load(n);
        }
    }
    let t_save = Instant::now();
    let mut loaded_save = false;
    for l in p2game::save::process_requests(game) {
        println!("{l} ({:.0} ms)", t_save.elapsed().as_secs_f64() * 1000.0);
        loaded_save |= l.starts_with("LoadGame") && !l.contains("failed");
    }
    Step::Ticked { loaded_save }
}

/// Whether a travel URL names a level (`?load=N` alone asks for a save slot instead).
pub(crate) fn names_level(map: &str) -> bool {
    !map.split('#').next().unwrap_or("").is_empty()
}

/// Carries out a travel request: loads the level, or asks for the save slot. True when the level was
/// replaced (everything built for the old one is stale).
pub(crate) fn travel(game: &mut Game, map: &str, opts: &str) -> bool {
    println!("travel: {map}{opts}");
    if !names_level(map) {
        match p2game::boot::url_option(opts, "load").and_then(|s| s.trim_end_matches('#').parse::<i32>().ok()) {
            Some(n) => p2game::save::request_load(n),
            None => eprintln!("travel with no map and no ?load: ignored ({opts})"),
        }
        return false;
    }
    let started = Instant::now();
    if !game.travel(map, opts) {
        eprintln!("travel to {map} failed: map not found");
        return false;
    }
    println!("load: travel boot {:.2} s", started.elapsed().as_secs_f32());
    game.drain_log(false);
    true
}

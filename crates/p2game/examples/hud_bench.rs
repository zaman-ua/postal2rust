//! Benchmark: the script UI frame (`Frontend::frame`: HUD `PostRender`, interactions, input) on top of
//! the world tick, as the windowed game runs it every frame (the `ui_frame` bucket of the frame log).
//!
//! `cargo run --release -p p2game --no-default-features --example hud_bench -- [map] [frames]`
//! Env: `POSTAL2_DIR` (game root), `P2_BENCH_WARMUP` (untimed frames, default 300), `P2_BENCH_URL`.
//! Only the UI frame is timed (wall clock, ms); the world tick runs untimed in between. For a
//! deterministic comparison run it under callgrind with `--toggle-collect=hud_bench::bench_ui`.

use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::frontend::{FrameInput, Frontend};
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn ui(front: &mut Frontend, game: &mut Game) -> usize {
    let out = front.frame(game, FrameInput { events: &[], typed: &[], mouse: None, width: 800, height: 480, dt: 1.0 / 30.0 });
    let _ = out;
    p2canvas::natives::with_context(|ctx| std::mem::take(&mut ctx.canvas.items).len())
}

/// The timed call (callgrind's `--toggle-collect` target); warm-up frames use [`ui`] directly.
#[inline(never)]
fn bench_ui(front: &mut Frontend, game: &mut Game) -> usize {
    ui(front, game)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).filter(|x| !x.starts_with("--")).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let frames: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);
    let root = game_root(None);
    let cfg = BootConfig::load(&root.join("System")).expect("ini");
    p2game::host::register_level_hook(p2game::physics::level_hook);
    let mut world = World::new(cfg).expect("vm");
    let path = world.files.path(&map).cloned().expect("map not found");
    let pkg = Arc::new(upkg::Package::open(&path).expect("open map"));
    let level = world.load_level(pkg);
    let url = std::env::var("P2_BENCH_URL").unwrap_or_else(|_| "?Game=GameTypes.GameSinglePlayer?SetDay=1".into());
    let game_class = p2game::boot::url_option(&url, "Game");
    let mut game = Game::new(world, level, game_class.as_deref());
    game.begin_play(&url);
    game.drain_log(false);
    // `P2_BENCH_LOAD=N` (with `P2_USER_DIR`): the HUD of a player who has weapons and a fight behind him.
    if let Some(n) = std::env::var("P2_BENCH_LOAD").ok().and_then(|s| s.parse::<i32>().ok()) {
        p2game::save::request_load(n);
        let _ = p2game::save::process_requests(&mut game);
        game.drain_log(false);
    }
    let mut front = Frontend::install(&mut game, &root, 800, 480, true);
    let warmup: usize = std::env::var("P2_BENCH_WARMUP").ok().and_then(|s| s.parse().ok()).unwrap_or(300);
    for _ in 0..warmup {
        game.tick(1.0 / 30.0);
        ui(&mut front, &mut game);
        game.world.vm.log.clear();
    }
    game.world.vm.profile = std::env::args().any(|a| a == "--profile");
    // `--script-profile`: time every script function (own and inclusive, ms per frame).
    game.world.vm.profile_script = std::env::args().any(|a| a == "--script-profile");
    let (s0, k0) = (game.world.vm.steps_total, game.world.vm.calls_total);
    let mut ms = Vec::with_capacity(frames);
    let mut items = 0usize;
    let mut ui_steps = 0u64;
    for _ in 0..frames {
        game.tick(1.0 / 30.0);
        let s = game.world.vm.steps_total;
        let t = Instant::now();
        items += bench_ui(&mut front, &mut game);
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
        ui_steps += game.world.vm.steps_total - s;
        game.world.vm.log.clear();
    }
    let _ = (s0, k0);
    ms.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let mean = ms.iter().sum::<f64>() / ms.len() as f64;
    println!(
        "{map}: ui frame {frames} frames: mean {mean:.3} ms  p50 {:.3}  p95 {:.3}  max {:.3}; {:.0} script statements and {:.1} canvas items per frame",
        ms[ms.len() / 2],
        ms[(ms.len() as f64 * 0.95) as usize],
        ms[ms.len() - 1],
        ui_steps as f64 / frames as f64,
        items as f64 / frames as f64
    );
    let vm = &game.world.vm;
    if vm.profile {
        for (title, m) in [("events", &vm.profile_events), ("natives", &vm.profile_natives)] {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.1.partial_cmp(&a.1.1).unwrap());
            println!("top {title} by inclusive wall time (ms per frame):");
            for (k, (n, secs)) in v.iter().take(14) {
                println!("  {:>8.3} ms {:>7.1} calls  {k}", secs * 1000.0 / frames as f64, *n as f64 / frames as f64);
            }
        }
    }
    if vm.profile_script {
        let mut funcs: Vec<_> = vm.profile_funcs.values().map(|(fi, n, total, own)| (format!("{}.{}", fi.owner, fi.name), *n, *total, *own)).collect();
        funcs.sort_by(|a, b| b.3.total_cmp(&a.3));
        println!("script functions by own time (ms per frame: own / inclusive, calls per frame):");
        for (name, n, total, own) in funcs.iter().take(25) {
            println!("  {:7.3} {:7.3} {:8.1}  {name}", own * 1000.0 / frames as f64, total * 1000.0 / frames as f64, *n as f64 / frames as f64);
        }
        funcs.sort_by(|a, b| b.2.total_cmp(&a.2));
        println!("by inclusive time:");
        for (name, n, total, own) in funcs.iter().take(20) {
            println!("  {:7.3} {:7.3} {:8.1}  {name}", own * 1000.0 / frames as f64, total * 1000.0 / frames as f64, *n as f64 / frames as f64);
        }
    }
    let mut errs: Vec<_> = game.world.vm.script_errors.iter().collect();
    errs.sort_by(|a, b| b.1.cmp(a.1));
    println!("script errors: {} distinct", errs.len());
}

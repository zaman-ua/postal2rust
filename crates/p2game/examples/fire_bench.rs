//! What a player shot costs in script: loads a save (`P2_USER_DIR`, `P2_BENCH_LOAD=N`), then fires every few frames and
//! prints the frame cost with and without a shot plus the most expensive script functions and natives of the shot frames.
//!
//! `P2_USER_DIR=.. P2_BENCH_LOAD=21 cargo run --release -p p2game --no-default-features --example fire_bench -- [map] [shots]`
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;
use uscript::vm::Value;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let shots: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(20);
    let root = game_root(None);
    let cfg = BootConfig::load(&root.join("System")).expect("ini");
    p2game::host::register_level_hook(p2game::physics::level_hook);
    let mut world = World::new(cfg).expect("vm");
    let path = world.files.path(&map).cloned().expect("map");
    let pkg = Arc::new(upkg::Package::open(&path).expect("open"));
    let level = world.load_level(pkg);
    let url = "?Game=GameTypes.GameSinglePlayer?SetDay=1";
    let mut game = Game::new(world, level, Some("GameTypes.GameSinglePlayer"));
    game.begin_play(url);
    game.drain_log(false);
    if let Some(n) = std::env::var("P2_BENCH_LOAD").ok().and_then(|s| s.parse::<i32>().ok()) {
        p2game::save::request_load(n);
        for l in p2game::save::process_requests(&mut game) {
            println!("load: {l}");
        }
        game.drain_log(false);
    }
    for _ in 0..150 {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    let pc = p2game::ai::local_player_controller(&game.world.vm).expect("player controller");
    let cls = game.world.vm.objects[pc].class;
    game.world.vm.profile = true;
    game.world.vm.profile_script = true;
    let (mut quiet, mut shot) = (Vec::new(), Vec::new());
    for f in 0..shots * 12 {
        let fire = f % 12 == 6;
        let t = Instant::now();
        if fire {
            if let Err(e) = game.world.vm.call(cls, Some(pc), "Fire", vec![Value::Float(0.0)]) {
                eprintln!("Fire failed: {e:?}");
            }
        }
        game.tick(1.0 / 30.0);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        if fire { shot.push(ms) } else { quiet.push(ms) }
        game.world.vm.log.clear();
        if f % 12 == 11 && f / 12 == 2 {
            // Drop the warm-up shots from the profile.
            game.world.vm.profile_funcs.clear();
            game.world.vm.profile_natives.clear();
        }
    }
    let p = |v: &mut Vec<f64>, q: f64| {
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * q) as usize]
    };
    println!("quiet frames: p50 {:.2} ms; shot frames: p50 {:.2} max {:.2} ms ({} shots)", p(&mut quiet, 0.5), p(&mut shot, 0.5), p(&mut shot, 1.0), shots);
    let n = (shots - 2) as f64;
    let mut funcs: Vec<_> = game.world.vm.profile_funcs.values().map(|(fi, c, tot, own)| (format!("{}.{}", fi.owner, fi.name), *c, *tot, *own)).collect();
    funcs.sort_by(|x, y| y.3.total_cmp(&x.3));
    println!("by own time (ms per shot, total ms per shot, calls per shot):");
    for (name, c, tot, own) in funcs.iter().take(14) {
        println!("  {:7.3} {:7.3} {:7.1}  {name}", own * 1000.0 / n, tot * 1000.0 / n, *c as f64 / n);
    }
    let mut nat: Vec<_> = game.world.vm.profile_natives.iter().collect();
    nat.sort_by(|x, y| y.1 .1.total_cmp(&x.1 .1));
    println!("natives:");
    for (k, (c, t)) in nat.iter().take(10) {
        println!("  {:7.3} {:7.1}  {k}", t * 1000.0 / n, *c as f64 / n);
    }
}

//! What `Spawn` costs for the actors a fight makes (bullet-hit packs and their smoke, sparks, splats; blood; shells): spawns each
//! class many times in a loaded level, destroys them again, and prints the time per spawn (nested spawns included) and per actor made.
//!
//! `[P2_USER_DIR=.. P2_BENCH_LOAD=21] cargo run --release -p p2game --no-default-features --example spawn_bench -- [map] [count] [Class ...]`
//! Under callgrind use `--toggle-collect=spawn_bench::bench_spawn`.
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;
use uscript::host::SpawnParams;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The timed call (callgrind's `--toggle-collect` target).
#[inline(never)]
fn bench_spawn(game: &mut Game, class: usize, at: [f32; 3], n: usize) -> usize {
    let vm = &mut game.world.vm;
    let before = vm.actors.len();
    let mut made = Vec::with_capacity(n);
    for i in 0..n {
        let p = SpawnParams { owner: None, instigator: None, tag: None, location: [at[0] + (i % 7) as f32 * 3.0, at[1] + (i % 5) as f32 * 3.0, at[2]], rotation: [0, (i as i32 * 977) & 0xffff, 0], skin: None, props: Vec::new() };
        if let Some(a) = vm.spawn_actor(class, p, true) {
            made.push(a);
        }
    }
    let after = vm.actors.len();
    for a in made {
        vm.destroy_actor(a);
    }
    after - before
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let count: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
    let classes: Vec<String> = if a.len() > 2 { a[2..].to_vec() } else { ["BulletHitPack", "SmokeHitPuff", "SmokeHitPuffGeneric", "BulletSplat", "BloodSplat"].iter().map(|s| s.to_string()).collect() };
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
        let _ = p2game::save::process_requests(&mut game);
        game.drain_log(false);
    }
    for _ in 0..120 {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    let vm = &mut game.world.vm;
    let at = p2game::ai::local_player_controller(vm).and_then(|c| vm.get_prop(c, "Pawn")).and_then(|v| v.as_obj()).map(|p| vm.actor_loc(p)).unwrap_or([0.0; 3]);
    let profile = std::env::var_os("P2_SPAWN_PROFILE").is_some();
    for name in &classes {
        let Ok(class) = game.world.vm.find_class_by_name(name) else {
            println!("{name}: no such class");
            continue;
        };
        // One untimed round: first use of a class loads it.
        bench_spawn(&mut game, class, at, 3);
        game.world.vm.profile = profile;
        let t = Instant::now();
        let made = bench_spawn(&mut game, class, at, count);
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        game.world.vm.profile = false;
        println!("{name}: {count} spawns, {made} actors made in all: {:.3} ms per spawn, {:.3} ms per actor (spawn + destroy)", ms / count as f64, ms / made.max(1) as f64);
        if profile {
            let mut v: Vec<_> = game.world.vm.profile_natives.iter().collect();
            v.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
            for (k, (n, secs)) in v.iter().take(6) {
                println!("    {:>8.3} ms/spawn {:>6.1} calls/spawn  {k}", secs * 1000.0 / count as f64, *n as f64 / count as f64);
            }
            game.world.vm.profile_natives.clear();
        }
        game.world.vm.log.clear();
    }
}

//! What killing an NPC costs in script (`P2Pawn.TakeDamage` -> `Dying.BeginState`: gibs, blood, ragdoll, dropped weapons; 60-100 ms of the
//! main thread on the board): loads a save (`P2_USER_DIR`, `P2_BENCH_LOAD=N`), then kills nearby bystanders one by one with a shotgun blast
//! and prints the cost of each kill frame plus the most expensive script functions and natives.
//!
//! `P2_USER_DIR=.. P2_BENCH_LOAD=21 cargo run --release -p p2game --no-default-features --example kill_bench -- [map] [kills]`
//! Under callgrind use `--toggle-collect=kill_bench::bench_kill`.
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;
use uscript::vm::Value;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[inline(never)]
fn bench_kill(game: &mut Game, pawn: usize, from: usize, dmg: usize) {
    let vm = &mut game.world.vm;
    let cls = vm.objects[pawn].class;
    let loc = vm.actor_loc(pawn);
    let dc = dmg_class(vm);
    let _ = vm.call(cls, Some(pawn), "TakeDamage", vec![Value::Int(dmg as i32), Value::Object(Some(from)), Value::Vector([loc[0], loc[1], loc[2] + 40.0]), Value::Vector([0.0, 0.0, 0.0]), Value::Class(Some(dc))]);
}

/// `P2_KILL_DMG=BatonDamage` (default `ShotGunDamage`): the damage class that kills.
fn dmg_class(vm: &mut uscript::vm::Vm) -> usize {
    let name = std::env::var("P2_KILL_DMG").unwrap_or_else(|_| "ShotGunDamage".into());
    vm.find_class_by_name(&name).expect("damage class")
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let kills: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(8);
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
    let player = p2game::ai::local_player_controller(vm).and_then(|c| vm.get_prop(c, "Pawn")).and_then(|v| v.as_obj()).expect("player pawn");
    // Bystander pawns (not the player), nearest first.
    let at = vm.actor_loc(player);
    let mut pawns: Vec<(f32, usize)> = vm
        .actors
        .iter()
        .copied()
        .filter(|&p| p != player && !vm.objects[p].deleted && vm.class_is_a(vm.objects[p].class, "P2Pawn") && vm.get_prop(p, "Health").is_some_and(|h| h.as_int() > 0))
        .map(|p| {
            let l = vm.actor_loc(p);
            (((l[0] - at[0]).powi(2) + (l[1] - at[1]).powi(2)).sqrt(), p)
        })
        .collect();
    pawns.sort_by(|a, b| a.0.total_cmp(&b.0));
    println!("{} living pawns, killing the {} nearest", pawns.len(), kills);
    let profile = std::env::var_os("P2_KILL_PROFILE").is_some();
    let mut ms = Vec::new();
    for &(d, p) in pawns.iter().take(kills) {
        game.world.vm.profile_script = profile;
        game.world.vm.profile = profile;
        let n0 = game.world.vm.actors.len();
        let t = Instant::now();
        bench_kill(&mut game, p, player, 400);
        game.tick(1.0 / 30.0);
        let e = t.elapsed().as_secs_f64() * 1000.0;
        ms.push(e);
        println!("kill at {:.0} uu: {e:.2} ms (kill + one tick), {} new actors", d, game.world.vm.actors.len() as i64 - n0 as i64);
        if profile {
            let vm = &game.world.vm;
            let mut f: Vec<_> = vm.profile_funcs.values().map(|(fi, n, total, own)| (format!("{}.{}", fi.owner, fi.name), *n, *total, *own)).collect();
            f.sort_by(|a, b| b.2.total_cmp(&a.2));
            for (name, n, total, own) in f.iter().take(7) {
                println!("      {:7.3} total {:7.3} own  x{n:<4} {name}", total * 1000.0, own * 1000.0);
            }
            let mut v: Vec<_> = vm.profile_natives.iter().collect();
            v.sort_by(|a, b| b.1.1.total_cmp(&a.1.1));
            for (k, (n, secs)) in v.iter().take(5) {
                println!("      native {:7.3} ms x{n:<4} {k}", secs * 1000.0);
            }
            game.world.vm.profile_funcs.clear();
            game.world.vm.profile_natives.clear();
        }
        // The heaviest phase of the ticks that follow (death animation, notifies, ragdoll start).
        let mut lap = Vec::new();
        game.lap(&mut lap);
        let mut worst: Vec<(f64, usize, String)> = Vec::new();
        for k in 0..20 {
            let t = Instant::now();
            game.tick(1.0 / 30.0);
            let total = t.elapsed().as_secs_f64() * 1000.0;
            let phases = game.lap(&mut lap).into_iter().filter(|p| p.1 > 0.3).map(|p| format!("{} {:.1}", p.0, p.1)).collect::<Vec<_>>().join(", ");
            worst.push((total, k + 1, phases));
        }
        worst.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (total, k, phases) in worst.iter().take(2) {
            println!("      tick +{k}: {total:.2} ms [{phases}]");
        }
        game.world.vm.log.clear();
    }
    ms.sort_by(f64::total_cmp);
    println!("kill frames: p50 {:.2} max {:.2} ms", ms[ms.len() / 2], ms[ms.len() - 1]);
}

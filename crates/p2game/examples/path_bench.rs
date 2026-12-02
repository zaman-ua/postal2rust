//! Cost of `Controller.FindPathToward` / `FindRandomDest` / `FindPathTo(point)` (the board's 10-80 ms script spikes in play are these).
//! `P2_USER_DIR=.. P2_BENCH_LOAD=21 [P2_PATH_POINTS=400] cargo run --release -p p2game --no-default-features --example path_bench -- [map] [calls]`
//! The checksum of the point searches (found nodes and routes) must not change between builds.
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
    let calls: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);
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
    // Every AI controller with a pawn.
    let ctrls: Vec<usize> = vm
        .actors
        .iter()
        .copied()
        .filter(|&c| !vm.objects[c].deleted && vm.class_is_a(vm.objects[c].class, "AIController") && vm.get_prop(c, "Pawn").and_then(|v| v.as_obj()).is_some())
        .collect();
    println!("{} AI controllers", ctrls.len());
    let (mut tp, mut tr) = (Vec::new(), Vec::new());
    for i in 0..calls {
        let c = ctrls[i % ctrls.len()];
        let cls = vm.objects[c].class;
        let t = Instant::now();
        let _ = vm.call(cls, Some(c), "FindPathToward", vec![Value::Object(Some(player)), Value::Bool(true)]);
        tp.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        let _ = vm.call(cls, Some(c), "FindRandomDest", vec![Value::Bool(true)]);
        tr.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    // Point goals off the network (what `LambController.SetActorTargetPoint` -> `FindPathTo` asks): random points 600-2200 uu from the pawn.
    let mut rng = 0x9e3779b97f4a7c15u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 11) as f32 / (1u64 << 53) as f32
    };
    let point_calls: usize = std::env::var("P2_PATH_POINTS").ok().and_then(|s| s.parse().ok()).unwrap_or(calls);
    let (mut tq, mut nodes, mut tests, mut hits0, mut found) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0usize);
    let mut sum = 0u64;
    for i in 0..point_calls {
        let c = ctrls[i % ctrls.len()];
        let Some(pawn) = vm.get_prop(c, "Pawn").and_then(|v| v.as_obj()) else { continue };
        let l = vm.actor_loc(pawn);
        let (a, d) = (next() * std::f32::consts::TAU, 600.0 + next() * 1600.0);
        let goal = [l[0] + a.cos() * d, l[1] + a.sin() * d, l[2]];
        let (n0, r0, h0) = (vm.nav.stats.nodes_expanded, p2game::navfix::REACH_TESTS.with(|c| c.get()), p2game::navfix::reach_hits());
        let t = Instant::now();
        let r = vm.find_route(c, uscript::nav::Goal::Point(goal), true).ok().flatten();
        tq.push(t.elapsed().as_secs_f64() * 1000.0);
        nodes.push((vm.nav.stats.nodes_expanded - n0) as f64);
        tests.push((p2game::navfix::REACH_TESTS.with(|c| c.get()) - r0) as f64);
        hits0.push((p2game::navfix::reach_hits() - h0) as f64);
        found += r.is_some() as usize;
        sum = sum.wrapping_mul(31).wrapping_add(r.map_or(7, |o| o as u64));
        if let Some(uscript::vm::Value::Array(rc)) = vm.get_prop(c, "RouteCache") {
            for v in rc {
                sum = sum.wrapping_mul(31).wrapping_add(v.as_obj().map_or(7, |o| o as u64));
            }
        }
    }
    // `BystanderController.ZombiePerimeterCheck(BlipLoc)`: the reaction of every bystander to a shot (10-25 ms spikes on the board with a crowd).
    let by: Vec<usize> = ctrls.iter().copied().filter(|&c| vm.class_is_a(vm.objects[c].class, "BystanderController")).collect();
    let blip = vm.actor_loc(player);
    let mut tz = Vec::new();
    let t_all = Instant::now();
    let tr0 = p2game::navfix::REACH_TESTS.with(|c| c.get());
    for &c in &by {
        let cls = vm.objects[c].class;
        let t = Instant::now();
        let r = vm.call(cls, Some(c), "ZombiePerimeterCheck", vec![Value::Vector(blip)]);
        tz.push(t.elapsed().as_secs_f64() * 1000.0);
        sum = sum.wrapping_mul(31).wrapping_add(r.ok().map_or(9, |v| v.as_bool() as u64));
    }
    let _ = tr0;
    let st = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        format!("p50 {:.3} p95 {:.3} max {:.3} ms (n {})", v[v.len() / 2], v[(v.len() as f64 * 0.95) as usize], v[v.len() - 1], v.len())
    };
    println!("FindPathToward(player): {}", st(&mut tp));
    println!("FindRandomDest:         {}", st(&mut tr));
    println!("FindPathTo(point):      {}", st(&mut tq));
    if !tz.is_empty() {
        println!("ZombiePerimeterCheck ({} bystanders, one shot): {}; whole burst {:.2} ms", by.len(), st(&mut tz.clone()), t_all.elapsed().as_secs_f64() * 1000.0);
    }
    println!("  found {found}/{} checksum {sum}; nodes expanded {}; walk tests {}; memo hits {}", tq.len(), st(&mut nodes), st(&mut tests), st(&mut hits0));
}

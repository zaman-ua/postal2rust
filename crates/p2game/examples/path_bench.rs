//! Cost of `Controller.FindPathToward` / `FindRandomDest` (the board's 10-50 ms script spikes in play are these).
//! `P2_USER_DIR=.. P2_BENCH_LOAD=21 cargo run --release -p p2game --no-default-features --example path_bench -- [map] [calls]`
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
    let st = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        format!("p50 {:.3} p95 {:.3} max {:.3} ms (n {})", v[v.len() / 2], v[(v.len() as f64 * 0.95) as usize], v[v.len() - 1], v.len())
    };
    println!("FindPathToward(player): {}", st(&mut tp));
    println!("FindRandomDest:         {}", st(&mut tr));
}

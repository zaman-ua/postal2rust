//! Cost of `Vm::cleanup_destroyed` (runs after every tick in which something was destroyed, which in play is most
//! frames: it showed 3.6% of the board's main thread in a perf profile).
//! `P2_USER_DIR=.. P2_BENCH_LOAD=21 cargo run --release -p p2game --no-default-features --example cleanup_bench -- [map] [calls]`
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let calls: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);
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
    for _ in 0..100 {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    if std::env::args().any(|x| x == "--verify") {
        verify(&mut game);
        return;
    }
    let vm = &mut game.world.vm;
    println!("{} actors, {} objects", vm.actors.len(), vm.objects.len());
    let mut v = Vec::new();
    for _ in 0..calls {
        vm.force_cleanup_pending();
        let t = Instant::now();
        vm.cleanup_destroyed();
        v.push(t.elapsed().as_secs_f64() * 1e6);
    }
    v.sort_by(f64::total_cmp);
    println!("cleanup_destroyed: p50 {:.0} us  min {:.0}  max {:.0} (per call)", v[v.len() / 2], v[0], v[v.len() - 1]);
}

/// The reference semantics (the original pass): after `cleanup_destroyed`, every live actor's object slots that held a
/// destroyed object hold None and everything else is untouched. Checked over rounds of ticks and random destroys.
fn verify(game: &mut Game) {
    use uscript::vm::{Ty, Value};
    let mut rng = 0x9E3779B97F4A7C15u64;
    let mut next = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let mut cleared = 0usize;
    for round in 0..60 {
        for _ in 0..3 {
            game.tick(1.0 / 30.0);
            game.world.vm.log.clear();
        }
        let vm = &mut game.world.vm;
        let n = vm.actors.len();
        for _ in 0..(5 + round % 20) {
            let a = vm.actors[(next() % n as u64) as usize];
            vm.destroy_actor(a);
        }
        // Expected result, computed from a snapshot before the pass.
        let mut expect: Vec<(usize, usize, Value)> = Vec::new();
        let live: Vec<usize> = vm.actors.iter().copied().filter(|&a| !vm.objects[a].deleted).collect();
        for &a in &live {
            let c = vm.objects[a].class;
            for (s, slot) in vm.classes[c].slots.iter().enumerate() {
                if !matches!(slot.ty, Ty::Object) {
                    continue;
                }
                if let Value::Object(Some(o)) = vm.objects[a].slots[s] {
                    if vm.objects[o].deleted {
                        expect.push((a, s, Value::Object(None)));
                        cleared += 1;
                    }
                }
            }
        }
        let before: Vec<(usize, Vec<Value>)> = live.iter().map(|&a| (a, vm.objects[a].slots.to_vec())).collect();
        vm.cleanup_destroyed();
        for (a, mut slots) in before {
            for (ea, es, ev) in &expect {
                if *ea == a {
                    slots[*es] = ev.clone();
                }
            }
            let now = vm.objects[a].slots.to_vec();
            assert!(slots.len() == now.len() && slots.iter().zip(now.iter()).all(|(x, y)| format!("{x:?}") == format!("{y:?}")), "round {round}: actor {a} differs after cleanup");
        }
    }
    println!("verify: 60 rounds OK ({cleared} references to destroyed actors cleared)");
}

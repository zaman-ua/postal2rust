//! Cost of the level-arrival autosave (`save::write_save`, 0.7 s of the game thread on the board a moment after a level starts):
//! builds the save package of a fresh game several times and prints the time and size.
//!
//! `cargo run --release -p p2game --no-default-features --example save_bench -- [map] [rounds]`
//! Under callgrind use `--toggle-collect=save_bench::bench_save`.
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[inline(never)]
fn bench_save(game: &Game) -> (usize, u64) {
    let (bytes, side, _) = p2game::save::write_save(game, "bench");
    // FNV-1a of the package and the sidecar: the bytes must not change between builds.
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes.iter().chain(side.as_bytes()) {
        h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    (bytes.len() + side.len(), h)
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let rounds: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(5);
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
    for _ in 0..20 {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    for i in 0..rounds {
        let t = Instant::now();
        let (n, h) = bench_save(&game);
        println!("save {i}: {n} bytes, hash {h:016x} in {:.1} ms", t.elapsed().as_secs_f64() * 1e3);
    }
}

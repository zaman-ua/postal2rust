//! Lists the player's inventory after loading a save (`P2_USER_DIR=.. P2_BENCH_LOAD=N`): class, inventory group, offset, `HasAmmo()` and ammo
//! amount of every weapon, as the weapon selector's `NextWeapon` loop (`!W.HasAmmo()` skips) sees them.
//!
//! `P2_USER_DIR=../bench-saves P2_BENCH_LOAD=18 cargo run --release -p p2game --no-default-features --example inv_list -- [map]`
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use uscript::vm::Value;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let map = std::env::args().nth(1).unwrap_or_else(|| "suburbs-3".into());
    let root = game_root(None);
    let cfg = BootConfig::load(&root.join("System")).expect("ini");
    p2game::host::register_level_hook(p2game::physics::level_hook);
    let mut world = World::new(cfg).expect("vm");
    let path = world.files.path(&map).cloned().expect("map");
    let pkg = Arc::new(upkg::Package::open(&path).expect("open"));
    let level = world.load_level(pkg);
    let mut game = Game::new(world, level, Some("GameTypes.GameSinglePlayer"));
    game.begin_play("?Game=GameTypes.GameSinglePlayer?SetDay=1");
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
    let pawn = p2game::ai::local_player_controller(vm).and_then(|c| vm.get_prop(c, "Pawn")).and_then(|v| v.as_obj()).expect("player pawn");
    let mut inv = vm.get_prop(pawn, "Inventory").and_then(|v| v.as_obj());
    let cur = vm.get_prop(pawn, "Weapon").and_then(|v| v.as_obj());
    println!("current weapon: {:?}", cur.map(|w| vm.object_name(w)));
    let mut guard = 0;
    while let Some(i) = inv {
        guard += 1;
        if guard > 200 {
            break;
        }
        let cls = vm.objects[i].class;
        if vm.class_is_a(cls, "Weapon") {
            let group = vm.get_prop(i, "InventoryGroup").map(|v| v.as_int()).unwrap_or(-1);
            let off = vm.get_prop(i, "GroupOffset").map(|v| v.as_int()).unwrap_or(-1);
            let has = vm.call(cls, Some(i), "HasAmmo", vec![]).map(|v| v.as_bool()).unwrap_or(false);
            let ammo = vm.get_prop(i, "AmmoType").and_then(|v| v.as_obj()).and_then(|a| vm.get_prop(a, "AmmoAmount")).map(|v| v.as_int());
            let name = vm.classes[cls].name.clone();
            println!("{name:28} group {group} offset {off} HasAmmo {has} ammo {ammo:?}");
        }
        inv = vm.get_prop(i, "Inventory").and_then(|v| v.as_obj());
    }
    let _ = Value::Void;
}

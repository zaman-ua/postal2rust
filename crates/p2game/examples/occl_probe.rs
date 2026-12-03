//! Estimate of how much of the player's view is hidden behind level geometry: loads a save, takes
//! the player's eye, and for every drawable mesh actor inside the view cone traces lines against
//! the level collision to points around the actor. All lines blocked = counted as hidden.
//!
//! An estimate only: the collision world is not the visible geometry (invisible blockers count as
//! walls, non-colliding scenery does not), and an actor is sampled at 15 points.
//!
//! `P2_USER_DIR=.. P2_BENCH_LOAD=18 cargo run --release -p p2game --no-default-features --example occl_probe -- [map]`

use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use uscript::vm::Value;

const DT_MESH: u8 = 2;
const DT_STATIC_MESH: u8 = 8;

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
    for _ in 0..60 {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    let coll = p2game::physics::level_collision().expect("level collision");
    let vm = &game.world.vm;
    let (eye, rot) = p2game::audio::player_view(vm).expect("player view");
    const U: f32 = std::f32::consts::TAU / 65536.0;
    let (yaw, pitch) = (rot[1] as f32 * U, (rot[0] as i16) as f32 * U);
    let fwd = glam::Vec3::new(pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), pitch.sin());
    let right = glam::Vec3::new(-yaw.sin(), yaw.cos(), 0.0);
    let up = fwd.cross(right).normalize();
    let up = if up.z < 0.0 { -up } else { up };
    // The game's 85 degrees across a 4:3 screen, widened to 800x480.
    let tan_v = (85.0f32.to_radians() / 2.0).tan() * 0.75;
    let tan_h = tan_v * 800.0 / 480.0;
    let blocked = |to: glam::Vec3| {
        let flags = p2collide::TraceFlags { world: true, actors: false, terrain: true };
        coll.trace(eye, to, &p2collide::Shape::POINT, flags).is_some_and(|h| !h.start_solid && h.t < 0.98)
    };
    // (kind, distance band) -> (in view, hidden)
    let mut table: std::collections::BTreeMap<(&str, u32), (u32, u32)> = Default::default();
    let player = p2game::ai::local_player_controller(vm).and_then(|c| vm.get_prop(c, "Pawn")).and_then(|v| v.as_obj());
    for &a in &vm.actors {
        let o = &vm.objects[a];
        if o.deleted || Some(a) == player {
            continue;
        }
        let flag = |n: &str| vm.get_prop(a, n).is_some_and(|v| v.as_bool());
        let kind = match vm.get_prop(a, "DrawType") {
            Some(Value::Byte(DT_MESH)) => "skeletal",
            Some(Value::Byte(DT_STATIC_MESH)) if !flag("bStatic") => "dynamic mesh",
            _ => continue,
        };
        if flag("bHidden") || flag("bOnlyOwnerSee") {
            continue;
        }
        let f = |n: &str| vm.get_prop(a, n).map(|v| v.as_float()).unwrap_or(0.0);
        let r = f("CollisionRadius").max(30.0) * 1.2;
        let h = f("CollisionHeight").max(30.0) * 1.2;
        let c = glam::Vec3::from(vm.actor_loc(a));
        let d = c - eye;
        let (z, x, y) = (d.dot(fwd), d.dot(right), d.dot(up));
        let reach = r.max(h);
        if z < -reach || x.abs() > z * tan_h + reach * (1.0 + tan_h * tan_h).sqrt() || y.abs() > z * tan_v + reach * (1.0 + tan_v * tan_v).sqrt() {
            continue;
        }
        let side = glam::Vec3::new(-d.y, d.x, 0.0).normalize_or_zero() * r;
        let visible = [-h, 0.0, h].iter().any(|&dz| {
            [-1.0f32, -0.5, 0.0, 0.5, 1.0].iter().any(|&s| !blocked(c + side * s + glam::Vec3::new(0.0, 0.0, dz)))
        });
        let metres = d.length() / 52.5;
        let band = [25u32, 60, 150, 400].iter().copied().find(|&b| metres < b as f32).unwrap_or(9999);
        let e = table.entry((kind, band)).or_default();
        e.0 += 1;
        e.1 += !visible as u32;
    }
    println!("eye {eye:?} yaw {:.0} pitch {:.0}", rot[1] as f32, rot[0] as i16 as f32);
    let (mut n, mut hid) = (0, 0);
    for ((kind, band), (seen, hidden)) in &table {
        println!("{kind:13} < {band:4} m: {seen:4} in the view cone, {hidden:4} hidden");
        n += seen;
        hid += hidden;
    }
    println!("total: {n} actors in the view cone, {hid} hidden ({:.0}%)", 100.0 * hid as f32 / n.max(1) as f32);
}

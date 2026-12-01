//! Cost of ragdoll stepping against the real level collision (the board's `ragdoll` phase is 12-18 ms/frame in fights).
//!
//! `cargo run --release -p p2game --no-default-features --example ragdoll_bench -- [map] [dolls] [frames]`
//! Drops `dolls` Avg_Dude ragdolls (bind pose from the .ka asset) near the player start with a kick, steps them at 30 Hz
//! and prints the wall time per doll-step and where they ended (to compare variants of the solver).
use glam::{Mat4, Vec3};
use p2anim::ragdoll::{Ragdoll, RagdollWorld, load_karma_dir};
use p2anim::runtime::{AnimInstance, BoneTransform, Skeleton};
use p2collide::{Shape, TraceFlags};
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

struct LevelWorld(Arc<p2collide::World>, u64);
impl RagdollWorld for LevelWorld {
    fn resolve(&mut self, p: Vec3, radius: f32) -> Option<(Vec3, Vec3)> {
        self.1 += 1;
        let (n, depth) = self.0.penetration(p, &Shape::Box(Vec3::splat(radius)))?;
        Some((p + n * (depth + 0.05), n))
    }
    fn sweep(&mut self, from: Vec3, to: Vec3, radius: f32) -> Option<(Vec3, Vec3)> {
        self.1 += 1;
        if (to - from).length_squared() < 1e-4 {
            return None;
        }
        let h = self.0.trace(from, to, &Shape::Box(Vec3::splat(radius)), TraceFlags::ALL)?;
        (!h.start_solid).then_some((h.location + h.normal * 0.05, h.normal))
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().cloned().unwrap_or_else(|| "suburbs-3".into());
    let dolls: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(4);
    let frames: usize = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(90);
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
    for _ in 0..30 {
        game.tick(1.0 / 30.0);
    }
    let level = p2game::physics::level_collision().expect("level collision");
    let all = load_karma_dir(&upkg::ci::join(&root, "KarmaData"));
    let asset = &all["avg_dude_skel"];
    // Bind pose skeleton from the .ka parts (as the p2anim test builds it).
    let tms: HashMap<&str, Mat4> = asset.parts.iter().map(|p| (p.bone.as_str(), p.tm)).collect();
    let local = |child: &str, parent: Option<&str>| {
        let m = match parent {
            Some(p) => tms[p].inverse() * tms[child],
            None => Mat4::from_rotation_x(std::f32::consts::FRAC_PI_2) * tms[child],
        };
        let (_, rot, pos) = m.to_scale_rotation_translation();
        BoneTransform { rot, pos: pos * asset.uu() + if parent.is_none() { Vec3::new(0.0, 0.0, 40.0) } else { Vec3::ZERO } }
    };
    let rootb = asset.parts.iter().find(|p| p.parent.is_none()).unwrap().bone.clone();
    let mut pose = vec![local(&rootb, None)];
    let mut names = vec![rootb];
    let mut parents = vec![0usize];
    let mut k = 0;
    while k < names.len() {
        let parent = names[k].clone();
        for p in asset.parts.iter().filter(|p| p.parent.as_deref() == Some(parent.as_str())) {
            pose.push(local(&p.bone, Some(&parent)));
            names.push(p.bone.clone());
            parents.push(k);
        }
        k += 1;
    }
    let skel = Arc::new(Skeleton::new(names, parents, pose, Mat4::IDENTITY));
    let start = Vec3::new(3537.0, -12296.0, -4150.0);
    let mut inst = AnimInstance::new(skel.clone());
    let mut rag: Vec<Ragdoll> = (0..dolls)
        .map(|i| {
            let at = start + Vec3::new((i % 3) as f32 * 90.0, (i / 3) as f32 * 90.0, 0.0);
            Ragdoll::new(asset, &mut inst, Mat4::from_translation(at), Vec3::new(250.0, 120.0 * (i as f32 - 1.5), 150.0))
        })
        .collect();
    let mut w = LevelWorld(level, 0);
    let t = Instant::now();
    let mut stepped = 0u64;
    let mut per_frame = Vec::new();
    for _ in 0..frames {
        let f = Instant::now();
        for r in rag.iter_mut() {
            if !r.is_asleep() {
                r.step(1.0 / 30.0, &mut w);
                stepped += 1;
            }
        }
        per_frame.push(f.elapsed().as_secs_f64() * 1000.0);
    }
    let el = t.elapsed().as_secs_f64();
    println!("{dolls} dolls x {frames} frames: {:.1} ms total, {stepped} doll-steps = {:.3} ms each; {} level queries ({:.0} per doll-step)", el * 1000.0, el * 1000.0 / stepped.max(1) as f64, w.1, w.1 as f64 / stepped.max(1) as f64);
    per_frame.sort_by(f64::total_cmp);
    println!("frame cost p50 {:.2} max {:.2} ms; asleep {}/{}", per_frame[per_frame.len() / 2], per_frame[per_frame.len() - 1], rag.iter().filter(|r| r.is_asleep()).count(), dolls);
    for (i, r) in rag.iter().enumerate() {
        let p = r.root_position();
        println!("doll {i}: root {:.1} {:.1} {:.1}  speed {:.1}", p.x, p.y, p.z, r.speed);
    }
}

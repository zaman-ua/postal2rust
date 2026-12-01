//! Line-of-sight style traces on a shipped map (what the AI's occlusion and sight checks do): random
//! lines of 5-80 m from around the player start. Prints time per trace and a checksum of the results
//! (equal checksums = identical hits). `POSTAL2_DIR=<install> cargo run --release -p p2collide --example trace_bench -- suburbs-3 [lines]`
use glam::Vec3;
use p2collide::World;
use std::sync::Arc;
use std::time::Instant;
use upkg::library::Library;

fn rnd(s: &mut u64) -> f32 {
    *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    ((*s >> 40) as f32) / (1u64 << 24) as f32
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().map(String::as_str).unwrap_or("suburbs-3");
    let n: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(40_000);
    let g = std::path::PathBuf::from(std::env::var("POSTAL2_DIR").expect("POSTAL2_DIR"));
    let lib = Library::new(&g).unwrap();
    let pkg = Arc::new(upkg::Package::open(&lib.map_path(map).expect("map")).unwrap());
    let w = World::build(&lib, &pkg).unwrap();
    let start = w.player_starts[0].0;
    let mut seed = 12345u64;
    let lines: Vec<(Vec3, Vec3)> = (0..n)
        .map(|_| {
            let a = start + Vec3::new((rnd(&mut seed) - 0.5) * 12000.0, (rnd(&mut seed) - 0.5) * 12000.0, rnd(&mut seed) * 200.0);
            let ang = rnd(&mut seed) * std::f32::consts::TAU;
            let len = (5.0 + rnd(&mut seed) * 75.0) * 52.5;
            (a, a + Vec3::new(ang.cos() * len, ang.sin() * len, (rnd(&mut seed) - 0.5) * 300.0))
        })
        .collect();
    for _ in 0..2000 {
        std::hint::black_box(w.line(lines[0].0, lines[0].1));
    }
    let t = Instant::now();
    let (mut hits, mut sum) = (0u32, 0u64);
    for &(p, q) in &lines {
        if let Some(h) = w.line(p, q) {
            hits += 1;
            sum = sum.wrapping_mul(31).wrapping_add(h.t.to_bits() as u64);
        }
    }
    let el = t.elapsed().as_secs_f64();
    println!("{map}: {n} lines, {hits} hits, {:.2} us per trace, checksum {sum:016x}", el * 1e6 / n as f64);
}

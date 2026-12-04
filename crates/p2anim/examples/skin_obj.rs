//! `skin_obj <game dir> <Package.Mesh> <out prefix>`: writes the skeletal mesh's full LOD in bind
//! pose as `<prefix>-orig.obj` and after curved subdivision (`p2anim::subdiv`) as
//! `<prefix>-smooth.obj`, for comparing silhouettes outside the game.
use p2anim::model::{SkinSection, rig_model};
use std::io::Write;
use upkg::library::{Library, Obj};

fn write(path: &str, parts: &[SkinSection]) {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut base = 1;
    for s in parts {
        for p in &s.positions {
            writeln!(f, "v {} {} {}", p[0], p[1], p[2]).unwrap();
        }
        for t in s.indices.chunks_exact(3) {
            writeln!(f, "f {} {} {}", t[0] + base, t[1] + base, t[2] + base).unwrap();
        }
        base += s.positions.len() as u32;
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let lib = Library::new(&a[0]).expect("game dir");
    let (pkg, name) = a[1].split_once('.').expect("Package.Mesh");
    let p = lib.package(pkg).expect("package");
    let export = p.find_export(name, None).expect("mesh");
    let obj = Obj { pkg: p, export };
    let model = rig_model(&lib, &obj, &[]).expect("skeletal mesh");
    let orig: Vec<SkinSection> = model.parts.into_iter().map(|p| p.section).collect();
    let t0 = std::time::Instant::now();
    let smooth: Vec<SkinSection> = orig.iter().map(p2anim::subdiv::smooth).collect();
    let t1 = t0.elapsed();
    let smooth2: Vec<SkinSection> = smooth.iter().map(p2anim::subdiv::smooth).collect();
    println!("smooth {:.2} ms, second level {:.2} ms", t1.as_secs_f64() * 1e3, (t0.elapsed() - t1).as_secs_f64() * 1e3);
    write(&format!("{}-smooth2.obj", a[2]), &smooth2);
    let tris = |v: &[SkinSection]| v.iter().map(|s| s.indices.len() / 3).sum::<usize>();
    println!("{}: {} -> {} triangles", a[1], tris(&orig), tris(&smooth));
    write(&format!("{}-orig.obj", a[2]), &orig);
    write(&format!("{}-smooth.obj", a[2]), &smooth);
}

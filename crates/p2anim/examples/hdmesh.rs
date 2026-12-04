//! `hdmesh <game dir> <out.p2hm>`: bakes smoothed skeletal meshes (characters, animals,
//! first-person arms) of `<game>/Animations/*.ukx` into a pack the game reads from
//! `<game>/HDTextures/` (see `p2anim::hdmesh`).
use p2anim::hdmesh::{write, Variant};
use p2anim::model::{rig_model, SkinSection};
use p2anim::subdiv::smooth;
use std::sync::atomic::{AtomicUsize, Ordering};
use upkg::library::{Library, Obj};
use upkg::ObjRef;

/// Meshes bigger than this (faces) get no twice-subdivided close-up variant.
const NEAR_MAX_FACES: usize = 4000;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let lib = Library::new(&a[0]).expect("game dir");
    let mut meshes = Vec::new();
    let mut files: Vec<_> = std::fs::read_dir(std::path::Path::new(&a[0]).join("Animations")).unwrap().flatten().map(|e| e.path()).collect();
    files.sort();
    for f in files {
        let Some(stem) = f.file_stem().map(|s| s.to_string_lossy().to_string()) else { continue };
        let Some(pkg) = lib.package(&stem) else { continue };
        for i in 0..pkg.exports.len() {
            if pkg.export_class(i) == "SkeletalMesh" {
                meshes.push(Obj { pkg: pkg.clone(), export: i });
            }
        }
    }
    println!("{} skeletal meshes", meshes.len());
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let mut all: Vec<(usize, Vec<(String, Variant, u16, SkinSection)>)> = std::thread::scope(|sc| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                sc.spawn(|| {
                    let mut v = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(obj) = meshes.get(i) else { break };
                        let Some(model) = rig_model(&lib, obj, &[]) else { continue };
                        let key = obj.pkg.full_path(ObjRef::Export(obj.export)).to_ascii_lowercase();
                        let faces: usize = model.parts.iter().map(|p| p.section.indices.len() / 3).sum();
                        let mut out = Vec::new();
                        for (k, p) in model.parts.iter().enumerate() {
                            let full = smooth(&p.section);
                            if faces <= NEAR_MAX_FACES {
                                out.push((key.clone(), Variant::Near, k as u16, smooth(&full)));
                            }
                            out.push((key.clone(), Variant::Full, k as u16, full));
                        }
                        if let Some(l1) = model.lods.first() {
                            for (k, s) in l1.iter().enumerate() {
                                if let Some(s) = s {
                                    out.push((key.clone(), Variant::Lod1, k as u16, smooth(s)));
                                }
                            }
                        }
                        v.push((i, out));
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    all.sort_by_key(|e| e.0);
    let entries: Vec<_> = all.into_iter().flat_map(|e| e.1).collect();
    write(std::path::Path::new(&a[1]), &entries).expect("write pack");
    let size = std::fs::metadata(&a[1]).map(|m| m.len()).unwrap_or(0);
    println!("{} sections, {} MB", entries.len(), size / 1_000_000);
}

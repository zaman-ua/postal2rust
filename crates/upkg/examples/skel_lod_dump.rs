//! Research probe: dumps the faces of every LOD of a skeletal mesh as `lod ax ay az bx by bz cx cy cz`
//! lines (bind pose, mesh space), to draw the levels of detail side by side.
//! Usage: skel_lod_dump <file.ukx> <MeshName>
use upkg::Package;
use upkg::skeletal::read_skeletal_mesh;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let pkg = Package::open(&a[0]).unwrap();
    for i in pkg.exports_of_class("SkeletalMesh").collect::<Vec<_>>() {
        if !pkg.name(pkg.exports[i].name).eq_ignore_ascii_case(&a[1]) {
            continue;
        }
        let mesh = read_skeletal_mesh(&pkg, i).unwrap();
        for (k, lod) in mesh.lods.iter().enumerate() {
            for f in &lod.faces {
                let p = |w: u16| lod.points[lod.wedges[w as usize].point as usize];
                let (x, y, z) = (p(f.wedges[0]), p(f.wedges[1]), p(f.wedges[2]));
                println!("{k} {} {} {} {} {} {} {} {} {}", x[0], x[1], x[2], y[0], y[1], y[2], z[0], z[1], z[2]);
            }
        }
    }
}

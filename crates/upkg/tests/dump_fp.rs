use upkg::skeletal::read_skeletal_mesh;

#[test]
fn dump_fp_pistol_bones() {
    let path = std::env::var("FP_WEAPONS").unwrap_or_else(|_| {
        "/home/zaman/.local/share/Steam/steamapps/common/POSTAL2Editor/Animations/FP_Weapons.ukx".to_string()
    });
    let pkg = upkg::package::Package::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path));
    let Some(export) = pkg.find_export("FP_Dude_Pistol", None) else {
        eprintln!("FP_Dude_Pistol not found; SkeletalMesh exports:");
        for i in pkg.exports_of_class("SkeletalMesh") {
            eprintln!("  {}", pkg.name(pkg.exports[i].name));
        }
        return;
    };
    let mesh = read_skeletal_mesh(&pkg, export).unwrap();
    println!("mesh {}: {} bones", mesh.name, mesh.bones.len());
    let mut fwd = 0;
    for (i, b) in mesh.bones.iter().enumerate() {
        let flag = if b.parent as usize >= i && i != 0 { fwd += 1; "  <-- FORWARD PARENT" } else { "" };
        println!("  [{i}] {} parent={} pos={:?}{flag}", b.name, b.parent, b.position);
    }
    println!("forward-parent bones: {fwd}");
}

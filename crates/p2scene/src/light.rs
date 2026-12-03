//! Static lighting arithmetic shared by every renderer: baked vertex colours as UE2 applies them.

use crate::scene::{Instance, MeshData, ZoneData};

/// Scale applied to baked static mesh vertex colours before the gamma conversion
/// (UE2 modulate-2x: colour 128 = full brightness).
pub const VERTEX_LIGHT_SCALE: f32 = 2.0;

/// Converts a baked vertex colour (RGBA8, modulate-2x) plus the zone's ambient light (same 0-255
/// scale; UE2 adds it at runtime) to a linear light factor.
pub fn vertex_light(c: [u8; 4], ambient: [f32; 3]) -> [f32; 4] {
    let f = |v: u8, a: f32| (((v as f32 + a) / 255.0).min(1.0) * VERTEX_LIGHT_SCALE).powf(2.2);
    [f(c[0], ambient[0]), f(c[1], ambient[1]), f(c[2], ambient[2]), 1.0]
}

/// The level-wide ambient light, on the same 0-255 scale.
pub fn level_ambient(zone: Option<&ZoneData>) -> [f32; 3] {
    zone.map(|z| [z.ambient[0] * z.ambient_brightness, z.ambient[1] * z.ambient_brightness, z.ambient[2] * z.ambient_brightness]).unwrap_or([0.0; 3])
}

/// Per-vertex light of a placed static mesh section from the actor's baked colours; None when it
/// has none (or they do not fit the mesh).
pub fn instance_light(mesh: &MeshData, inst: &Instance, level: [f32; 3]) -> Option<Vec<[f32; 4]>> {
    let colors = inst.light.as_ref()?;
    if mesh.source.is_empty() || mesh.source.iter().any(|&v| v as usize >= colors.len()) {
        if std::env::var_os("P2VIEW_BAKE_DEBUG").is_some() {
            eprintln!("bake fallback: export {} material {} source {} colors {} max {:?}", inst.export, inst.material, mesh.source.len(), colors.len(), mesh.source.iter().max());
        }
        return None;
    }
    // Baked static meshes add the ambient of the zone they were saved in (UE2), not the
    // LevelInfo's: suburbs-3 trees sit in the terrain zone (102, warm), the level is 23.
    // Scaled 0.65 to match the original's leaf brightness on the suburbs-3 start view.
    let k: f32 = std::env::var("P2VIEW_MESH_AMB").ok().and_then(|v| v.parse().ok()).unwrap_or(0.65);
    let zone = if std::env::var_os("P2VIEW_MESH_LEVEL_AMB").is_some() { level } else { inst.zone_ambient.map(|a| a.map(|v| v * k)).unwrap_or(level) };
    // AmbientGlow is a 0-255 brightness but the baked stream is modulate-2x (128 = 1.0), so
    // it adds half: suburbs-3 trailer_dude (glow 36) day 118 -> 100 (orig 100), night
    // 89 -> 71 (orig 66) at 1.0 -> 0.5. P2VIEW_SMI_GLOW_SCALE=1 = full glow as before.
    let gk: f32 = std::env::var("P2VIEW_SMI_GLOW_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5);
    let glow = inst.glow * gk;
    let ambient = zone.map(|a| a + glow);
    Some(mesh.source.iter().map(|&v| vertex_light(colors[v as usize], ambient)).collect())
}

/// Colour factor of a lit actor in the sky zone: lit by its own zone (the SkyZoneInfo), not the
/// level's: ngt-suburbs-3's LevelInfo ambient is brightness 23, hue 0, saturation 0 (pure red),
/// which tinted the blue-grey zo_red_cloudbowl into red blotches over the stars. The sky zone
/// there has no ambient, so the cloud layer only darkens the stars.
pub fn sky_instance_light(inst: &Instance, level: [f32; 3]) -> [f32; 4] {
    let own = if std::env::var_os("P2VIEW_SKY_LEVEL_AMBIENT").is_some() { level } else { inst.zone_ambient.unwrap_or([0.0; 3]) };
    vertex_light([0; 4], own.map(|a| a + inst.glow))
}

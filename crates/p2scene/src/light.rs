//! Static lighting arithmetic shared by every renderer: baked vertex colours as UE2 applies them.

use crate::scene::{Instance, MeshData, SunData, ZoneData};
use glam::Vec3;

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

/// Sun illuminance (lux) per unit of summed LightBrightness.
pub const SUN_LUX_PER_BRIGHTNESS: f32 = 10.0;

/// Linear light per lux: the camera exposure (EV100 9.7 / 1.2) the scene's lights are calibrated
/// for.
pub fn exposure() -> f32 {
    2f32.powf(-9.7) / 1.2
}

/// A directional light of a level.
#[derive(Clone, Copy)]
pub struct Sunlight {
    /// The way the light travels, render space.
    pub direction: Vec3,
    /// sRGB.
    pub color: [f32; 3],
    pub lux: f32,
}

/// A level's directional lights; the main one comes last.
pub fn sunlights(sun: Option<&SunData>) -> Vec<Sunlight> {
    let Some(s) = sun else {
        // Indoor/night maps without a sun: a weak fill light keeps unlit corners readable.
        let lux: f32 = std::env::var("P2VIEW_FILL_LUX").ok().and_then(|v| v.parse().ok()).unwrap_or(1500.0);
        return vec![Sunlight { direction: Vec3::new(0.4, -100.0, 0.3).normalize(), color: [1.0; 3], lux }];
    };
    let scale = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(1.0f32);
    let (sun_scale, second_scale) = (scale("P2VIEW_SUN_SCALE"), scale("P2VIEW_SUN2_SCALE"));
    // Secondary sun directions (the main direction carries its own group only).
    let main_dir = s.direction;
    let mut main = (s.color, s.brightness);
    let mut out = Vec::new();
    if std::env::var_os("P2VIEW_SUN_DUMP").is_some() {
        for (d, c, b) in &s.parts {
            eprintln!("sun part dir {d:?} colour {c:?} brightness {b}");
        }
    }
    if std::env::var_os("P2VIEW_SUN_MERGE").is_none() {
        // The group nearest the brightest sun's direction is the main (shadowed) light.
        let main_idx = s.parts.iter().enumerate().max_by(|a, b| a.1.0.dot(main_dir).total_cmp(&b.1.0.dot(main_dir))).map(|(i, _)| i);
        for (i, (d, c, b)) in s.parts.iter().enumerate() {
            if Some(i) == main_idx {
                main = (*c, *b);
                continue;
            }
            let direction = if d.y < -0.05 { *d } else { (*d - Vec3::Y * 0.5).normalize() };
            out.push(Sunlight { direction, color: *c, lux: SUN_LUX_PER_BRIGHTNESS * b.max(0.0) * sun_scale * second_scale });
        }
    }
    // Calibrated against the original suburbs-3 start view (out\render\s3_*.png vs
    // out\ref\orig_sub3_t35.png). Linear in the summed sun LightBrightness: the original's
    // night/day terrain ratio (ngt-suburbs-3 68 vs suburbs-3 383) is ~0.19.
    let direction = if main_dir.y < -0.05 { main_dir } else { Vec3::new(0.3, -0.8, 0.2).normalize() };
    out.push(Sunlight { direction, color: main.0, lux: SUN_LUX_PER_BRIGHTNESS * main.1.max(0.0) * sun_scale });
    out
}

/// The ambient light on dynamically lit geometry: (sRGB colour, illuminance). UE2 lights it with
/// the zone ambient in gamma space: a gamma-space light factor g is a linear ambient of
/// g^2.2 / exposure. g = 1.5 * AmbientBrightness/255 matches the original's suburbs-3 terrain.
pub fn ambient(zone: Option<&ZoneData>) -> ([f32; 3], f32) {
    match zone {
        Some(z) => (z.dynamic_ambient, (1.5 * z.dynamic_ambient_brightness / 255.0).clamp(0.05, 1.0).powf(2.2) / exposure()),
        None => ([1.0; 3], 700.0),
    }
}

/// The sRGB transfer function undone.
pub fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// The sRGB transfer function.
pub fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

//! Terrain decoration layers (DecoLayers) scattered as static mesh instances.

use crate::scene::{Builder, DecoInstance, UU_PER_M, to_render};
use glam::{Mat4, Quat, Vec3};
use std::sync::Arc;
use upkg::Package;
use upkg::terrain::Terrain;

/// Upper bound on decoration instances per map.
pub const MAX_DECO: usize = 200_000;

/// Small deterministic generator (SplitMix64) so decoration placement is stable between runs.
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03)
    }
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Samples a weight map (nearest texel) at heightmap-normalised coordinates.
fn sample(map: &(u32, u32, Vec<u8>), u: f32, v: f32) -> f32 {
    let (w, h, d) = map;
    let x = ((u * *w as f32) as u32).min(w - 1);
    let y = ((v * *h as f32) as u32).min(h - 1);
    d[(y * w + x) as usize] as f32 / 255.0
}

/// Scatters each DecoLayer's static mesh over the terrain. Per heightmap quad, up to MaxPerQuad
/// candidates are placed with probability density_map * DensityMultiplier; scale comes from
/// ScaleMultiplier (lerped by the scale map when present), orientation from the terrain normal
/// (AlignToTerrain) and RandomYaw. Placement is an approximation of the original scatter.
pub fn build_deco(b: &mut Builder, map: &Arc<Package>, t: &Terrain, clip: Option<&crate::terrain_clip::TerrainClip>) -> Vec<DecoInstance> {
    let mut out = Vec::new();
    let (w, h) = (t.width, t.height);
    for (li, d) in t.deco_layers.iter().enumerate() {
        if d.show_on_terrain == 0 || d.max_per_quad <= 0 {
            continue;
        }
        let Some(mesh_obj) = d.static_mesh.and_then(|r| b.lib.resolve(map, r)) else { continue };
        let sections = b.static_mesh(&mesh_obj);
        if sections.is_empty() {
            continue;
        }
        let load = |r: Option<upkg::ObjRef>| r.and_then(|r| b.lib.resolve(map, r)).and_then(|o| upkg::terrain::read_alpha_map(&o).ok());
        let density = load(d.density_map);
        let scale_map = load(d.scale_map);
        let fade = (d.fadeout_radius.0.max(0.0) / UU_PER_M, d.fadeout_radius.1.max(d.fadeout_radius.0 + 1.0) / UU_PER_M);
        let mut rng = Rng::new(((d.seed as u64) << 32) ^ li as u64 ^ 0x5eed);
        for y in 0..h - 1 {
            for x in 0..w - 1 {
                if !t.quad_visible(x, y) {
                    continue;
                }
                for _ in 0..d.max_per_quad {
                    let (fx, fy) = (rng.next(), rng.next());
                    let (u, v) = ((x as f32 + fx) / w as f32, (y as f32 + fy) / h as f32);
                    let dens = density.as_ref().map(|m| sample(m, u, v)).unwrap_or(1.0);
                    let mult = d.density_multiplier.0 + (d.density_multiplier.1 - d.density_multiplier.0) * rng.next();
                    let roll = rng.next();
                    let (yaw_r, sr) = (rng.next(), [rng.next(), rng.next(), rng.next()]);
                    if roll >= dens * mult {
                        continue;
                    }
                    // Bilinear position on the quad (Unreal space).
                    let p = |xx: u32, yy: u32| Vec3::from(t.vertex(xx, yy));
                    let (p00, p10, p01, p11) = (p(x, y), p(x + 1, y), p(x, y + 1), p(x + 1, y + 1));
                    let pos = p00.lerp(p10, fx).lerp(p01.lerp(p11, fx), fy);
                    // Terrain (and its decorations) is only drawn from terrain zones.
                    if clip.is_some_and(|c| !c.keep_point(pos + Vec3::Z * 4.0)) {
                        continue;
                    }
                    let n_ue = (p10 - p00).cross(p01 - p00).normalize_or_zero();
                    let n_ue = if n_ue.z < 0.0 { -n_ue } else { n_ue };
                    let up = Vec3::new(n_ue.x, n_ue.z, n_ue.y).normalize_or(Vec3::Y);
                    let s_t = scale_map.as_ref().map(|m| sample(m, u, v));
                    let sc = |i: usize| {
                        let (lo, hi) = d.scale_multiplier[i];
                        lo + (hi - lo) * s_t.unwrap_or(sr[i])
                    };
                    // Unreal X, Y, Z scale -> render X, Z, Y.
                    let scale = Vec3::new(sc(0), sc(2), sc(1));
                    let mut rot = if d.align_to_terrain { Quat::from_rotation_arc(Vec3::Y, up) } else { Quat::IDENTITY };
                    if d.random_yaw {
                        rot *= Quat::from_rotation_y(yaw_r * std::f32::consts::TAU);
                    }
                    let transform = Mat4::from_scale_rotation_translation(scale, rot, to_render(pos.to_array()));
                    for (mesh, material) in &sections {
                        out.push(DecoInstance { mesh: *mesh, material: *material, transform, fade });
                    }
                    if out.len() >= MAX_DECO {
                        return out;
                    }
                }
            }
        }
    }
    out
}

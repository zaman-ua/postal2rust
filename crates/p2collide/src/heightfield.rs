//! Terrain heightfield collision: triangles are generated on demand for the grid cells under a
//! query box, with holes and diagonal flips matching the rendered terrain.

use crate::geom::Aabb;
use glam::Vec3;
use upkg::terrain::Terrain;

pub struct Heightfield {
    pub name: String,
    location: Vec3,
    scale: Vec3,
    width: u32,
    height: u32,
    heights: Vec<u16>,
    visibility: Option<Vec<u32>>,
    edge_turn: Option<Vec<u32>>,
    pub bounds: Aabb,
    /// Surface layers in draw order: (material index in the world's table, alpha map
    /// (width, height, weights) or None for full coverage).
    pub layers: Vec<(u32, Option<(u32, u32, Vec<u8>)>)>,
}

fn bit(bits: &Option<Vec<u32>>, idx: usize, default: bool) -> bool {
    match bits {
        Some(v) => v.get(idx / 32).map(|w| w & (1 << (idx % 32)) != 0).unwrap_or(default),
        None => default,
    }
}

impl Heightfield {
    pub fn new(t: &Terrain) -> Heightfield {
        let mut hf = Heightfield {
            name: t.name.clone(),
            location: Vec3::from(t.location),
            scale: Vec3::from(t.scale),
            width: t.width,
            height: t.height,
            heights: t.heights.clone(),
            visibility: t.quad_visibility.clone(),
            edge_turn: t.edge_turn.clone(),
            bounds: Aabb::EMPTY,
            layers: Vec::new(),
        };
        let (lo, hi) = hf.heights.iter().fold((u16::MAX, 0u16), |(lo, hi), &h| (lo.min(h), hi.max(h)));
        let a = hf.vertex_h(0, 0, lo);
        let b = hf.vertex_h(t.width - 1, t.height - 1, hi);
        hf.bounds = Aabb::from_points(&[a, b, hf.vertex_h(0, 0, hi), hf.vertex_h(t.width - 1, t.height - 1, lo)]);
        hf
    }

    fn vertex_h(&self, x: u32, y: u32, h: u16) -> Vec3 {
        Vec3::new(
            self.location.x + (x as f32 - (self.width / 2) as f32) * self.scale.x,
            self.location.y + (y as f32 - (self.height / 2) as f32) * self.scale.y,
            self.location.z + (h as f32 - 32768.0) * self.scale.z / 256.0,
        )
    }

    pub fn vertex(&self, x: u32, y: u32) -> Vec3 {
        self.vertex_h(x, y, self.heights[(y * self.width + x) as usize])
    }

    /// Grid coordinate (fractional) of a world X/Y.
    fn grid(&self, p: Vec3) -> (f32, f32) {
        ((p.x - self.location.x) / self.scale.x + (self.width / 2) as f32, (p.y - self.location.y) / self.scale.y + (self.height / 2) as f32)
    }

    /// The layer seen on top at world point `p`: layers draw in order, each blending over the ones
    /// below by its alpha, so the visible one is the last with a substantial weight there (the
    /// first full-coverage layer is the base).
    pub fn layer_at(&self, p: Vec3) -> Option<u32> {
        let (gx, gy) = self.grid(p);
        let (u, v) = (gx / self.width.max(1) as f32, gy / self.height.max(1) as f32);
        let mut top = None;
        for (m, alpha) in &self.layers {
            let w = match alpha {
                None => 255,
                Some((aw, ah, data)) => {
                    let x = ((u * *aw as f32) as i64).clamp(0, *aw as i64 - 1) as u32;
                    let y = ((v * *ah as f32) as i64).clamp(0, *ah as i64 - 1) as u32;
                    data.get((y * aw + x) as usize).copied().unwrap_or(0)
                }
            };
            if w >= 128 {
                top = Some(*m);
            }
        }
        top.or_else(|| self.layers.first().map(|l| l.0))
    }

    /// Calls `f` with every terrain triangle in the grid cells overlapping `b` (XY).
    pub fn for_tris(&self, b: &Aabb, mut f: impl FnMut([Vec3; 3])) {
        if !self.bounds.overlaps(b) || self.width < 2 || self.height < 2 {
            return;
        }
        let (gx0, gy0) = self.grid(b.min);
        let (gx1, gy1) = self.grid(b.max);
        let (x0, x1) = (gx0.min(gx1).floor(), gx0.max(gx1).ceil());
        let (y0, y1) = (gy0.min(gy1).floor(), gy0.max(gy1).ceil());
        let cx = |v: f32| v.clamp(0.0, (self.width - 1) as f32) as u32;
        let cy = |v: f32| v.clamp(0.0, (self.height - 1) as f32) as u32;
        let (x0, x1, y0, y1) = (cx(x0), cx(x1), cy(y0), cy(y1));
        for y in y0..y1.min(self.height - 1) {
            for x in x0..x1.min(self.width - 1) {
                self.cell_tris(x, y, &mut f);
            }
        }
    }

    /// The two triangles of grid cell (x, y), in the order `for_tris` yields them.
    #[inline]
    fn cell_tris(&self, x: u32, y: u32, f: &mut impl FnMut([Vec3; 3])) {
        let idx = (y * self.width + x) as usize;
        if !bit(&self.visibility, idx, true) {
            return;
        }
        let (a, bb, c, d) = (self.vertex(x, y), self.vertex(x + 1, y), self.vertex(x, y + 1), self.vertex(x + 1, y + 1));
        if bit(&self.edge_turn, idx, false) {
            f([a, bb, d]);
            f([a, d, c]);
        } else {
            f([a, bb, c]);
            f([bb, d, c]);
        }
    }

    /// The triangles of the cells a shape of half extent `ext` (XY) can touch while it moves from
    /// `start` along `d`, in the order `for_tris` yields them for the box around that sweep. A long
    /// diagonal sweep crosses a thin band of cells, not the whole box around it.
    pub fn for_tris_along(&self, start: Vec3, d: Vec3, ext: Vec3, mut f: impl FnMut([Vec3; 3])) {
        if self.width < 2 || self.height < 2 {
            return;
        }
        let b = Aabb::swept(start, start + d, ext);
        if !self.bounds.overlaps(&b) {
            return;
        }
        // Grid coordinates of the sweep's ends and the shape's extent in cells (padded a little:
        // the band only has to contain every cell the shape can touch).
        let (g0x, g0y) = self.grid(start);
        let (g1x, g1y) = self.grid(start + d);
        let (ex, ey) = (ext.x.abs() / self.scale.x.abs() + 1e-3, ext.y.abs() / self.scale.y.abs() + 1e-3);
        let (dx, dy) = (g1x - g0x, g1y - g0y);
        let (gx0, gy0) = self.grid(b.min);
        let (gx1, gy1) = self.grid(b.max);
        let cx = |v: f32| v.clamp(0.0, (self.width - 1) as f32) as u32;
        let cy = |v: f32| v.clamp(0.0, (self.height - 1) as f32) as u32;
        let (y0, y1) = (cy(gy0.min(gy1).floor()), cy(gy0.max(gy1).ceil()));
        let (bx0, bx1) = (cx(gx0.min(gx1).floor()), cx(gx0.max(gx1).ceil()));
        for y in y0..y1.min(self.height - 1) {
            // The part of the sweep within this row of cells (grid y in [y - ey, y + 1 + ey]).
            let (lo, hi) = (y as f32 - ey, y as f32 + 1.0 + ey);
            let (t0, t1) = if dy.abs() < 1e-9 {
                if g0y < lo || g0y > hi {
                    continue;
                }
                (0.0, 1.0)
            } else {
                let (ta, tb) = ((lo - g0y) / dy, (hi - g0y) / dy);
                (ta.min(tb).max(0.0), ta.max(tb).min(1.0))
            };
            if t0 > t1 {
                continue;
            }
            let (xa, xb) = (g0x + dx * t0, g0x + dx * t1);
            let (x0, x1) = (cx((xa.min(xb) - ex).floor()).max(bx0), cx((xa.max(xb) + ex).ceil()).min(bx1));
            for x in x0..x1.min(self.width - 1) {
                self.cell_tris(x, y, &mut f);
            }
        }
    }

    /// Terrain surface height under (x, y), if the point is over a visible quad.
    pub fn height_at(&self, x: f32, y: f32) -> Option<f32> {
        let mut best = None;
        let b = Aabb { min: Vec3::new(x, y, f32::MIN), max: Vec3::new(x, y, f32::MAX) };
        self.for_tris(&b, |t| {
            let p = Vec3::new(x, y, 0.0);
            let n = (t[1] - t[0]).cross(t[2] - t[0]);
            if n.z.abs() < 1e-6 {
                return;
            }
            // Barycentric inside test in XY.
            let s = |a: Vec3, b: Vec3| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
            let (e0, e1, e2) = (s(t[0], t[1]), s(t[1], t[2]), s(t[2], t[0]));
            if (e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0) || (e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0) {
                let z = t[0].z - (n.x * (x - t[0].x) + n.y * (y - t[0].y)) / n.z;
                best = Some(best.map_or(z, |b: f32| b.max(z)));
            }
        });
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field() -> Heightfield {
        let (w, h) = (48u32, 40u32);
        let heights = (0..w * h).map(|i| (32768.0 + ((i % w) as f32 * 0.7).sin() * 900.0 + ((i / w) as f32 * 0.4).cos() * 700.0) as u16).collect();
        let hf = Terrain {
            name: "t".into(),
            location: [100.0, -50.0, 0.0],
            scale: [64.0, 48.0, 32.0],
            heightmap: upkg::ObjRef::Null,
            width: w,
            height: h,
            heights,
            layers: Vec::new(),
            deco_layers: Vec::new(),
            quad_visibility: None,
            edge_turn: None,
            inverted: false,
        };
        Heightfield::new(&hf)
    }

    /// Cheap deterministic pseudo-random floats in [0, 1).
    fn rnd(s: &mut u64) -> f32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 40) as f32) / (1u64 << 24) as f32
    }

    #[test]
    fn along_yields_a_subsequence_of_the_box_walk_covering_the_sweep() {
        let hf = field();
        let mut seed = 7u64;
        let mut fewer = 0usize;
        for _ in 0..4000 {
            let p = |s: &mut u64| Vec3::new(-400.0 + rnd(s) * 3400.0, -300.0 + rnd(s) * 2200.0, -200.0 + rnd(s) * 800.0);
            let start = p(&mut seed);
            let end = if rnd(&mut seed) < 0.3 { start + Vec3::new(rnd(&mut seed) * 40.0 - 20.0, rnd(&mut seed) * 40.0 - 20.0, 0.0) } else { p(&mut seed) };
            let ext = if rnd(&mut seed) < 0.5 { Vec3::splat(0.01) } else { Vec3::new(10.0 + rnd(&mut seed) * 60.0, 10.0 + rnd(&mut seed) * 60.0, 40.0) };
            let (mut old, mut new) = (Vec::new(), Vec::new());
            hf.for_tris(&Aabb::swept(start, end, ext + Vec3::splat(0.01)), |t| old.push(t));
            hf.for_tris_along(start, end - start, ext + Vec3::splat(0.01), |t| new.push(t));
            // Same relative order, and nothing dropped that the sweep can touch: every old triangle
            // missing from `new` must have an XY footprint farther from the sweep than the extent.
            let mut it = old.iter();
            for t in &new {
                assert!(it.any(|o| o == t), "new triangle not in the old walk, in order");
            }
            for t in old.iter().filter(|t| !new.contains(t)) {
                let (min, max) = (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]));
                // Distance in XY from the segment to the triangle's bounding rectangle.
                let steps = 400;
                let near = (0..=steps).any(|i| {
                    let q = start + (end - start) * (i as f32 / steps as f32);
                    q.x + ext.x >= min.x && q.x - ext.x <= max.x && q.y + ext.y >= min.y && q.y - ext.y <= max.y
                });
                // A sampled position whose box overlaps the rectangle proves the sweep touches it.
                assert!(!near, "dropped a cell the sweep touches: {t:?} sweep {start} -> {end} ext {ext}");
            }
            fewer += old.len() - new.len();
        }
        assert!(fewer > 0, "the band should skip cells of diagonal sweeps");
    }
}

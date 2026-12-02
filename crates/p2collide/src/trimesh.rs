//! A self-contained triangle collider with its own BVH: used for dynamic colliders (movers, brush
//! volumes) that are rebuilt when they move, and for static mesh collision extracted on its own.

use crate::bvh::Bvh;
use crate::geom::{Aabb, Shape, sweep_impl};
use glam::{Mat3, Vec3};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

/// Queries a mesh answers by scanning its triangles before it builds a BVH: a spawned gib or a mover is placed and asked a few
/// things once (does it overlap what it landed on), and building the tree (~2 ms for a 2000-triangle limb on the PC) cost more
/// than all of them together. Same answers either way (ties go by triangle index).
const SCAN_QUERIES: u32 = 16;

/// Contact of a sweep against a [`TriMesh`].
#[derive(Clone, Copy, Debug)]
pub struct MeshHit {
    pub t: f32,
    pub normal: Vec3,
    pub start_solid: bool,
    pub depth: f32,
}

pub struct TriMesh {
    tris: Vec<[Vec3; 3]>,
    /// Built by the first query that needs it: a mover that turns every tick is re-placed far more
    /// often than anything is traced against it.
    bvh: OnceLock<Bvh>,
    /// Queries made so far (see [`SCAN_QUERIES`]).
    queries: AtomicU32,
    pub bounds: Aabb,
}

impl Default for TriMesh {
    fn default() -> Self {
        TriMesh { tris: Vec::new(), bvh: OnceLock::new(), queries: AtomicU32::new(0), bounds: Aabb::EMPTY }
    }
}

impl TriMesh {
    pub fn new(tris: Vec<[Vec3; 3]>) -> TriMesh {
        let bounds = tris.iter().fold(Aabb::EMPTY, |b, t| b.union(Aabb::from_points(t)));
        TriMesh { tris, bvh: OnceLock::new(), queries: AtomicU32::new(0), bounds }
    }

    /// Transforms local triangles: `world = loc + m * (v - pivot)`.
    pub fn transformed(local: &[[Vec3; 3]], loc: Vec3, m: Mat3, pivot: Vec3) -> TriMesh {
        TriMesh::new(local.iter().map(|t| t.map(|v| loc + m * (v - pivot))).collect())
    }

    pub fn triangles(&self) -> &[[Vec3; 3]] {
        &self.tris
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// Sweeps `shape` from `start` to `end`; first contact.
    pub fn trace(&self, start: Vec3, end: Vec3, shape: &Shape) -> Option<MeshHit> {
        if self.tris.is_empty() {
            return None;
        }
        let d = end - start;
        let qb = Aabb::swept(start, end, shape.extent() + Vec3::splat(0.01));
        if !qb.overlaps(&self.bounds) {
            return None;
        }
        let (faces, sedges) = shape.features();
        let face_r = shape.face_radii(faces);
        let mut best: Option<MeshHit> = None;
        let mut best_idx = u32::MAX;
        let mut visit = |i: u32| {
            if let Some(h) = sweep_impl(start, shape, faces, &face_r, sedges, d, &self.tris[i as usize], best.map_or(f32::INFINITY, |b| b.t)) {
                // As in `World::trace`: the nearest contact, then start-solid (deeper first), then the lower triangle index.
                let better = match best {
                    None => true,
                    Some(b) => {
                        h.t < b.t
                            || (h.t == b.t
                                && if h.start_solid != b.start_solid {
                                    h.start_solid
                                } else if h.start_solid && h.depth != b.depth {
                                    h.depth > b.depth
                                } else {
                                    i < best_idx
                                })
                    }
                };
                if better {
                    best = Some(MeshHit { t: h.t, normal: h.normal, start_solid: h.start_solid, depth: h.depth });
                    best_idx = i;
                }
            }
        };
        if self.scanning() {
            for (i, t) in self.tris.iter().enumerate() {
                if Aabb::from_points(t).overlaps(&qb) {
                    visit(i as u32);
                }
            }
        } else {
            self.bvh.get_or_init(|| Bvh::build_fast(&self.tris)).query(&qb, visit);
        }
        best
    }

    /// True if `shape` at `p` intersects a triangle (does not detect full containment).
    pub fn overlaps(&self, p: Vec3, shape: &Shape) -> bool {
        if self.tris.is_empty() {
            return false;
        }
        // A zero-length sweep reports every triangle the shape overlaps as start-solid, so "some triangle answers" is the whole
        // question (`penetration` still looks for the deepest one): stop at the first.
        let qb = Aabb::swept(p, p, shape.extent() + Vec3::splat(0.01));
        if !qb.overlaps(&self.bounds) {
            return false;
        }
        let (faces, sedges) = shape.features();
        let face_r = shape.face_radii(faces);
        let hit = |i: u32| sweep_impl(p, shape, faces, &face_r, sedges, Vec3::ZERO, &self.tris[i as usize], f32::INFINITY).is_some();
        if self.scanning() {
            return self.tris.iter().enumerate().any(|(i, t)| Aabb::from_points(t).overlaps(&qb) && hit(i as u32));
        }
        self.bvh.get_or_init(|| Bvh::build_fast(&self.tris)).query_any(&qb, hit)
    }

    /// True while queries are still answered by scanning the triangles (and counts this one).
    fn scanning(&self) -> bool {
        self.bvh.get().is_none() && self.queries.fetch_add(1, Ordering::Relaxed) < SCAN_QUERIES
    }

    /// Push-out (normal, depth) for `shape` at `p` if it intersects the mesh surface (a
    /// zero-length sweep reports every overlapping triangle as start-solid).
    pub fn penetration(&self, p: Vec3, shape: &Shape) -> Option<(Vec3, f32)> {
        self.trace(p, p, shape).filter(|h| h.start_solid).map(|h| (h.normal, h.depth))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::box_triangles;

    #[test]
    fn box_mesh_blocks_and_overlaps() {
        let m = TriMesh::new(box_triangles(&Aabb { min: Vec3::new(100.0, -50.0, -50.0), max: Vec3::new(120.0, 50.0, 50.0) }));
        let s = Shape::Cylinder { radius: 10.0, half_height: 20.0 };
        let h = m.trace(Vec3::ZERO, Vec3::new(200.0, 0.0, 0.0), &s).unwrap();
        assert!((h.t * 200.0 - 90.0).abs() < 1.0, "t {}", h.t);
        assert!(h.normal.x < -0.9);
        assert!(m.overlaps(Vec3::new(95.0, 0.0, 0.0), &s));
        assert!(!m.overlaps(Vec3::new(80.0, 0.0, 0.0), &s));
    }

    fn rnd(s: &mut u64) -> f32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 40) as f32) / (1u64 << 24) as f32
    }

    /// Scanning the triangles (a mesh's first few queries) and walking its BVH give the same answers, bit for bit, and `overlaps`
    /// (which stops at the first overlapping triangle) agrees with `penetration` (which looks for the deepest).
    #[test]
    fn scan_and_bvh_answer_alike_and_overlaps_matches_penetration() {
        let mut seed = 77u64;
        let tris: Vec<[Vec3; 3]> = (0..600)
            .map(|_| {
                let c = Vec3::new((rnd(&mut seed) - 0.5) * 200.0, (rnd(&mut seed) - 0.5) * 200.0, (rnd(&mut seed) - 0.5) * 100.0);
                let p = |s: &mut u64| c + Vec3::new((rnd(s) - 0.5) * 30.0, (rnd(s) - 0.5) * 30.0, (rnd(s) - 0.5) * 30.0);
                [p(&mut seed), p(&mut seed), p(&mut seed)]
            })
            .collect();
        let warm = TriMesh::new(tris.clone());
        for _ in 0..=SCAN_QUERIES + 1 {
            warm.overlaps(Vec3::ZERO, &Shape::Box(Vec3::splat(20.0)));
        }
        warm.trace(Vec3::ZERO, Vec3::X, &Shape::Box(Vec3::splat(20.0)));
        assert!(warm.bvh.get().is_some(), "the warmed mesh walks its tree");
        let key = |h: Option<MeshHit>| h.map(|h| (h.t.to_bits(), h.normal.to_array().map(f32::to_bits), h.start_solid, h.depth.to_bits()));
        let (mut hits, mut misses) = (0, 0);
        for i in 0..3000 {
            let p = Vec3::new((rnd(&mut seed) - 0.5) * 220.0, (rnd(&mut seed) - 0.5) * 220.0, (rnd(&mut seed) - 0.5) * 120.0);
            let shape = match i % 3 {
                0 => Shape::Cylinder { radius: 8.0 + rnd(&mut seed) * 20.0, half_height: 10.0 + rnd(&mut seed) * 40.0 },
                1 => Shape::Box(Vec3::new(5.0 + rnd(&mut seed) * 15.0, 5.0 + rnd(&mut seed) * 15.0, 5.0 + rnd(&mut seed) * 15.0)),
                _ => Shape::POINT,
            };
            let d = Vec3::new((rnd(&mut seed) - 0.5) * 80.0, (rnd(&mut seed) - 0.5) * 80.0, (rnd(&mut seed) - 0.5) * 80.0);
            let fresh = TriMesh::new(tris.clone()); // scans for its first queries
            assert_eq!(key(fresh.trace(p, p + d, &shape)), key(warm.trace(p, p + d, &shape)), "trace {p} {d} {shape:?}");
            let fresh = TriMesh::new(tris.clone());
            let o_scan = fresh.overlaps(p, &shape);
            let o_bvh = warm.overlaps(p, &shape);
            let pen = warm.penetration(p, &shape).is_some();
            assert_eq!((o_scan, o_bvh), (pen, pen), "overlaps {p} {shape:?}");
            hits += pen as u32;
            misses += !pen as u32;
        }
        assert!(hits > 200 && misses > 200, "both outcomes covered ({hits} / {misses})");
    }
}

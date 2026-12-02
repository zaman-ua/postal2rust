//! Geometry primitives: axis-aligned boxes and an exact swept box versus triangle test.
//!
//! The swept test uses the separating axis theorem over time: for a convex shape translating
//! linearly against a static triangle, the set of times at which they overlap is the intersection
//! of the per-axis overlap intervals. The axis set is the triangle normal, the shape's face
//! normals, every shape-edge x triangle-edge product and the three in-plane edge normals (the
//! last three keep the test exact when the shape has zero extent, i.e. for line traces).
//!
//! Shapes: an axis-aligned box (what UE2 uses for actor-vs-world traces, extent = radius,
//! radius, half height) and an upright cylinder approximated by a regular prism whose polygon
//! circumscribes the circle.

use glam::Vec3;

/// Number of sides of the prism that stands in for a collision cylinder.
pub const CYL_SIDES: usize = 16;

/// A convex collision shape centred on the trace position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Axis-aligned box with the given half extent (zero = a line trace).
    Box(Vec3),
    /// Upright cylinder.
    Cylinder { radius: f32, half_height: f32 },
}

impl Shape {
    pub const POINT: Shape = Shape::Box(Vec3::ZERO);

    /// Half extent of the shape's bounding box.
    pub fn extent(&self) -> Vec3 {
        match *self {
            Shape::Box(e) => e,
            Shape::Cylinder { radius, half_height } => Vec3::new(radius / cyl_cos(), radius / cyl_cos(), half_height),
        }
    }

    /// An upper bound of [`Self::radius_along`] that is cheaper to get (the cylinder's horizontal width is at most its
    /// circumscribed radius times the horizontal length of the axis).
    #[inline]
    fn radius_bound(&self, a: Vec3) -> f32 {
        match *self {
            Shape::Box(e) => e.x * a.x.abs() + e.y * a.y.abs() + e.z * a.z.abs(),
            Shape::Cylinder { radius, half_height } => (half_height * a.z.abs() + radius / cyl_cos() * (a.x * a.x + a.y * a.y).sqrt()) * 1.0001,
        }
    }

    /// Half width of the shape projected on unit axis `a`.
    fn radius_along(&self, a: Vec3) -> f32 {
        match *self {
            Shape::Box(e) => e.x * a.x.abs() + e.y * a.y.abs() + e.z * a.z.abs(),
            Shape::Cylinder { radius, half_height } => {
                let r = radius / cyl_cos();
                half_height * a.z.abs() + r * cyl_max_abs(a.x, a.y)
            }
        }
    }

    /// Face normals and edge directions (axes; sign does not matter). They depend only on the kind of shape, not on its size, so
    /// they are built once (every trace used to allocate and fill both lists, 3.5% of a pathfinding search).
    pub(crate) fn features(&self) -> (&'static [Vec3], &'static [Vec3]) {
        type Feat = (Vec<Vec3>, Vec<Vec3>);
        static BOX: std::sync::OnceLock<Feat> = std::sync::OnceLock::new();
        static CYL: std::sync::OnceLock<Feat> = std::sync::OnceLock::new();
        let f = match self {
            Shape::Box(_) => BOX.get_or_init(|| (vec![Vec3::X, Vec3::Y, Vec3::Z], vec![Vec3::X, Vec3::Y, Vec3::Z])),
            Shape::Cylinder { .. } => CYL.get_or_init(|| {
                let half = std::f32::consts::PI / CYL_SIDES as f32;
                // Side normals point between vertices; ring edges run perpendicular to them.
                let mut faces = vec![Vec3::Z];
                let mut edges = vec![Vec3::Z];
                for (c, s) in cyl_dirs(half).into_iter().take(CYL_SIDES / 2) {
                    faces.push(Vec3::new(c, s, 0.0));
                    edges.push(Vec3::new(-s, c, 0.0));
                }
                (faces, edges)
            }),
        };
        (&f.0, &f.1)
    }
}

/// `max over the prism's vertex directions d of |a.x * d.0 + a.y * d.1|`, the horizontal half width of the prism along
/// (a.x, a.y). Same value, bit for bit, as taking the maximum over all `CYL_SIDES` directions (`cyl_max_abs_ref`), but
/// only the directions next to the axis (and to its opposite, whose table entries differ in the last bit) are evaluated.
#[inline]
fn cyl_max_abs(x: f32, y: f32) -> f32 {
    const _: () = assert!(CYL_SIDES == 16);
    let t = cyl_table();
    // Sector (0..=4 steps of 22.5 degrees) of the axis folded into the first quadrant, by tangent thresholds.
    let (ax, ay) = (x.abs(), y.abs());
    let m = if ay <= 0.198912367 * ax {
        0
    } else if ay <= 0.668178638 * ax {
        1
    } else if ay <= 1.496605763 * ax {
        2
    } else if ay <= 5.027339492 * ax {
        3
    } else {
        4
    };
    let k = match (x < 0.0, y < 0.0) {
        (false, false) => m,
        (true, false) => 8 - m,
        (true, true) => 8 + m,
        (false, true) => (16 - m) & 15,
    };
    let mut best = 0.0f32;
    for j in [k + 15, k, k + 1, k + 7, k + 8, k + 9] {
        let (c, s) = t[j & 15];
        best = best.max((x * c + y * s).abs());
    }
    best
}

/// The reference for [`cyl_max_abs`] (tests).
#[cfg(test)]
fn cyl_max_abs_ref(x: f32, y: f32) -> f32 {
    cyl_dirs(std::hint::black_box(0.0)).map(|(c, s)| (x * c + y * s).abs()).into_iter().fold(0.0f32, f32::max)
}

fn cyl_table() -> &'static [(f32, f32); CYL_SIDES] {
    static T: std::sync::OnceLock<[(f32, f32); CYL_SIDES]> = std::sync::OnceLock::new();
    T.get_or_init(|| cyl_dirs(std::hint::black_box(0.0)))
}

fn cyl_cos() -> f32 {
    (std::f32::consts::PI / CYL_SIDES as f32).cos()
}

/// (cos, sin) of the prism vertex directions, rotated by `offset`.
fn cyl_dirs(offset: f32) -> [(f32, f32); CYL_SIDES] {
    std::array::from_fn(|k| {
        let t = offset + k as f32 * std::f32::consts::TAU / CYL_SIDES as f32;
        (t.cos(), t.sin())
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb { min: Vec3::splat(f32::INFINITY), max: Vec3::splat(f32::NEG_INFINITY) };

    pub fn from_points(pts: &[Vec3]) -> Self {
        let mut b = Self::EMPTY;
        for p in pts {
            b.grow(*p);
        }
        b
    }

    pub fn grow(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn union(self, o: Aabb) -> Aabb {
        Aabb { min: self.min.min(o.min), max: self.max.max(o.max) }
    }

    pub fn overlaps(&self, o: &Aabb) -> bool {
        self.min.cmple(o.max).all() && self.max.cmpge(o.min).all()
    }

    pub fn expand(self, e: Vec3) -> Aabb {
        Aabb { min: self.min - e, max: self.max + e }
    }

    pub fn is_valid(&self) -> bool {
        self.min.cmple(self.max).all()
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Bounds of a box of half extent `e` swept from `a` to `b`.
    pub fn swept(a: Vec3, b: Vec3, e: Vec3) -> Aabb {
        Aabb { min: a.min(b) - e, max: a.max(b) + e }
    }
}

/// Result of a swept box against one triangle.
#[derive(Clone, Copy, Debug)]
pub struct TriHit {
    /// Fraction of the motion at first contact (0 when the box starts overlapping).
    pub t: f32,
    /// Contact normal, pointing from the triangle toward the box.
    pub normal: Vec3,
    /// The box already overlapped the triangle at t = 0.
    pub start_solid: bool,
    /// For start-solid hits: distance to push the box along `normal` to separate.
    pub depth: f32,
}

/// Sweeps a box (centre `c`, half extent `e`) by `d` against triangle `tri`.
pub fn sweep_box_tri(c: Vec3, e: Vec3, d: Vec3, tri: &[Vec3; 3]) -> Option<TriHit> {
    sweep_shape_tri(c, &Shape::Box(e), d, tri)
}

/// Sweeps `shape` (centred at `c`) by `d` against triangle `tri`.
pub fn sweep_shape_tri(c: Vec3, shape: &Shape, d: Vec3, tri: &[Vec3; 3]) -> Option<TriHit> {
    let (faces, sedges) = shape.features();
    sweep_impl(c, shape, &faces, &sedges, d, tri, f32::INFINITY)
}

/// Same as [`sweep_shape_tri`] with the shape features precomputed (hot loop).
///
/// `limit` is the contact time of the best hit found so far in the same trace (`INFINITY` for none): a triangle whose contact time
/// would be later than it cannot become the nearest, so the test stops at the first axis that already puts the entry beyond `limit`
/// (and then answers `None`). The nearest hit of a trace is the same, bit for bit; only triangles behind it are skipped sooner.
#[inline]
pub(crate) fn sweep_impl(c: Vec3, shape: &Shape, faces: &[Vec3], sedges: &[Vec3], d: Vec3, tri: &[Vec3; 3], limit: f32) -> Option<TriHit> {
    sweep_core(c, shape, faces, sedges, d, tri, true, limit)
}

/// `prefilter` skips the 16+ separating axes for triangles whose plane the shape never reaches during
/// the sweep (almost every candidate of a long line trace). The test only rejects what the full test
/// would reject (conservative margin), so the results are bit-identical; `false` runs the full test.
#[allow(clippy::too_many_arguments)]
pub(crate) fn sweep_core(c: Vec3, shape: &Shape, faces: &[Vec3], sedges: &[Vec3], d: Vec3, tri: &[Vec3; 3], prefilter: bool, limit: f32) -> Option<TriHit> {
    let v = [tri[0] - c, tri[1] - c, tri[2] - c];
    let edges = [v[1] - v[0], v[2] - v[1], v[0] - v[2]];
    let n = edges[0].cross(edges[1]);
    if n.length_squared() < 1e-10 {
        return None;
    }
    if prefilter {
        // Signed distances of the start and end centres from the triangle's plane, times |n|, against the
        // shape's reach along the normal (also times |n|). Both beyond the reach on one side: no contact.
        let p = v[0].dot(n);
        let sn = d.dot(n);
        // Most candidates are far from the swept shape's reach: a cheap upper bound of the reach already rejects them, with the
        // same answer as the exact one (a bound at least as large can only reject what the exact value rejects).
        let rb = shape.radius_bound(n);
        let reach_b = rb + 1e-3 * (p.abs() + sn.abs() + rb);
        if (p > reach_b && p - sn > reach_b) || (p < -reach_b && p - sn < -reach_b) {
            return None;
        }
        let rn = shape.radius_along(n);
        let reach = rn + 1e-3 * (p.abs() + sn.abs() + rn);
        if (p > reach && p - sn > reach) || (p < -reach && p - sn < -reach) {
            return None;
        }
        // A line (no extent): where it crosses the plane it must be inside the triangle. Rejects only
        // when the crossing is outside an edge by more than 1e-3 of the triangle's scale, far beyond
        // what the full test's rounding could accept.
        if matches!(shape, Shape::Box(e) if *e == Vec3::ZERO) {
            let (nn, dd) = (n.length_squared(), d.length_squared());
            if sn * sn > 1e-12 * nn * dd {
                let q = d * (p / sn);
                for i in 0..3 {
                    let (e, w) = (edges[i], q - v[i]);
                    let cc = e.cross(w).dot(n);
                    if cc < 0.0 && cc * cc > 1e-6 * nn * e.length_squared() * (w.length_squared() + e.length_squared()) {
                        return None;
                    }
                }
            }
        }
    }
    let mut enter = f32::NEG_INFINITY;
    let mut exit = f32::INFINITY;
    let mut enter_n = Vec3::ZERO;
    let mut min_pen = f32::INFINITY;
    let mut pen_n = Vec3::ZERO;

    // Returns false as soon as the axis proves the pair never overlaps during the sweep.
    let mut axis = |a: Vec3| -> bool {
        let l2 = a.length_squared();
        if l2 < 1e-12 {
            return true;
        }
        let a = a / l2.sqrt();
        let (p0, p1, p2) = (v[0].dot(a), v[1].dot(a), v[2].dot(a));
        let tmin = p0.min(p1).min(p2);
        let tmax = p0.max(p1).max(p2);
        let r = shape.radius_along(a);
        let s = d.dot(a);
        // Penetration at t = 0 if overlapping: push along -a by (r - tmin) or along +a by (tmax + r).
        let (o_pos, o_neg) = (r - tmin, tmax + r);
        if o_pos < o_neg {
            if o_pos < min_pen {
                min_pen = o_pos;
                pen_n = -a;
            }
        } else if o_neg < min_pen {
            min_pen = o_neg;
            pen_n = a;
        }
        if s.abs() < 1e-9 {
            return tmin <= r && tmax >= -r;
        }
        let t1 = (tmin - r) / s;
        let t2 = (tmax + r) / s;
        let (te, tx) = if t1 < t2 { (t1, t2) } else { (t2, t1) };
        if te > enter {
            enter = te;
            enter_n = if s > 0.0 { -a } else { a };
        }
        exit = exit.min(tx);
        // `enter` only grows along the axes: beyond `limit` now means beyond it at the end (and then `t = enter > limit >= 0`).
        enter <= exit && enter <= 1.0 && exit >= 0.0 && enter <= limit
    };

    if !axis(n) {
        return None;
    }
    for b in faces {
        if !axis(*b) {
            return None;
        }
    }
    for ed in &edges {
        for b in sedges {
            if !axis(ed.cross(*b)) {
                return None;
            }
        }
        if !axis(n.cross(*ed)) {
            return None;
        }
    }
    if enter > exit || enter > 1.0 || exit < 0.0 {
        return None;
    }
    if enter < 0.0 {
        // Overlapping at the start. Moving out along the push-out direction is allowed.
        if d.dot(pen_n) > 0.0 {
            return None;
        }
        return Some(TriHit { t: 0.0, normal: pen_n, start_solid: true, depth: min_pen.max(0.0) });
    }
    Some(TriHit { t: enter, normal: enter_n, start_solid: false, depth: 0.0 })
}

/// The 12 triangles of an axis-aligned box.
pub fn box_triangles(b: &Aabb) -> Vec<[Vec3; 3]> {
    let c = |i: u32| Vec3::new(if i & 1 != 0 { b.max.x } else { b.min.x }, if i & 2 != 0 { b.max.y } else { b.min.y }, if i & 4 != 0 { b.max.z } else { b.min.z });
    let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let mut out = Vec::with_capacity(12);
    for f in faces {
        out.push([c(f[0]), c(f[1]), c(f[2])]);
        out.push([c(f[0]), c(f[2]), c(f[3])]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rnd(s: &mut u64) -> f32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 40) as f32) / (1u64 << 24) as f32
    }

    /// The plane prefilter must not change any result: same hit or miss, bit for bit.
    #[test]
    fn prefilter_is_bit_identical() {
        let mut seed = 99u64;
        let (mut hits, mut skipped) = (0, 0);
        for i in 0..200_000 {
            let mut p = |s: &mut u64, k: f32| Vec3::new((rnd(s) - 0.5) * k, (rnd(s) - 0.5) * k, (rnd(s) - 0.5) * k);
            let tri = [p(&mut seed, 400.0), p(&mut seed, 400.0), p(&mut seed, 400.0)];
            let c = p(&mut seed, 300.0);
            let d = if i % 3 == 0 { p(&mut seed, 20.0) } else { p(&mut seed, 600.0) };
            let shape = match i % 4 {
                0 => Shape::POINT,
                1 => Shape::Box(Vec3::new(10.0 + rnd(&mut seed) * 30.0, 10.0 + rnd(&mut seed) * 30.0, 20.0 + rnd(&mut seed) * 40.0)),
                2 => Shape::Cylinder { radius: 10.0 + rnd(&mut seed) * 30.0, half_height: 20.0 + rnd(&mut seed) * 40.0 },
                _ => Shape::Box(Vec3::splat(0.01)),
            };
            // Every fifth case: a line through a point close to the triangle's edges (inside or just outside).
            let (c, d, shape) = if i % 5 == 4 {
                let (u, v) = (rnd(&mut seed) * 1.04 - 0.02, rnd(&mut seed) * 1.04 - 0.02);
                let target = tri[0] + (tri[1] - tri[0]) * u + (tri[2] - tri[0]) * v;
                let dir = p(&mut seed, 2.0).normalize_or_zero() * (10.0 + rnd(&mut seed) * 300.0);
                (target - dir * (0.2 + rnd(&mut seed) * 0.8), dir * 2.0, Shape::POINT)
            } else {
                (c, d, shape)
            };
            let (faces, sedges) = shape.features();
            let full = sweep_core(c, &shape, &faces, &sedges, d, &tri, false, f32::INFINITY);
            let fast = sweep_core(c, &shape, &faces, &sedges, d, &tri, true, f32::INFINITY);
            let key = |h: &Option<TriHit>| h.map(|h| (h.t.to_bits(), h.normal.to_array().map(f32::to_bits), h.start_solid, h.depth.to_bits()));
            assert_eq!(key(&full), key(&fast), "differs for {shape:?} c {c} d {d} tri {tri:?}");
            hits += full.is_some() as u32;
            skipped += full.is_none() as u32;
            // With a `limit` (the time of a nearer hit already found): the same hit when it is not later than the limit, none when it is.
            for limit in [0.0, 0.1, 0.5, 0.99, 1.0, f32::INFINITY] {
                let lim = sweep_core(c, &shape, &faces, &sedges, d, &tri, true, limit);
                let want = full.filter(|h| h.t <= limit);
                assert_eq!(key(&lim), key(&want), "limit {limit} differs for {shape:?} c {c} d {d} tri {tri:?}");
            }
        }
        assert!(hits > 1000 && skipped > 1000, "the test must cover both outcomes ({hits} hits, {skipped} misses)");
    }

    fn floor() -> [Vec3; 3] {
        [Vec3::new(-100.0, -100.0, 0.0), Vec3::new(100.0, -100.0, 0.0), Vec3::new(0.0, 100.0, 0.0)]
    }

    #[test]
    fn box_falls_onto_floor() {
        let h = sweep_box_tri(Vec3::new(0.0, 0.0, 100.0), Vec3::new(10.0, 10.0, 20.0), Vec3::new(0.0, 0.0, -200.0), &floor()).unwrap();
        assert!(!h.start_solid);
        assert!((h.t - 0.4).abs() < 1e-4, "t={}", h.t);
        assert!((h.normal - Vec3::Z).length() < 1e-4);
    }

    #[test]
    fn line_misses_outside_edge() {
        // A point passing just outside the triangle's slanted edge must not hit.
        let h = sweep_box_tri(Vec3::new(60.0, 10.0, 10.0), Vec3::ZERO, Vec3::new(0.0, 0.0, -20.0), &floor());
        assert!(h.is_none());
        let h = sweep_box_tri(Vec3::new(0.0, 0.0, 10.0), Vec3::ZERO, Vec3::new(0.0, 0.0, -20.0), &floor()).unwrap();
        assert!((h.t - 0.5).abs() < 1e-4);
    }

    #[test]
    fn start_solid_reports_push_out() {
        let h = sweep_box_tri(Vec3::new(0.0, 0.0, 5.0), Vec3::new(10.0, 10.0, 20.0), Vec3::new(0.0, 0.0, -1.0), &floor()).unwrap();
        assert!(h.start_solid);
        assert!((h.depth - 15.0).abs() < 1e-3);
        assert!((h.normal - Vec3::Z).length() < 1e-4);
        // Moving away is allowed.
        assert!(sweep_box_tri(Vec3::new(0.0, 0.0, 5.0), Vec3::new(10.0, 10.0, 20.0), Vec3::new(0.0, 0.0, 30.0), &floor()).is_none());
    }

    #[test]
    fn sliding_parallel_does_not_hit() {
        let h = sweep_box_tri(Vec3::new(0.0, 0.0, 20.1), Vec3::new(10.0, 10.0, 20.0), Vec3::new(50.0, 0.0, 0.0), &floor());
        assert!(h.is_none());
    }

    #[test]
    fn cylinder_misses_box_corner_region() {
        // A wall corner at 45 degrees: the box (corner reaches r*sqrt2) hits, the cylinder does not.
        // Wall plane x + y = 30, at distance 21.21 from the origin.
        let wall = [Vec3::new(50.0, -20.0, -50.0), Vec3::new(50.0, -20.0, 50.0), Vec3::new(-20.0, 50.0, 0.0)];
        let c = Vec3::ZERO;
        let d = Vec3::new(0.5, 0.5, 0.0);
        let cyl = Shape::Cylinder { radius: 20.0, half_height: 10.0 };
        assert!(sweep_shape_tri(c, &cyl, d, &wall).is_none());
        assert!(sweep_shape_tri(c, &Shape::Box(Vec3::new(20.0, 20.0, 10.0)), d, &wall).is_some());
        // Moving further, the cylinder hits close to radius 20 from the plane.
        let h = sweep_shape_tri(c, &cyl, Vec3::new(10.0, 10.0, 0.0), &wall).unwrap();
        let moved = 14.142 * h.t; // distance along the plane normal
        let gap = 21.213 - moved;
        assert!((20.0..20.5).contains(&gap), "gap {gap}");
    }
}

#[cfg(test)]
mod cyl_tests {
    use super::*;

    #[test]
    fn cyl_max_abs_matches_all_directions() {
        let mut rng = 0x2545F4914F6CDD1Du64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64
        };
        let mut worst = 0u32;
        for i in 0..3_000_000 {
            // Random directions, plus axes exactly on and next to the sector boundaries and the axes themselves.
            let (x, y) = if i % 3 == 0 {
                let a = (next() * 2.0 - 1.0) as f32 * std::f32::consts::PI;
                let l = (0.001 + next() * 3.0) as f32;
                (a.cos() * l, a.sin() * l)
            } else if i % 3 == 1 {
                let k = (next() * 32.0).floor() as f32;
                let a = (k * 11.25_f32).to_radians() + ((next() - 0.5) * 1e-5) as f32;
                (a.cos(), a.sin())
            } else {
                ((next() * 2.0 - 1.0) as f32, if next() < 0.2 { 0.0 } else { (next() * 2.0 - 1.0) as f32 })
            };
            let (a, b) = (cyl_max_abs(x, y), cyl_max_abs_ref(x, y));
            worst = worst.max(a.to_bits().abs_diff(b.to_bits()));
        }
        assert_eq!(worst, 0, "cyl_max_abs differs from the all-directions maximum by {worst} ulp");
    }
}


#[cfg(test)]
mod bound_tests {
    use super::*;

    #[test]
    fn radius_bound_is_an_upper_bound() {
        let mut rng = 0x1234_5678_9ABC_DEF1u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            ((rng >> 11) as f64 / (1u64 << 53) as f64) as f32 * 2.0 - 1.0
        };
        for _ in 0..2_000_000 {
            let a = Vec3::new(next(), next(), next()) * (0.001 + next().abs() * 1000.0);
            for s in [Shape::Cylinder { radius: 20.0 + next().abs() * 30.0, half_height: 10.0 + next().abs() * 60.0 }, Shape::Box(Vec3::new(5.0 + next().abs() * 40.0, 5.0 + next().abs() * 40.0, 5.0 + next().abs() * 40.0))] {
                assert!(s.radius_bound(a) >= s.radius_along(a), "{s:?} {a:?}");
            }
        }
    }
}

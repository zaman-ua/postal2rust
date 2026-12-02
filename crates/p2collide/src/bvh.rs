//! Bounding volume hierarchy over triangles (binned surface-area heuristic).
//!
//! The order the queries report primitives in depends on the tree, so callers that keep "the nearest hit" must not let ties
//! (the same contact time from two triangles) depend on that order: they prefer the lower primitive index.

use crate::geom::Aabb;
use glam::Vec3;

#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    /// Leaf: first primitive in `order`; inner: index of the left child (right = left + 1).
    first: u32,
    /// Leaf primitive count (0 = inner node).
    count: u32,
}

#[derive(Default)]
pub struct Bvh {
    nodes: Vec<Node>,
    /// Primitive indices, grouped by leaf.
    order: Vec<u32>,
}

const LEAF: usize = 4;
/// Candidate split planes per axis.
const BINS: usize = 16;
/// Deepest level that may still be split by the heuristic (below it the tree is split at the median), so the traversal stacks
/// (64 entries, one more per level) always suffice.
const MAX_SAH_DEPTH: u32 = 40;

fn area(b: &Aabb) -> f32 {
    let e = b.max - b.min;
    e.x * e.y + e.y * e.z + e.z * e.x
}

impl Bvh {
    /// The tree of a level, traced against all game long: split by the surface-area heuristic.
    pub fn build(tris: &[[Vec3; 3]]) -> Bvh {
        Self::build_with(tris, true)
    }

    /// Median splits: about 2.5x cheaper to build and somewhat looser, for meshes that are placed and queried a handful of times
    /// (a spawned gib or prop that gets its tree on a first busy frame).
    pub fn build_fast(tris: &[[Vec3; 3]]) -> Bvh {
        Self::build_with(tris, false)
    }

    fn build_with(tris: &[[Vec3; 3]], sah: bool) -> Bvh {
        let boxes: Vec<Aabb> = tris.iter().map(|t| Aabb::from_points(t)).collect();
        let centers: Vec<Vec3> = boxes.iter().map(|b| b.center()).collect();
        let mut order: Vec<u32> = (0..tris.len() as u32).collect();
        let mut nodes = vec![Node { bounds: Aabb::EMPTY, first: 0, count: 0 }];
        if !tris.is_empty() {
            let mut stack = vec![(0usize, 0usize, tris.len(), 0u32)];
            while let Some((ni, lo, hi, depth)) = stack.pop() {
                let slice = &mut order[lo..hi];
                let bounds = slice.iter().fold(Aabb::EMPTY, |b, &i| b.union(boxes[i as usize]));
                if hi - lo <= LEAF {
                    nodes[ni] = Node { bounds, first: lo as u32, count: (hi - lo) as u32 };
                    continue;
                }
                let cb = slice.iter().fold(Aabb::EMPTY, |mut b, &i| {
                    b.grow(centers[i as usize]);
                    b
                });
                let ext = cb.max - cb.min;
                let mid = if sah && depth < MAX_SAH_DEPTH { sah_split(slice, &boxes, &centers, &cb, ext) } else { None }.unwrap_or_else(|| {
                    // Median split on the longest axis.
                    let axis = if ext.x >= ext.y && ext.x >= ext.z { 0 } else if ext.y >= ext.z { 1 } else { 2 };
                    let mid = slice.len() / 2;
                    slice.select_nth_unstable_by(mid, |&a, &b| centers[a as usize][axis].total_cmp(&centers[b as usize][axis]));
                    mid
                });
                let left = nodes.len();
                nodes.push(Node { bounds: Aabb::EMPTY, first: 0, count: 0 });
                nodes.push(Node { bounds: Aabb::EMPTY, first: 0, count: 0 });
                nodes[ni] = Node { bounds, first: left as u32, count: 0 };
                stack.push((left, lo, lo + mid, depth + 1));
                stack.push((left + 1, lo + mid, hi, depth + 1));
            }
        }
        Bvh { nodes, order }
    }

    /// Calls `f` for every primitive whose bounds may overlap `b`.
    pub fn query(&self, b: &Aabb, mut f: impl FnMut(u32)) {
        if self.order.is_empty() {
            return;
        }
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let n = &self.nodes[stack[sp] as usize];
            if !n.bounds.overlaps(b) {
                continue;
            }
            if n.count > 0 {
                for &i in &self.order[n.first as usize..(n.first + n.count) as usize] {
                    f(i);
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = n.first;
                stack[sp + 1] = n.first + 1;
                sp += 2;
            }
        }
    }

    /// Calls `f` for every primitive whose bounds, grown by `ext`, the segment `start + d * t`
    /// (t in 0..=1) may touch. Much tighter than [`Self::query`] with the swept box for long
    /// diagonal traces (line of sight, hitscan), whose box can cover most of a level.
    pub fn query_segment(&self, start: Vec3, d: Vec3, ext: Vec3, mut f: impl FnMut(u32)) {
        if self.order.is_empty() {
            return;
        }
        let inv = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        // Box of the whole segment, grown by `ext` and a margin far above the rounding of the slab test below: a node outside it
        // cannot be touched by the segment, so it skips the slab arithmetic (most of the nodes visited fail here); the nodes that
        // pass are decided by the slab test exactly as before, so the primitives and their order are unchanged.
        let end = start + d;
        let margin = ext + Vec3::splat(0.05 + 1e-5 * (start.abs().max_element() + end.abs().max_element()));
        let (qmin, qmax) = (start.min(end) - margin, start.max(end) + margin);
        let hits = |b: &Aabb| {
            if b.min.x > qmax.x || b.min.y > qmax.y || b.min.z > qmax.z || b.max.x < qmin.x || b.max.y < qmin.y || b.max.z < qmin.z {
                return false;
            }
            let (lo, hi) = (b.min - ext - start, b.max + ext - start);
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            for k in 0..3 {
                if d[k] == 0.0 {
                    // Parallel to this slab: inside it or never.
                    if lo[k] > 0.0 || hi[k] < 0.0 {
                        return false;
                    }
                    continue;
                }
                let (a, c) = (lo[k] * inv[k], hi[k] * inv[k]);
                let (a, c) = if a < c { (a, c) } else { (c, a) };
                t0 = t0.max(a);
                t1 = t1.min(c);
                if t0 > t1 {
                    return false;
                }
            }
            true
        };
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let n = &self.nodes[stack[sp] as usize];
            if !hits(&n.bounds) {
                continue;
            }
            if n.count > 0 {
                for &i in &self.order[n.first as usize..(n.first + n.count) as usize] {
                    f(i);
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = n.first;
                stack[sp + 1] = n.first + 1;
                sp += 2;
            }
        }
    }

    /// [`Self::query`] that stops as soon as `f` answers true; returns whether it did.
    pub fn query_any(&self, b: &Aabb, mut f: impl FnMut(u32) -> bool) -> bool {
        if self.order.is_empty() {
            return false;
        }
        let mut stack = [0u32; 64];
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let n = &self.nodes[stack[sp] as usize];
            if !n.bounds.overlaps(b) {
                continue;
            }
            if n.count > 0 {
                for &i in &self.order[n.first as usize..(n.first + n.count) as usize] {
                    if f(i) {
                        return true;
                    }
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = n.first;
                stack[sp + 1] = n.first + 1;
                sp += 2;
            }
        }
        false
    }

    /// Like [`Self::query_segment`] for finding the nearest contact: nodes are visited nearest first (by where the segment enters
    /// their box), and a node whose entry lies beyond `limit` (the contact time of the nearest hit found so far, fraction of `d`;
    /// the caller lowers it as hits come in) is skipped with everything below it, since nothing inside can be touched before the
    /// segment gets there. Primitives come in a different order from `query_segment`, and fewer of them.
    pub fn query_segment_nearest(&self, start: Vec3, d: Vec3, ext: Vec3, limit: &std::cell::Cell<f32>, mut f: impl FnMut(u32)) {
        // Rounding slack on the entry times, far above the error of the slab arithmetic (a skipped primitive is later than `limit`).
        const SLACK: f32 = 1e-3;
        if self.order.is_empty() {
            return;
        }
        let inv = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        let end = start + d;
        let margin = ext + Vec3::splat(0.05 + 1e-5 * (start.abs().max_element() + end.abs().max_element()));
        let (qmin, qmax) = (start.min(end) - margin, start.max(end) + margin);
        // Where the segment enters the box (grown by `ext`), None if it misses it.
        let entry = |b: &Aabb| -> Option<f32> {
            if b.min.x > qmax.x || b.min.y > qmax.y || b.min.z > qmax.z || b.max.x < qmin.x || b.max.y < qmin.y || b.max.z < qmin.z {
                return None;
            }
            let (lo, hi) = (b.min - ext - start, b.max + ext - start);
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            for k in 0..3 {
                if d[k] == 0.0 {
                    if lo[k] > 0.0 || hi[k] < 0.0 {
                        return None;
                    }
                    continue;
                }
                let (a, c) = (lo[k] * inv[k], hi[k] * inv[k]);
                let (a, c) = if a < c { (a, c) } else { (c, a) };
                t0 = t0.max(a);
                t1 = t1.min(c);
                if t0 > t1 {
                    return None;
                }
            }
            Some(t0)
        };
        let Some(t_root) = entry(&self.nodes[0].bounds) else { return };
        let mut stack = [(0u32, 0.0f32); 64];
        stack[0] = (0, t_root);
        let mut sp = 1;
        while sp > 0 {
            sp -= 1;
            let (ni, t0) = stack[sp];
            if t0 > limit.get() + SLACK {
                continue;
            }
            let n = &self.nodes[ni as usize];
            if n.count > 0 {
                for &i in &self.order[n.first as usize..(n.first + n.count) as usize] {
                    f(i);
                }
            } else if sp + 2 <= stack.len() {
                let (l, r) = (n.first, n.first + 1);
                match (entry(&self.nodes[l as usize].bounds), entry(&self.nodes[r as usize].bounds)) {
                    (Some(a), Some(b)) => {
                        // The nearer child is pushed last, so it comes off first.
                        if a <= b {
                            stack[sp] = (r, b);
                            stack[sp + 1] = (l, a);
                        } else {
                            stack[sp] = (l, a);
                            stack[sp + 1] = (r, b);
                        }
                        sp += 2;
                    }
                    (Some(a), None) => {
                        stack[sp] = (l, a);
                        sp += 1;
                    }
                    (None, Some(b)) => {
                        stack[sp] = (r, b);
                        sp += 1;
                    }
                    (None, None) => {}
                }
            }
        }
    }

    pub fn bounds(&self) -> Aabb {
        self.nodes.first().map(|n| n.bounds).unwrap_or(Aabb::EMPTY)
    }
}

/// Partitions `slice` in place at the cheapest of the binned split planes (cost: surface area times primitive count of both
/// sides) over the three axes; returns the size of the left part, or None when no plane separates the primitives.
fn sah_split(slice: &mut [u32], boxes: &[Aabb], centers: &[Vec3], cb: &Aabb, ext: Vec3) -> Option<usize> {
    let mut best: Option<(f32, usize, usize)> = None; // (cost, axis, first bin of the right side)
    for axis in 0..3 {
        if ext[axis] <= 0.0 {
            continue;
        }
        let scale = BINS as f32 / ext[axis];
        let bin = |i: u32| (((centers[i as usize][axis] - cb.min[axis]) * scale) as usize).min(BINS - 1);
        let mut count = [0usize; BINS];
        let mut bb = [Aabb::EMPTY; BINS];
        for &i in slice.iter() {
            let k = bin(i);
            count[k] += 1;
            bb[k] = bb[k].union(boxes[i as usize]);
        }
        // Cost of the left side for every plane, then of the right side from the other end.
        let mut left = [0.0f32; BINS];
        let (mut acc, mut n) = (Aabb::EMPTY, 0usize);
        for k in 0..BINS - 1 {
            acc = acc.union(bb[k]);
            n += count[k];
            left[k] = if n > 0 { area(&acc) * n as f32 } else { f32::INFINITY };
        }
        let (mut acc, mut n) = (Aabb::EMPTY, 0usize);
        for k in (1..BINS).rev() {
            acc = acc.union(bb[k]);
            n += count[k];
            if n == 0 || left[k - 1] == f32::INFINITY {
                continue;
            }
            let cost = left[k - 1] + area(&acc) * n as f32;
            if best.is_none_or(|b| cost < b.0) {
                best = Some((cost, axis, k));
            }
        }
    }
    let (_, axis, split) = best?;
    let scale = BINS as f32 / ext[axis];
    let right = |i: u32| (((centers[i as usize][axis] - cb.min[axis]) * scale) as usize).min(BINS - 1) >= split;
    let (mut a, mut b) = (0usize, slice.len());
    while a < b {
        if !right(slice[a]) {
            a += 1;
        } else {
            b -= 1;
            slice.swap(a, b);
        }
    }
    (a > 0 && a < slice.len()).then_some(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rnd(s: &mut u64) -> f32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((*s >> 40) as f32) / (1u64 << 24) as f32
    }

    /// The segment query as it was before the box pre-test: only the slab test.
    fn query_segment_slabs(b: &Bvh, start: Vec3, d: Vec3, ext: Vec3, mut f: impl FnMut(u32)) {
        let inv = Vec3::new(1.0 / d.x, 1.0 / d.y, 1.0 / d.z);
        let hits = |b: &Aabb| {
            let (lo, hi) = (b.min - ext - start, b.max + ext - start);
            let (mut t0, mut t1) = (0.0f32, 1.0f32);
            for k in 0..3 {
                if d[k] == 0.0 {
                    if lo[k] > 0.0 || hi[k] < 0.0 {
                        return false;
                    }
                    continue;
                }
                let (a, c) = (lo[k] * inv[k], hi[k] * inv[k]);
                let (a, c) = if a < c { (a, c) } else { (c, a) };
                t0 = t0.max(a);
                t1 = t1.min(c);
                if t0 > t1 {
                    return false;
                }
            }
            true
        };
        let mut stack = vec![0u32];
        while let Some(i) = stack.pop() {
            let n = &b.nodes[i as usize];
            if !hits(&n.bounds) {
                continue;
            }
            if n.count > 0 {
                for &p in &b.order[n.first as usize..(n.first + n.count) as usize] {
                    f(p);
                }
            } else {
                stack.push(n.first);
                stack.push(n.first + 1);
            }
        }
    }

    #[test]
    fn segment_query_visits_the_same_primitives_in_the_same_order() {
        let mut seed = 7u64;
        // Triangles of mixed sizes: small ones and large, overlapping ground-like ones, far from the origin as well.
        let tris: Vec<[Vec3; 3]> = (0..4000)
            .map(|i| {
                let big = i % 17 == 0;
                let c = Vec3::new((rnd(&mut seed) - 0.5) * 20000.0, (rnd(&mut seed) - 0.5) * 20000.0, (rnd(&mut seed) - 0.5) * 2000.0) + Vec3::splat(if i % 5 == 0 { 15000.0 } else { 0.0 });
                let s = if big { 3000.0 } else { 80.0 };
                let p = |seed: &mut u64| c + Vec3::new((rnd(seed) - 0.5) * s, (rnd(seed) - 0.5) * s, (rnd(seed) - 0.5) * s * 0.1);
                [p(&mut seed), p(&mut seed), p(&mut seed)]
            })
            .collect();
        let bvh = Bvh::build(&tris);
        let mut visited = 0usize;
        for i in 0..20000 {
            let t = &tris[(rnd(&mut seed) * tris.len() as f32) as usize % tris.len()];
            let start = t[0] + Vec3::new((rnd(&mut seed) - 0.5) * 200.0, (rnd(&mut seed) - 0.5) * 200.0, (rnd(&mut seed) - 0.5) * 200.0);
            let d = match i % 4 {
                0 => Vec3::new((rnd(&mut seed) - 0.5) * 200.0, (rnd(&mut seed) - 0.5) * 200.0, 0.0),
                1 => Vec3::new(0.0, 0.0, -(rnd(&mut seed)) * 300.0),
                2 => Vec3::new((rnd(&mut seed) - 0.5) * 5000.0, (rnd(&mut seed) - 0.5) * 5000.0, (rnd(&mut seed) - 0.5) * 800.0),
                _ => Vec3::ZERO,
            };
            let ext = if i % 3 == 0 { Vec3::splat(0.01) } else { Vec3::new(22.0, 22.0, 44.0) };
            let (mut a, mut b) = (Vec::new(), Vec::new());
            bvh.query_segment(start, d, ext, |p| a.push(p));
            query_segment_slabs(&bvh, start, d, ext, |p| b.push(p));
            assert_eq!(a, b, "start {start} d {d} ext {ext}");
            visited += a.len();
        }
        assert!(visited > 10000, "the queries must find something ({visited})");
    }

    fn scene(seed: &mut u64, n: usize) -> Vec<[Vec3; 3]> {
        (0..n)
            .map(|i| {
                let big = i % 17 == 0;
                let c = Vec3::new((rnd(seed) - 0.5) * 20000.0, (rnd(seed) - 0.5) * 20000.0, (rnd(seed) - 0.5) * 2000.0);
                let s = if big { 3000.0 } else { 80.0 };
                let p = |seed: &mut u64| c + Vec3::new((rnd(seed) - 0.5) * s, (rnd(seed) - 0.5) * s, (rnd(seed) - 0.5) * s * 0.1);
                [p(seed), p(seed), p(seed)]
            })
            .collect()
    }

    /// Every primitive is in exactly one leaf, and a box query reports all that overlap it (and none twice).
    #[test]
    fn box_query_finds_every_overlapping_primitive() {
        let mut seed = 11u64;
        let tris = scene(&mut seed, 3000);
        let bvh = Bvh::build(&tris);
        let mut sorted = bvh.order.clone();
        sorted.sort_unstable();
        assert!(sorted.iter().enumerate().all(|(i, &p)| p as usize == i), "the order is a permutation");
        for _ in 0..500 {
            let c = Vec3::new((rnd(&mut seed) - 0.5) * 20000.0, (rnd(&mut seed) - 0.5) * 20000.0, (rnd(&mut seed) - 0.5) * 2000.0);
            let h = Vec3::splat(10.0 + rnd(&mut seed) * 800.0);
            let q = Aabb { min: c - h, max: c + h };
            let mut got = Vec::new();
            bvh.query(&q, |i| got.push(i));
            let mut uniq = got.clone();
            uniq.sort_unstable();
            uniq.dedup();
            assert_eq!(uniq.len(), got.len(), "no primitive twice");
            for (i, t) in tris.iter().enumerate() {
                if Aabb::from_points(t).overlaps(&q) {
                    assert!(got.contains(&(i as u32)), "primitive {i} overlaps the box but was not reported");
                }
            }
        }
    }

    /// Primitives spread out geometrically make every split peel off one; the depth bound keeps the tree within the traversal stacks.
    #[test]
    fn skewed_scene_stays_within_the_traversal_stack() {
        let tris: Vec<[Vec3; 3]> = (0..3000)
            .map(|i| {
                let x = 1.01f32.powi(i % 1500) + (i / 1500) as f32 * 0.25;
                [Vec3::new(x, 0.0, 0.0), Vec3::new(x + 0.1, 1.0, 0.0), Vec3::new(x, 0.0, 1.0)]
            })
            .collect();
        let bvh = Bvh::build(&tris);
        let q = Aabb { min: Vec3::splat(-1.0), max: Vec3::splat(1.0e9) };
        let mut n = 0;
        bvh.query(&q, |_| n += 1);
        assert_eq!(n, tris.len(), "all primitives are reachable");
        let mut m = 0;
        bvh.query_segment(Vec3::new(-1.0, 0.5, 0.5), Vec3::new(1.0e9, 0.0, 0.0), Vec3::splat(1.0), |_| m += 1);
        assert_eq!(m, tris.len());
    }
}

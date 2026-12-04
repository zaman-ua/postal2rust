//! Smoother skinned meshes: one level of curved (PN-triangle) subdivision, done once at load.
//!
//! Every triangle becomes four. Original vertices stay where they are; each edge gets a new
//! vertex on the cubic curve the two end normals describe (the PN-triangle edge midpoint), so
//! silhouettes of heads, arms and legs round off without the mesh shrinking.
//!
//! - The curve uses normals averaged over all vertices at the same position (UV seams split
//!   vertices), and new edge points are keyed by position, so both sides of a seam get the same
//!   point: no cracks.
//! - Positions whose vertices disagree on the normal by more than [`HARD_DEG`] are hard corners
//!   (box edges, collars): they do not bend the edges that meet there.
//! - Uv, normal and bone influences of a new vertex are the mean of the edge's two vertices.
use crate::model::SkinSection;
type HashMap<K, V> = std::collections::HashMap<K, V, foldhash::fast::FixedState>;

/// Vertices at one position whose normals differ more than this from their mean are a crease.
const HARD_DEG: f32 = 35.0;
/// The curve may move an edge point at most this fraction of the edge length.
const MAX_BULGE: f32 = 0.2;

type V3 = [f32; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 1e-12 { [a[0] / l, a[1] / l, a[2] / l] } else { [0.0, 0.0, 1.0] }
}

fn pos_key(p: V3) -> [i32; 3] {
    // Unreal units: 1/64 uu welds vertices the exporter split for UVs and normals.
    p.map(|v| (v * 64.0).round() as i32)
}

/// Bone influences of the point halfway between two vertices: union, top 4, renormalised.
fn mix_weights(ja: [u16; 4], wa: [f32; 4], jb: [u16; 4], wb: [f32; 4]) -> ([u16; 4], [f32; 4]) {
    let mut acc: Vec<(u16, f32)> = Vec::with_capacity(8);
    for (j, w) in ja.iter().zip(wa).chain(jb.iter().zip(wb)) {
        if w <= 0.0 {
            continue;
        }
        match acc.iter_mut().find(|e| e.0 == *j) {
            Some(e) => e.1 += w * 0.5,
            None => acc.push((*j, w * 0.5)),
        }
    }
    acc.sort_by(|a, b| b.1.total_cmp(&a.1));
    acc.truncate(4);
    let sum: f32 = acc.iter().map(|e| e.1).sum::<f32>().max(1e-6);
    let (mut j, mut w) = ([0u16; 4], [0f32; 4]);
    for (k, e) in acc.iter().enumerate() {
        j[k] = e.0;
        w[k] = e.1 / sum;
    }
    (j, w)
}

/// One level of curved subdivision (4x the triangles).
pub fn smooth(s: &SkinSection) -> SkinSection {
    let n = s.positions.len();
    // Welded normal and crease flag per position.
    let mut groups: HashMap<[i32; 3], usize> = HashMap::default();
    let mut gid = Vec::with_capacity(n);
    let mut gsum: Vec<V3> = Vec::new();
    for (p, nm) in s.positions.iter().zip(&s.normals) {
        let next = groups.len();
        let g = *groups.entry(pos_key(*p)).or_insert(next);
        if g == gsum.len() {
            gsum.push([0.0; 3]);
        }
        let nn = norm(*nm);
        for k in 0..3 {
            gsum[g][k] += nn[k];
        }
        gid.push(g);
    }
    let gnorm: Vec<V3> = gsum.iter().map(|v| norm(*v)).collect();
    let cos_hard = HARD_DEG.to_radians().cos();
    let mut hard = vec![false; gnorm.len()];
    for (i, nm) in s.normals.iter().enumerate() {
        if dot(norm(*nm), gnorm[gid[i]]) < cos_hard {
            hard[gid[i]] = true;
        }
    }
    let mut out = SkinSection {
        positions: s.positions.clone(),
        normals: s.normals.clone(),
        uvs: s.uvs.clone(),
        joints: s.joints.clone(),
        weights: s.weights.clone(),
        indices: Vec::with_capacity(s.indices.len() * 4),
    };
    // Geometric edges with one triangle are open borders (the authored meshes have a few around
    // noses and ears, closed by a T-junction): bending them would open a visible gap, so they
    // stay straight.
    let mut uses: HashMap<(usize, usize), u32> = HashMap::default();
    for t in s.indices.chunks_exact(3) {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (ga, gb) = (gid[a as usize], gid[b as usize]);
            *uses.entry((ga.min(gb), ga.max(gb))).or_insert(0) += 1;
        }
    }
    // Curve point per geometric edge (by position group), vertex per attribute edge (by index).
    let mut curve: HashMap<(usize, usize), V3> = HashMap::default();
    let mut verts: HashMap<(u32, u32), u32> = HashMap::default();
    let mut mid = |a: u32, b: u32, out: &mut SkinSection| -> u32 {
        let key = (a.min(b), a.max(b));
        if let Some(&v) = verts.get(&key) {
            return v;
        }
        let (ia, ib) = (a as usize, b as usize);
        let (ga, gb) = (gid[ia], gid[ib]);
        let gk = (ga.min(gb), ga.max(gb));
        let p = *curve.entry(gk).or_insert_with(|| {
            // Same result whichever triangle asks first: computed from the ordered groups.
            let (p0, p1) = if ga <= gb { (s.positions[ia], s.positions[ib]) } else { (s.positions[ib], s.positions[ia]) };
            let (n0, n1) = (gnorm[gk.0], gnorm[gk.1]);
            let lin = [(p0[0] + p1[0]) * 0.5, (p0[1] + p1[1]) * 0.5, (p0[2] + p1[2]) * 0.5];
            let e = sub(p1, p0);
            let open = uses.get(&gk).copied().unwrap_or(0) < 2;
            let w01 = if hard[gk.0] || open { 0.0 } else { dot(e, n0) };
            let w10 = if hard[gk.1] || open { 0.0 } else { -dot(e, n1) };
            let mut d = [0.0f32; 3];
            for k in 0..3 {
                d[k] = -(w01 * n0[k] + w10 * n1[k]) / 8.0;
            }
            let (dl, el) = (dot(d, d).sqrt(), dot(e, e).sqrt());
            let lim = el * MAX_BULGE;
            if dl > lim && dl > 0.0 {
                d = d.map(|v| v * lim / dl);
            }
            [lin[0] + d[0], lin[1] + d[1], lin[2] + d[2]]
        });
        let v = out.positions.len() as u32;
        out.positions.push(p);
        let (na, nb) = (s.normals[ia], s.normals[ib]);
        out.normals.push(norm([na[0] + nb[0], na[1] + nb[1], na[2] + nb[2]]));
        let (ua, ub) = (s.uvs[ia], s.uvs[ib]);
        out.uvs.push([(ua[0] + ub[0]) * 0.5, (ua[1] + ub[1]) * 0.5]);
        let (j, w) = mix_weights(s.joints[ia], s.weights[ia], s.joints[ib], s.weights[ib]);
        out.joints.push(j);
        out.weights.push(w);
        verts.insert(key, v);
        v
    };
    for t in s.indices.chunks_exact(3) {
        let (a, b, c) = (t[0], t[1], t[2]);
        let ab = mid(a, b, &mut out);
        let bc = mid(b, c, &mut out);
        let ca = mid(c, a, &mut out);
        out.indices.extend_from_slice(&[a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn octahedron(split_seam: bool) -> SkinSection {
        let p: Vec<V3> = vec![[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0]];
        let mut s = SkinSection { positions: p.clone(), normals: p.clone(), uvs: vec![[0.0; 2]; 6], joints: vec![[0; 4]; 6], weights: vec![[1.0, 0.0, 0.0, 0.0]; 6], indices: Vec::new() };
        let tris = [[0, 2, 4], [2, 1, 4], [1, 3, 4], [3, 0, 4], [2, 0, 5], [1, 2, 5], [3, 1, 5], [0, 3, 5]];
        for (k, t) in tris.iter().enumerate() {
            for &i in t {
                // Optionally give the lower half its own copies of vertices 0 and 2 (a UV seam).
                if split_seam && k >= 4 && (i == 0 || i == 2) {
                    s.positions.push(p[i as usize]);
                    s.normals.push(p[i as usize]);
                    s.uvs.push([0.5, 0.5]);
                    s.joints.push([0; 4]);
                    s.weights.push([1.0, 0.0, 0.0, 0.0]);
                    s.indices.push(s.positions.len() as u32 - 1);
                } else {
                    s.indices.push(i);
                }
            }
        }
        s
    }

    #[test]
    fn rounds_towards_sphere_without_cracks() {
        let s = octahedron(true);
        let o = smooth(&s);
        assert_eq!(o.indices.len(), s.indices.len() * 4);
        // Edge points move outwards (towards the unit sphere) from the flat midpoint (|p| = 0.707).
        for p in &o.positions[s.positions.len()..] {
            let r = dot(*p, *p).sqrt();
            assert!(r > 0.75 && r <= 1.01, "radius {r}");
        }
        // The seam edge 0-2 got a vertex per side, both at the same place.
        let on_seam: Vec<V3> = o.positions[s.positions.len()..].iter().copied().filter(|p| p[2].abs() < 1e-6 && p[0] > 0.1 && p[1] > 0.1).collect();
        assert!(on_seam.len() >= 2);
        assert!(on_seam.windows(2).all(|w| sub(w[0], w[1]).iter().all(|d| d.abs() < 1e-6)));
    }

    #[test]
    fn hard_corners_stay_straight() {
        // A cube corner: three faces with their own flat normals at one position.
        let mut s = SkinSection { positions: Vec::new(), normals: Vec::new(), uvs: Vec::new(), joints: Vec::new(), weights: Vec::new(), indices: Vec::new() };
        for (n, tri) in [([0.0, 0.0, 1.0], [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]), ([1.0, 0.0, 0.0], [[0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]])] {
            for p in tri {
                s.positions.push(p);
                s.normals.push(n);
                s.uvs.push([0.0; 2]);
                s.joints.push([0; 4]);
                s.weights.push([1.0, 0.0, 0.0, 0.0]);
                s.indices.push(s.indices.len() as u32);
            }
        }
        let o = smooth(&s);
        // The shared edge (origin - (0,1,0)) has hard ends: its point is the plain midpoint.
        assert!(o.positions.iter().any(|p| sub(*p, [0.0, 0.5, 0.0]).iter().all(|d| d.abs() < 1e-6)));
    }

    #[test]
    fn weights_mix() {
        let (j, w) = mix_weights([1, 2, 0, 0], [0.5, 0.5, 0.0, 0.0], [2, 3, 0, 0], [0.8, 0.2, 0.0, 0.0]);
        assert_eq!(j[0], 2);
        assert!((w.iter().sum::<f32>() - 1.0).abs() < 1e-5);
    }
}

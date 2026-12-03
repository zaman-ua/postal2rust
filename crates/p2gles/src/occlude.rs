//! Software occlusion culling: what is wholly behind the level's walls is not sent to the GPU.
//!
//! On the Mali-G31 board the GL thread pays about 0.065 ms per draw call whether or not a pixel of it
//! survives the depth test, and a town view draws hundreds of props, people and world chunks behind
//! the buildings and cliffs in front of the player. Each frame the large triangles of the opaque
//! baked world are rasterised on the CPU into a small depth buffer; a bounding box is hidden when
//! every pixel of its screen rectangle (grown by one pixel) has an occluder nearer than the box's
//! nearest corner.
//!
//! Occluders are only what is certain to cover what is behind it: front faces of opaque, unmoving
//! world geometry that is itself drawn. Collision geometry is not used (invisible blockers, fences).
//!
//! The depth stored is `1/w` (larger = nearer; 0 = nothing), which is linear in screen space.

use glam::{Mat4, Vec3, Vec4};

pub const WIDTH: usize = 200;
pub const HEIGHT: usize = 120;

/// Clip-space `w` under which geometry is treated as crossing the eye plane.
const NEAR_W: f32 = 0.1;
/// An occluder must be nearer than the box by this share of its distance.
const MARGIN: f32 = 1.01;

pub struct DepthBuffer {
    inv_w: Vec<f32>,
    vp: Mat4,
    /// Triangles rasterised since [`DepthBuffer::begin`].
    pub triangles: u32,
}

impl Default for DepthBuffer {
    fn default() -> Self {
        DepthBuffer { inv_w: vec![0.0; WIDTH * HEIGHT], vp: Mat4::IDENTITY, triangles: 0 }
    }
}

/// A projected vertex: buffer coordinates (y up) and `1/w`.
#[derive(Clone, Copy)]
struct P {
    x: f32,
    y: f32,
    d: f32,
}

fn project(c: Vec4) -> P {
    let d = 1.0 / c.w;
    P { x: (c.x * d * 0.5 + 0.5) * WIDTH as f32, y: (c.y * d * 0.5 + 0.5) * HEIGHT as f32, d }
}

impl DepthBuffer {
    /// Clears the buffer for a view.
    pub fn begin(&mut self, vp: Mat4) {
        self.vp = vp;
        self.triangles = 0;
        self.inv_w.fill(0.0);
    }

    /// Rasterises a world-space occluder triangle (counter-clockwise = front, as GL draws the
    /// world; `two_sided` accepts both windings).
    pub fn triangle(&mut self, t: &[Vec3; 3], two_sided: bool) {
        let c = t.map(|v| self.vp * v.extend(1.0));
        // Wholly off one side of the screen.
        if c.iter().all(|c| c.x > c.w) || c.iter().all(|c| c.x < -c.w) || c.iter().all(|c| c.y > c.w) || c.iter().all(|c| c.y < -c.w) {
            return;
        }
        // Clip against the eye plane: a triangle gives a polygon of up to four vertices.
        let mut poly = [Vec4::ZERO; 4];
        let mut n = 0;
        for i in 0..3 {
            let (a, b) = (c[i], c[(i + 1) % 3]);
            if a.w >= NEAR_W {
                poly[n] = a;
                n += 1;
            }
            if (a.w >= NEAR_W) != (b.w >= NEAR_W) {
                poly[n] = a.lerp(b, (NEAR_W - a.w) / (b.w - a.w));
                n += 1;
            }
        }
        if n < 3 {
            return;
        }
        let first = project(poly[0]);
        for i in 1..n - 1 {
            self.raster(first, project(poly[i]), project(poly[i + 1]), two_sided);
        }
    }

    /// Fills the pixels whose centres are inside the triangle, keeping the nearest depth.
    fn raster(&mut self, a: P, mut b: P, mut c: P, two_sided: bool) {
        let mut area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area < 0.0 {
            if !two_sided {
                return;
            }
            std::mem::swap(&mut b, &mut c);
            area = -area;
        }
        if area < 1e-4 || !area.is_finite() {
            return;
        }
        let y0 = (a.y.min(b.y).min(c.y) - 0.5).ceil().max(0.0) as usize;
        let y1 = ((a.y.max(b.y).max(c.y) - 0.5).floor() + 1.0).clamp(0.0, HEIGHT as f32) as usize;
        let x_lo = (a.x.min(b.x).min(c.x) - 0.5).ceil().max(0.0) as usize;
        let x_hi = ((a.x.max(b.x).max(c.x) - 0.5).floor() + 1.0).clamp(0.0, WIDTH as f32) as usize;
        if y0 >= y1 || x_lo >= x_hi {
            return;
        }
        self.triangles += 1;
        // Depth plane d(x, y).
        let inv = 1.0 / area;
        let dx = ((b.d - a.d) * (c.y - a.y) - (c.d - a.d) * (b.y - a.y)) * inv;
        let dy = ((c.d - a.d) * (b.x - a.x) - (b.d - a.d) * (c.x - a.x)) * inv;
        // Each edge bounds the span of a row from one side.
        let edges = [(a, b), (b, c), (c, a)];
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let (mut left, mut right) = (x_lo as f32 + 0.5, x_hi as f32 - 0.5);
            for (p, q) in edges {
                // Inside: (q - p) x (point - p) >= 0, i.e. k * px + m >= 0.
                let k = p.y - q.y;
                let m = (q.x - p.x) * (py - p.y) - k * p.x;
                if k > 0.0 {
                    left = left.max(-m / k);
                } else if k < 0.0 {
                    right = right.min(-m / k);
                } else if m < 0.0 {
                    right = f32::MIN;
                }
            }
            if left > right {
                continue;
            }
            let from = (left - 0.5).ceil() as usize;
            let to = ((right - 0.5).floor() + 1.0).max(0.0) as usize;
            if from >= to {
                continue;
            }
            let base = a.d + dx * (from as f32 + 0.5 - a.x) + dy * (py - a.y);
            for (i, slot) in self.inv_w[y * WIDTH + from..y * WIDTH + to.min(WIDTH)].iter_mut().enumerate() {
                let d = base + dx * i as f32;
                if d > *slot {
                    *slot = d;
                }
            }
        }
    }

    /// True when the box `lo..hi` is certainly hidden behind the rasterised occluders. A box that
    /// reaches the eye plane or lies off screen is reported visible (frustum culling is not done here).
    pub fn hidden(&self, lo: Vec3, hi: Vec3) -> bool {
        let (mut x0, mut y0, mut x1, mut y1, mut near) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN, 0.0f32);
        for i in 0..8 {
            let v = Vec3::new(if i & 1 == 0 { lo.x } else { hi.x }, if i & 2 == 0 { lo.y } else { hi.y }, if i & 4 == 0 { lo.z } else { hi.z });
            let c = self.vp * v.extend(1.0);
            if c.w < NEAR_W {
                return false;
            }
            let p = project(c);
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
            near = near.max(p.d);
        }
        if x1 < 0.0 || y1 < 0.0 || x0 > WIDTH as f32 || y0 > HEIGHT as f32 {
            return false;
        }
        // One pixel more on every side: an occluder covers a pixel by its centre only.
        let x0 = (x0.floor() - 1.0).max(0.0) as usize;
        let y0 = (y0.floor() - 1.0).max(0.0) as usize;
        let x1 = (x1.ceil() + 1.0).min(WIDTH as f32) as usize;
        let y1 = (y1.ceil() + 1.0).min(HEIGHT as f32) as usize;
        let limit = near * MARGIN;
        (y0..y1).all(|y| self.inv_w[y * WIDTH + x0..y * WIDTH + x1].iter().all(|&d| d > limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera at the origin looking down -Z, 90 degrees across the buffer's shape.
    fn view() -> DepthBuffer {
        let mut b = DepthBuffer::default();
        b.begin(Mat4::perspective_rh_gl(90f32.to_radians(), WIDTH as f32 / HEIGHT as f32, 0.05, 1000.0));
        b
    }

    /// Two triangles spanning x, y in -s..s at depth z, facing the camera.
    fn wall(b: &mut DepthBuffer, s: f32, z: f32, two_sided: bool) {
        let p = |x: f32, y: f32| Vec3::new(x * s, y * s, z);
        b.triangle(&[p(-1.0, -1.0), p(1.0, -1.0), p(1.0, 1.0)], two_sided);
        b.triangle(&[p(-1.0, -1.0), p(1.0, 1.0), p(-1.0, 1.0)], two_sided);
    }

    fn cube(b: &DepthBuffer, c: [f32; 3], r: f32) -> bool {
        b.hidden(Vec3::from(c) - Vec3::splat(r), Vec3::from(c) + Vec3::splat(r))
    }

    #[test]
    fn a_wall_hides_what_is_behind_it() {
        let mut b = view();
        wall(&mut b, 5.0, -10.0, false);
        assert!(cube(&b, [0.0, 0.0, -20.0], 1.0), "behind");
        assert!(!cube(&b, [0.0, 0.0, -5.0], 1.0), "in front");
        assert!(!cube(&b, [0.0, 0.0, -10.0], 1.0), "through the wall");
        assert!(!cube(&b, [12.0, 0.0, -20.0], 1.0), "past its edge");
        assert!(!cube(&b, [9.5, 0.0, -20.0], 1.0), "peeking out");
        assert!(!cube(&b, [0.0, 0.0, -20.0], 12.0), "larger than the wall");
        assert!(!cube(&b, [0.0, 0.0, 0.0], 1.0), "around the eye");
    }

    #[test]
    fn nothing_hides_without_occluders_or_behind_a_back_face() {
        let mut b = view();
        assert!(!cube(&b, [0.0, 0.0, -20.0], 1.0));
        // Wound the other way round: not drawn by GL, so not an occluder.
        b.triangle(&[Vec3::new(-50.0, -50.0, -10.0), Vec3::new(50.0, 50.0, -10.0), Vec3::new(50.0, -50.0, -10.0)], false);
        assert_eq!(b.triangles, 0);
        b.triangle(&[Vec3::new(-50.0, -50.0, -10.0), Vec3::new(50.0, 50.0, -10.0), Vec3::new(50.0, -50.0, -10.0)], true);
        assert_eq!(b.triangles, 1);
    }

    #[test]
    fn a_wall_crossing_the_eye_plane_still_occludes() {
        let mut b = view();
        // A side wall from behind the camera to far ahead, left of the eye, facing right.
        let p = |y: f32, z: f32| Vec3::new(-2.0, y, z);
        b.triangle(&[p(-50.0, 10.0), p(-50.0, -200.0), p(50.0, -200.0)], true);
        b.triangle(&[p(-50.0, 10.0), p(50.0, -200.0), p(50.0, 10.0)], true);
        assert!(cube(&b, [-20.0, 0.0, -30.0], 1.0));
        assert!(!cube(&b, [20.0, 0.0, -30.0], 1.0));
    }

    #[test]
    fn two_triangles_leave_no_seam() {
        let mut b = view();
        wall(&mut b, 100.0, -10.0, false);
        assert!(b.inv_w.iter().all(|&d| d > 0.0), "every pixel of a screen-filling wall is covered");
    }
}

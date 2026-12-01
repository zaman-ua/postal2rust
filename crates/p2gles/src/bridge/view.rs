//! What a camera can see: shared by draw-list collection and by posing, which skips characters
//! nobody would draw.

use glam::{Mat4, Vec3, Vec4};

/// A camera's frustum, cut short where its fog ends.
#[derive(Clone, Copy)]
pub struct View {
    pub pos: Vec3,
    /// World-space planes, normals pointing inwards.
    planes: [Vec4; 6],
    plane_lengths: [f32; 6],
    fog_end: Option<f32>,
    /// Vertical focal length of the projection: a sphere of radius r at distance d spans
    /// `r * focal / d` of the half screen height.
    focal: f32,
}

impl View {
    pub fn new(view_proj: Mat4, pos: Vec3, fog_end: Option<f32>) -> View {
        let row = |i: usize| Vec4::new(view_proj.x_axis[i], view_proj.y_axis[i], view_proj.z_axis[i], view_proj.w_axis[i]);
        let (r0, r1, r2, r3) = (row(0), row(1), row(2), row(3));
        let planes = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 + r2, r3 - r2];
        View { pos, planes, plane_lengths: planes.map(|p| p.truncate().length()), fog_end, focal: r1.truncate().length() }
    }

    /// The view projection of a perspective camera (vertical `fov` in radians, `camera` its world
    /// transform) as p2gles draws it.
    pub fn perspective(fov: f32, aspect: f32, near: f32, far: f32, camera: Mat4) -> Mat4 {
        let near = near.max(0.05);
        Mat4::perspective_rh_gl(fov, aspect, near, far.max(near + 1.0)) * camera.inverse()
    }

    /// Half-height fractions of the screen a sphere of `radius` at `distance` covers (1 = half the
    /// screen's height).
    pub fn screen_radius(&self, radius: f32, distance: f32) -> f32 {
        radius * self.focal / distance.max(1e-3)
    }

    /// Whether any of a bounding sphere is inside the frustum and nearer than the end of the fog.
    pub fn sees(&self, center: Vec3, radius: f32) -> bool {
        self.sees_at_distance(center, radius, self.pos.distance(center))
    }

    pub fn sees_at_distance(&self, center: Vec3, radius: f32, distance: f32) -> bool {
        self.fog_end.is_none_or(|end| distance - radius <= end * 1.05)
            && self.planes.iter().zip(self.plane_lengths).all(|(p, len)| p.truncate().dot(center) + p.w >= -radius * len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_what_is_ahead_and_nearer_than_the_fog() {
        // At the origin, looking down -Z.
        let view = View::new(View::perspective(90f32.to_radians(), 1.0, 0.1, 1000.0, Mat4::IDENTITY), Vec3::ZERO, Some(100.0));
        assert!(view.sees(Vec3::new(0.0, 0.0, -10.0), 1.0));
        assert!(!view.sees(Vec3::new(0.0, 0.0, 10.0), 1.0), "behind");
        assert!(!view.sees(Vec3::new(30.0, 0.0, -10.0), 1.0), "to the side");
        assert!(view.sees(Vec3::new(11.0, 0.0, -10.0), 2.0), "straddles the side plane");
        assert!(!view.sees(Vec3::new(0.0, 0.0, -200.0), 1.0), "beyond the fog");
        assert!(view.sees(Vec3::new(0.0, 0.0, -106.0), 2.0), "reaches into the fog");
    }

    #[test]
    fn screen_radius_follows_the_projection() {
        // 90 degrees vertical: a sphere as far as it is big covers half the half-height... at d = r
        // it spans the whole half height.
        let view = View::new(View::perspective(90f32.to_radians(), 1.0, 0.1, 1000.0, Mat4::IDENTITY), Vec3::ZERO, None);
        assert!((view.screen_radius(1.0, 1.0) - 1.0).abs() < 1e-4);
        assert!((view.screen_radius(1.0, 10.0) - 0.1).abs() < 1e-4);
        // A rotated camera sees the same.
        let rot = View::new(View::perspective(90f32.to_radians(), 1.0, 0.1, 1000.0, Mat4::from_rotation_y(1.0).inverse().inverse()), Vec3::ZERO, None);
        assert!((rot.screen_radius(1.0, 10.0) - 0.1).abs() < 1e-4);
    }
}

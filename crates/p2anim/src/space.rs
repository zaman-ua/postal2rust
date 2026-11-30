//! Unreal <-> render space conversions (glam only, no Bevy).

use glam::{Mat3, Mat4, Vec3, Vec4};

/// Unreal units per metre (same scale as p2view).
pub const UU_PER_M: f32 = 52.5;

/// Unreal space to Bevy space (swap Y/Z, scale to metres).
pub fn c_mat() -> Mat4 {
    Mat4::from_cols(Vec4::X / UU_PER_M, Vec4::Z / UU_PER_M, Vec4::Y / UU_PER_M, Vec4::W)
}

pub fn to_bevy(p: [f32; 3]) -> Vec3 {
    Vec3::new(p[0], p[2], p[1]) / UU_PER_M
}

/// Unreal rotator (pitch, yaw, roll; 65536 = full turn) as a rotation matrix whose columns are the
/// rotated X, Y, Z axes.
pub fn rotator_mat(r: [i32; 3]) -> Mat4 {
    let k = std::f32::consts::TAU / 65536.0;
    let (sp, cp) = (r[0] as f32 * k).sin_cos();
    let (sy, cy) = (r[1] as f32 * k).sin_cos();
    let (sr, cr) = (r[2] as f32 * k).sin_cos();
    let x = Vec3::new(cp * cy, cp * sy, sp);
    let y = Vec3::new(sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp);
    let z = Vec3::new(-(cr * sp * cy + sr * sy), cy * sr - cr * sp * sy, cr * cp);
    Mat4::from_mat3(Mat3::from_cols(x, y, z))
}

/// Actor placement (Unreal space): translate, rotate, scale.
pub fn actor_mat(location: [f32; 3], rotation: [i32; 3], scale: [f32; 3]) -> Mat4 {
    Mat4::from_translation(Vec3::from(location)) * rotator_mat(rotation) * Mat4::from_scale(Vec3::from(scale))
}

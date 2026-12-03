//! Where the 3D camera is and how it sees: shared by the frontends.

use glam::{Mat3, Quat, Vec3};
use p2game::boot::Game;

/// Vertical field of view of the window camera until script says otherwise.
pub(crate) const DEFAULT_FOV_DEG: f32 = 75.0;

/// The orientation of a camera looking along the view of a player rotation (no roll).
pub(crate) fn look_rotation(rot: [i32; 3]) -> Quat {
    let forward = Vec3::from(p2game::frontend::view_forward(rot)).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward))
}

/// The orientation of a cutscene camera, built from the angles rather than by looking along a
/// direction: scenes may look straight up or down (MilitaryBase's opening shot is at pitch 16384),
/// where a look-at with up = Y is degenerate. Roll is used for camera shake and tilted shots.
pub(crate) fn cinema_rotation(rot: [i32; 3]) -> Quat {
    const U: f32 = std::f32::consts::TAU / 65536.0;
    let (yaw, pitch, roll) = (rot[1] as f32 * U, ((rot[0] as i16) as f32) * U, ((rot[2] as i16) as f32) * U);
    Quat::from_rotation_y(-yaw - std::f32::consts::FRAC_PI_2) * Quat::from_rotation_x(pitch) * Quat::from_rotation_z(-roll)
}

/// The vertical field of view of the player's view: UE2's `FOVAngle` is the horizontal angle
/// (PlayerController.FOV already ran it through ApplyAspectRatio: 85 at 4:3 -> ~101 at 16:9).
pub(crate) fn player_fov(game: &Game, aspect: f32) -> Option<f32> {
    let pc = game.player_controller?;
    let horizontal = game.world.vm.get_prop(pc, "FOVAngle").map(|v| v.as_float()).filter(|f| f.is_finite() && *f > 1.0)?;
    Some(2.0 * ((horizontal.clamp(1.0, 170.0).to_radians() * 0.5).tan() / aspect).atan())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_rotations_look_the_same_way_when_level() {
        for rot in [[0, 0, 0], [3000, 16384, 0], [-5000, -20000, 0]] {
            let a = look_rotation(rot) * Vec3::NEG_Z;
            let b = cinema_rotation(rot) * Vec3::NEG_Z;
            assert!(a.distance(b) < 1e-4, "{rot:?}: {a} {b}");
        }
    }
}

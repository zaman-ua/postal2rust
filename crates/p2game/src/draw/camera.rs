//! Where the 3D camera is and how it sees: shared by the frontends.

use glam::{Mat3, Quat, Vec3};
use p2game::boot::Game;
use p2scene::scene::{UU_PER_M, to_render};

/// Vertical field of view of the window camera until script says otherwise.
pub(crate) const DEFAULT_FOV_DEG: f32 = 75.0;

/// The orientation of a camera looking along the view of a player rotation (no roll).
pub(crate) fn look_rotation(rot: [i32; 3]) -> Quat {
    looking_along(Vec3::from(p2game::frontend::view_forward(rot)))
}

/// A camera 160 units in front of a pawn along its facing, at eye height, looking back at it:
/// (position in render space, orientation).
#[cfg(feature = "window")]
pub(crate) fn facing(location: [f32; 3], rotation: [i32; 3]) -> (Vec3, Quat) {
    let yaw = rotation[1] as f32 * std::f32::consts::TAU / 65536.0;
    let eye = to_render([location[0] + yaw.cos() * 160.0, location[1] + yaw.sin() * 160.0, location[2] + 20.0]);
    (eye, looking_along(to_render(location) - eye))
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

/// The camera driven from the environment, for measuring the same views again:
/// `P2GAME_CAM_AT="frame:x,y,z,yaw,pitch;..."` (Unreal units and angles) puts it there from that
/// script frame on; `P2GAME_CAM_LOG=N` prints its pose in that format every N script frames.
pub(crate) struct CameraScript {
    steps: Vec<(u64, [f32; 5])>,
    log_every: Option<u64>,
}

impl CameraScript {
    pub(crate) fn from_env() -> CameraScript {
        let steps = std::env::var("P2GAME_CAM_AT")
            .unwrap_or_default()
            .split(';')
            .filter_map(|s| {
                let (f, v) = s.split_once(':')?;
                let v: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                let f: u64 = f.trim().parse().ok()?;
                (v.len() == 5).then(|| (f, [v[0], v[1], v[2], v[3], v[4]]))
            })
            .collect();
        CameraScript { steps, log_every: std::env::var("P2GAME_CAM_LOG").ok().and_then(|s| s.parse::<u64>().ok()).filter(|&n| n > 0) }
    }

    /// Prints the pose when due. `eye` and `forward` in render space.
    pub(crate) fn log(&self, frame: u64, eye: Vec3, forward: Vec3) {
        if self.log_every.is_some_and(|n| frame % n == 0) {
            let p = eye * UU_PER_M;
            println!("CAM@{frame}: {:.0},{:.0},{:.0},{:.0},{:.0}", p.x, p.z, p.y, forward.z.atan2(forward.x).rem_euclid(std::f32::consts::TAU) / ANGLE, forward.y.asin() / ANGLE);
        }
    }

    /// Where the camera is to be at script frame `frame`: (position, direction), render space.
    pub(crate) fn at(&self, frame: u64) -> Option<(Vec3, Vec3)> {
        let (_, v) = self.steps.iter().rev().find(|(f, _)| frame >= *f)?;
        let (yaw, pitch) = (v[3] * ANGLE, v[4] * ANGLE);
        // Unreal yaw turns +X toward +Y; render space maps Unreal (x, y, z) to (x, z, y).
        Some((to_render([v[0], v[1], v[2]]), Vec3::new(yaw.cos() * pitch.cos(), pitch.sin(), yaw.sin() * pitch.cos())))
    }
}

/// Radians per Unreal angle unit.
const ANGLE: f32 = std::f32::consts::TAU / 65536.0;

/// The orientation of a camera looking along `forward`, upright.
pub(crate) fn looking_along(forward: Vec3) -> Quat {
    looking(forward, Vec3::Y)
}

/// The orientation of a camera looking along `forward` with `up` upwards.
pub(crate) fn looking(forward: Vec3, up: Vec3) -> Quat {
    let forward = forward.normalize_or(Vec3::NEG_Z);
    let right = forward.cross(up).normalize_or(Vec3::X);
    Quat::from_mat3(&Mat3::from_cols(right, right.cross(forward), -forward))
}

/// Rigid dynamic meshes whose bounding sphere covers less than `P2GAME_MIN_PX` pixels of radius (default 4,
/// 0 = draw everything) are skipped; as a fraction of the half screen height that is `px * 2 / view_h`.
/// Each such draw cost the board about 0.075 ms of GL time: in the save 18 street view, 4 instead of 2
/// left out 20 far props (specks of a few pixels) and 1.3 ms.
pub(crate) fn min_screen_radius(view_h: f32) -> f32 {
    static PX: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let px = *PX.get_or_init(|| std::env::var("P2GAME_MIN_PX").ok().and_then(|s| s.parse::<f32>().ok()).unwrap_or(4.0));
    // With the GL thread behind (`p2gles::adapt`), up to 6 more pixels: a far prop under ~16 px across is not worth its draw call.
    let px = if px > 0.0 { px + 6.0 * p2gles::adapt::pressure() } else { px };
    px * 2.0 / view_h.max(1.0)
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

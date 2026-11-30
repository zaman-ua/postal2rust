//! Bevy camera components to [`p2gles::bridge::View`].

use bevy::prelude::*;
pub(crate) use p2gles::bridge::View;

/// The view projection of a perspective camera as p2gles draws it.
pub(crate) fn projection(p: &PerspectiveProjection, camera: Mat4) -> Mat4 {
    View::perspective(p.fov, p.aspect_ratio, p.near, p.far, camera)
}

pub(crate) fn fog_end(fog: Option<&DistanceFog>) -> Option<f32> {
    match fog?.falloff {
        FogFalloff::Linear { end, .. } => Some(end),
        _ => None,
    }
}

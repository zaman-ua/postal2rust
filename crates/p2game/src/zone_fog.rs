//! The zone's distance fog ([`crate::draw::fog`]) on the Bevy camera.

use crate::draw::fog::ZoneFog;
use crate::window::{FlyCam, Sim};
use bevy::prelude::*;

pub(crate) fn zone_fog(sim: NonSend<Sim>, mut state: Local<ZoneFog>, mut cams: Query<(&Transform, &mut DistanceFog), With<FlyCam>>) {
    let Ok((tf, mut fog)) = cams.single_mut() else { return };
    let Some((c, start, end)) = state.update(&sim.game, tf.translation) else { return };
    fog.color = Color::srgb_u8(c[0], c[1], c[2]);
    fog.falloff = FogFalloff::Linear { start, end };
}

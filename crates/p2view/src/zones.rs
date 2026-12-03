//! Zone culling ([`p2scene::zones`]) of the static mesh entities.

use bevy::prelude::*;
pub use p2scene::zones::ZoneSet;

/// BSP zone number of a static actor.
#[derive(Component, Clone, Copy)]
pub struct ZoneTag(pub u8);

/// Marks an entity whose actor script has hidden (bHidden): zone culling must not show it again.
#[derive(Component, Clone, Copy)]
pub struct ActorHidden;

#[derive(Resource)]
pub struct ZoneGraph(pub p2scene::zones::ZoneGraph);

pub fn zone_cull(mut graph: Option<ResMut<ZoneGraph>>, cams: Query<(&GlobalTransform, &Camera), With<Camera3d>>, mut q: Query<(&ZoneTag, &mut Visibility, Has<ActorHidden>)>, mut unhidden: RemovedComponents<ActorHidden>) {
    let Some(g) = graph.as_mut() else { return };
    // An actor script showed again needs its zone visibility re-applied.
    if unhidden.read().count() > 0 {
        g.0.forget();
    }
    // The main world camera: the active 3D camera with the highest order (the sky camera is -1).
    let Some((tf, _)) = cams.iter().filter(|(_, c)| c.is_active).max_by_key(|(_, c)| c.order) else { return };
    let Some(vis) = g.0.moved(tf.translation()) else { return };
    for (t, mut v, hidden) in &mut q {
        let want = if !hidden && vis.contains(t.0) { Visibility::Inherited } else { Visibility::Hidden };
        if *v != want {
            *v = want;
        }
    }
}

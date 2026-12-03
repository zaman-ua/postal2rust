//! Texture animation of world materials ([`p2scene::uvanim`]). The scene keeps the wrappers per
//! material (MatData.uv_anim); entities drawn with such a material carry [`UvAnim`], and
//! [`animate_uvs`] rewrites the material's `uv_transform` every frame.

use bevy::prelude::*;

/// A material's UV wrappers ([`p2scene::uvanim`]) on an entity drawn with it.
#[derive(Component, Clone)]
pub struct UvAnim(pub p2scene::uvanim::UvAnim);

impl UvAnim {
    pub fn new(mods: &[upkg::material::Material], size: (f32, f32)) -> Option<Self> {
        p2scene::uvanim::UvAnim::new(mods, size).map(UvAnim)
    }
}

/// Animated texture (UE2 AnimNext frame chain: TV static, arcade screens). [`animate_textures`]
/// swaps the material's base colour texture when the frame changes.
#[derive(Component, Clone)]
pub struct TexAnim(pub p2scene::uvanim::TexAnim<Handle<Image>>);

impl TexAnim {
    pub fn new(frames: &[u32], rate: f32, images: &[Handle<Image>]) -> Option<Self> {
        p2scene::uvanim::TexAnim::new(frames, rate, images).map(TexAnim)
    }
}

/// Advances every animated texture (each material asset once per frame, written only when the
/// frame changes so unchanged materials are not re-prepared).
pub fn animate_textures(
    time: Res<Time>,
    std_q: Query<(&TexAnim, &MeshMaterial3d<StandardMaterial>)>,
    baked_q: Query<(&TexAnim, &MeshMaterial3d<crate::baked::BakedMaterial>)>,
    mut std_mats: ResMut<Assets<StandardMaterial>>,
    mut baked_mats: ResMut<Assets<crate::baked::BakedMaterial>>,
    mut seen: Local<std::collections::HashSet<AssetId<StandardMaterial>>>,
    mut seen_b: Local<std::collections::HashSet<AssetId<crate::baked::BakedMaterial>>>,
) {
    let t = time.elapsed_secs_wrapped();
    seen.clear();
    seen_b.clear();
    for (a, m) in &std_q {
        let frame = a.0.at(t);
        if seen.insert(m.0.id()) && std_mats.get(&m.0).is_some_and(|mat| mat.base_color_texture.as_ref() != Some(frame)) {
            if let Some(mut mat) = std_mats.get_mut(&m.0) {
                mat.base_color_texture = Some(frame.clone());
            }
        }
    }
    for (a, m) in &baked_q {
        let frame = a.0.at(t);
        if seen_b.insert(m.0.id()) && baked_mats.get(&m.0).is_some_and(|mat| mat.base.base_color_texture.as_ref() != Some(frame)) {
            if let Some(mut mat) = baked_mats.get_mut(&m.0) {
                mat.base.base_color_texture = Some(frame.clone());
            }
        }
    }
}

/// Rewrites the uv_transform of every animated material (each material asset once per frame).
pub fn animate_uvs(
    time: Res<Time>,
    std_q: Query<(&UvAnim, &MeshMaterial3d<StandardMaterial>)>,
    baked_q: Query<(&UvAnim, &MeshMaterial3d<crate::baked::BakedMaterial>)>,
    mut std_mats: ResMut<Assets<StandardMaterial>>,
    mut baked_mats: ResMut<Assets<crate::baked::BakedMaterial>>,
    mut seen: Local<std::collections::HashSet<AssetId<StandardMaterial>>>,
    mut seen_b: Local<std::collections::HashSet<AssetId<crate::baked::BakedMaterial>>>,
) {
    let t = time.elapsed_secs_wrapped();
    seen.clear();
    seen_b.clear();
    for (a, m) in &std_q {
        if seen.insert(m.0.id()) {
            if let Some(mut mat) = std_mats.get_mut(&m.0) {
                mat.uv_transform = a.0.at(t);
            }
        }
    }
    for (a, m) in &baked_q {
        if seen_b.insert(m.0.id()) {
            if let Some(mut mat) = baked_mats.get_mut(&m.0) {
                mat.base.uv_transform = a.0.at(t);
            }
        }
    }
}

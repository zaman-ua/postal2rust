//! Windowed rendering of static mesh actors spawned at runtime ([`crate::draw::props`]) as Bevy
//! entities: one per mesh section, with a `StandardMaterial`.

use crate::draw::props::{prop_key, prop_model, Finish, PropTracker, Props};
use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use p2anim::rig::texture_image;
use std::collections::HashMap;
use upkg::library::{Library, Obj};
use upkg::texture::read_texture;
use uscript::vm::{ObjId, Vm};

/// The props of the level on screen and the meshes and materials made for them.
#[derive(Default)]
pub struct DynMeshTracker {
    pub(crate) props: PropTracker<Vec<Entity>>,
    cache: PropAssets,
}

#[derive(Default)]
struct PropAssets {
    /// Per static mesh path: section meshes and materials (None if the mesh failed to load).
    sections: HashMap<String, Option<Vec<(Handle<Mesh>, Handle<StandardMaterial>)>>>,
    textures: HashMap<(usize, usize), Option<Handle<Image>>>,
}

impl PropAssets {
    fn texture(&mut self, lib: &Library, images: &mut Assets<Image>, mat: &Obj) -> Option<Handle<Image>> {
        let key = (std::sync::Arc::as_ptr(&mat.pkg) as usize, mat.export);
        if let Some(h) = self.textures.get(&key) {
            return h.clone();
        }
        let h = lib.material_texture(mat).and_then(|mi| mi.texture.map(|t| (t, mi.opacity))).and_then(|(t, opacity)| {
            let tex = read_texture(&t.pkg, t.export).ok()?;
            // Shader Opacity texture (window glass): its alpha replaces the diffuse's.
            let op = opacity.and_then(|o| read_texture(&o.pkg, o.export).ok()?.decode_rgba(0).ok());
            texture_image(&tex, op.as_ref()).map(|img| images.add(img))
        });
        self.textures.insert(key, h.clone());
        h
    }

    fn sections(&mut self, lib: &Library, path: &str, skins: &[Option<Obj>], meshes: &mut Assets<Mesh>, materials: &mut Assets<StandardMaterial>, images: &mut Assets<Image>) -> Option<Vec<(Handle<Mesh>, Handle<StandardMaterial>)>> {
        let key = prop_key(path, skins);
        if let Some(v) = self.sections.get(&key) {
            return v.clone();
        }
        let built = (|| {
            let (geo, looks) = prop_model(lib, path, skins)?;
            let mut out = Vec::new();
            for look in looks {
                // MAIN_WORLD too: bake_sections later copies these (cached across levels) to add
                // vertex colours, which needs the vertex data after the mesh has been extracted.
                let m = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD)
                    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, geo.positions.clone())
                    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, geo.normals.clone())
                    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, geo.uvs.clone())
                    .with_inserted_indices(Indices::U32(geo.sections[look.section].clone()));
                let tex = look.material.as_ref().and_then(|o| self.texture(lib, images, o));
                let cull_mode = (!look.two_sided).then_some(bevy::render::render_resource::Face::Back);
                let material = match look.finish {
                    Finish::Additive | Finish::Modulate => StandardMaterial {
                        base_color: if look.finish == Finish::Modulate { Color::linear_rgb(4.595, 4.595, 4.595) } else { Color::WHITE },
                        base_color_texture: tex,
                        alpha_mode: if look.finish == Finish::Modulate { AlphaMode::Multiply } else { AlphaMode::Add },
                        unlit: true,
                        double_sided: true,
                        cull_mode,
                        ..default()
                    },
                    finish => StandardMaterial {
                        base_color: if tex.is_some() { Color::WHITE } else { Color::srgb(0.5, 0.5, 0.5) },
                        base_color_texture: tex,
                        alpha_mode: match finish {
                            Finish::Glass => AlphaMode::Blend,
                            Finish::Masked => AlphaMode::Mask(0.5),
                            _ => AlphaMode::Opaque,
                        },
                        double_sided: finish != Finish::Glass || look.two_sided,
                        cull_mode: (finish == Finish::Glass && !look.two_sided).then_some(bevy::render::render_resource::Face::Back),
                        perceptual_roughness: 0.8,
                        depth_bias: look.bias,
                        ..default()
                    },
                };
                out.push((meshes.add(m), materials.add(material)));
            }
            (!out.is_empty()).then_some(out)
        })();
        self.sections.insert(key, built.clone());
        built
    }
}

impl DynMeshTracker {
    /// Section meshes and materials of a static mesh (cached per path and skins).
    pub(crate) fn sections(&mut self, lib: &Library, path: &str, skins: &[Option<Obj>], meshes: &mut Assets<Mesh>, materials: &mut Assets<StandardMaterial>, images: &mut Assets<Image>) -> Option<Vec<(Handle<Mesh>, Handle<StandardMaterial>)>> {
        self.cache.sections(lib, path, skins, meshes, materials, images)
    }
}

/// Replaces a static pickup's dynamically lit section entities' meshes/materials with
/// vertex-lit copies (baked material), lit once from the actor's place in the level.
fn bake_sections(commands: &mut Commands, colors: Vec<[f32; 4]>, sections: &[Entity]) {
    let entries = sections.to_vec();
    commands.queue(move |world: &mut World| {
        let mut out = Vec::new();
        for e in entries {
            let Some(mh) = world.get::<Mesh3d>(e).map(|m| m.0.clone()) else { continue };
            let Some(base) = world.get::<MeshMaterial3d<StandardMaterial>>(e).and_then(|m| world.resource::<Assets<StandardMaterial>>().get(&m.0).cloned()) else { continue };
            // Unlit framebuffer-op sections (additive flares, modulate) keep their own material.
            if base.unlit {
                continue;
            }
            let Some(mut mesh) = world.resource::<Assets<Mesh>>().get(&mh).cloned() else { continue };
            if mesh.count_vertices() != colors.len() {
                continue;
            }
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors.clone());
            let nh = world.resource_mut::<Assets<Mesh>>().add(mesh);
            if let Ok(mut ent) = world.get_entity_mut(e) {
                ent.insert(Mesh3d(nh));
                ent.remove::<MeshMaterial3d<StandardMaterial>>();
            }
            out.push((e, 0u32, base));
        }
        for (e, _, base) in out {
            let white = world.resource_mut::<Assets<Image>>().add(p2view::baked::lightmap_image(&p2view::scene::LightmapData { width: 1, height: 1, rgba: vec![128, 128, 128, 255] }));
            let mat = world.resource_mut::<Assets<p2view::baked::BakedMaterial>>().add(p2view::baked::BakedMaterial { base, extension: p2view::baked::BakedLight { lightmap: white } });
            if let Ok(mut ent) = world.get_entity_mut(e) {
                ent.insert(MeshMaterial3d(mat));
            }
        }
    });
}

struct Spawner<'a, 'w, 's, 'q, 'v, 'qw, 'qs> {
    commands: &'a mut Commands<'w, 's>,
    lib: &'a Library,
    cache: &'a mut PropAssets,
    meshes: &'a mut Assets<Mesh>,
    materials: &'a mut Assets<StandardMaterial>,
    images: &'a mut Assets<Image>,
    tfs: &'a mut Query<'qw, 'qs, (&'q mut Transform, &'v mut Visibility)>,
}

impl Props for Spawner<'_, '_, '_, '_, '_, '_, '_> {
    type Prop = Vec<Entity>;

    fn create(&mut self, _: ObjId, path: &str, skins: &[Option<Obj>]) -> Vec<Entity> {
        let sections = self.cache.sections(self.lib, path, skins, self.meshes, self.materials, self.images);
        sections.unwrap_or_default().into_iter().map(|(m, mat)| self.commands.spawn((Mesh3d(m), MeshMaterial3d(mat), Transform::IDENTITY, Visibility::Hidden)).id()).collect()
    }

    fn bake(&mut self, prop: &mut Vec<Entity>, colors: Vec<[f32; 4]>) {
        bake_sections(self.commands, colors, prop);
    }

    fn place(&mut self, prop: &mut Vec<Entity>, world: Mat4, hidden: bool) -> bool {
        let transform = Transform::from_matrix(world);
        let want = if hidden { Visibility::Hidden } else { Visibility::Inherited };
        let mut applied = true;
        for &e in prop.iter() {
            if let Ok((mut t, mut v)) = self.tfs.get_mut(e) {
                *t = transform;
                if *v != want {
                    *v = want;
                }
            } else {
                // Spawned this frame through Commands: not queryable yet, place it next frame.
                applied = false;
            }
        }
        applied
    }

    fn remove(&mut self, prop: Vec<Entity>) {
        for e in prop {
            self.commands.entity(e).despawn();
        }
    }
}

/// Spawns, rebuilds and removes the entities of the runtime static mesh actors and places them.
#[allow(clippy::too_many_arguments)]
pub fn update(
    commands: &mut Commands,
    lib: &Library,
    vm: &Vm,
    player: Option<ObjId>,
    tracker: &mut DynMeshTracker,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
    tfs: &mut Query<(&mut Transform, &mut Visibility)>,
) {
    let DynMeshTracker { props, cache } = tracker;
    props.update(lib, vm, player, &mut Spawner { commands, lib, cache, meshes, materials, images, tfs });
}

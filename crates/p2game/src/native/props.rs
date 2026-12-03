//! Static mesh actors besides the map's own ([`crate::draw::props`]): pickups, thrown and spawned
//! things, attachments such as glasses and weapons.

use super::store::Store;
use crate::draw::props::{prop_key, prop_model, Finish, PropTracker, Props};
use glam::{Mat3, Mat4, Vec3};
use p2anim::model::StaticGeometry;
use p2gles::bridge::{Link, View};
use p2gles::dynamic::{Blend, Draw, Light, MeshIn};
use std::collections::HashMap;
use std::sync::Arc;
use upkg::library::{Library, Obj};
use uscript::vm::{ObjId, Vm};

#[derive(Clone, Copy)]
struct Section {
    /// Section of the geometry.
    index: usize,
    mesh: u64,
    texture: Option<u64>,
    finish: Finish,
    two_sided: bool,
    bias: f32,
}

/// A static mesh with one set of skins, on the GPU.
struct Model {
    geometry: StaticGeometry,
    sections: Vec<Section>,
    center: Vec3,
    half_extents: Vec3,
}

pub(super) struct Prop {
    model: Option<Arc<Model>>,
    /// Per section of the model: its mesh with this actor's own vertex light.
    lit: Vec<Option<u64>>,
    world: Mat4,
    hidden: bool,
}

#[derive(Default)]
struct Models(HashMap<String, Option<Arc<Model>>>);

#[derive(Default)]
pub(super) struct PropScene {
    pub(super) tracker: PropTracker<Prop>,
    models: Models,
}

fn upload(store: &mut Store, link: &mut Link, g: &StaticGeometry, section: usize, colors: Option<&[[f32; 4]]>) -> Option<u64> {
    store.mesh(link, &MeshIn { pos: &g.positions, normal: Some(&g.normals), uv0: Some(&g.uvs), uv1: None, color: colors, joints: None, weights: None, indices: &g.sections[section] })
}

impl Models {
    fn get(&mut self, store: &mut Store, link: &mut Link, lib: &Library, path: &str, skins: &[Option<Obj>]) -> Option<Arc<Model>> {
        self.0
            .entry(prop_key(path, skins))
            .or_insert_with(|| {
                let (geometry, looks) = prop_model(lib, path, skins)?;
                let sections: Vec<Section> = looks
                    .iter()
                    .filter_map(|l| {
                        Some(Section {
                            index: l.section,
                            mesh: upload(store, link, &geometry, l.section, None)?,
                            texture: l.material.as_ref().and_then(|m| store.material(link, lib, m, true)),
                            finish: l.finish,
                            two_sided: l.two_sided,
                            bias: l.bias,
                        })
                    })
                    .collect();
                let (lo, hi) = geometry.positions.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(Vec3::from(*p)), hi.max(Vec3::from(*p))));
                (!sections.is_empty()).then(|| Arc::new(Model { sections, center: (lo + hi) * 0.5, half_extents: ((hi - lo) * 0.5).max(Vec3::ZERO), geometry }))
            })
            .clone()
    }
}

struct Maker<'a> {
    models: &'a mut Models,
    store: &'a mut Store,
    link: &'a mut Link,
    lib: &'a Library,
}

impl Props for Maker<'_> {
    type Prop = Prop;

    fn create(&mut self, _: ObjId, path: &str, skins: &[Option<Obj>]) -> Prop {
        let model = self.models.get(self.store, self.link, self.lib, path, skins);
        let lit = model.as_ref().map(|m| vec![None; m.sections.len()]).unwrap_or_default();
        Prop { model, lit, world: Mat4::IDENTITY, hidden: true }
    }

    fn bake(&mut self, prop: &mut Prop, colors: Vec<[f32; 4]>) {
        let Some(model) = &prop.model else { return };
        if model.geometry.positions.len() != colors.len() {
            return;
        }
        for (lit, s) in prop.lit.iter_mut().zip(&model.sections) {
            // Unlit framebuffer-op sections (additive flares, modulate) keep their own look.
            if !matches!(s.finish, Finish::Additive | Finish::Modulate) {
                *lit = upload(self.store, self.link, &model.geometry, s.index, Some(&colors));
            }
        }
    }

    fn place(&mut self, prop: &mut Prop, world: Mat4, hidden: bool) -> bool {
        prop.world = world;
        prop.hidden = hidden;
        true
    }

    fn remove(&mut self, prop: Prop) {
        for mesh in prop.lit.into_iter().flatten() {
            self.store.remove_mesh(self.link, mesh);
        }
    }
}

impl PropScene {
    /// Forgets the props of the level that went away.
    pub(super) fn clear(&mut self, store: &mut Store, link: &mut Link) {
        for prop in self.tracker.clear() {
            for mesh in prop.lit.into_iter().flatten() {
                store.remove_mesh(link, mesh);
            }
        }
    }

    pub(super) fn sync(&mut self, lib: &Library, vm: &Vm, player: Option<ObjId>, store: &mut Store, link: &mut Link) {
        self.tracker.update(lib, vm, player, &mut Maker { models: &mut self.models, store, link, lib });
    }

    /// Adds the draws of the props `view` sees; those under `min_radius` (screen half heights) are
    /// not worth a draw call.
    pub(super) fn draws(&self, view: &View, min_radius: f32, out: &mut Vec<Draw>) {
        for prop in self.tracker.drawables() {
            let (false, Some(model)) = (prop.hidden, &prop.model) else { continue };
            let center = prop.world.transform_point3(model.center);
            let scale = prop.world.x_axis.truncate().length().max(prop.world.y_axis.truncate().length()).max(prop.world.z_axis.truncate().length());
            let radius = model.half_extents.length() * scale;
            let distance = (center - view.pos).length();
            if !view.sees_at_distance(center, radius, distance) || view.screen_radius(radius, distance) < min_radius {
                continue;
            }
            for (s, lit) in model.sections.iter().zip(&prop.lit) {
                let (blend, cutoff) = match s.finish {
                    Finish::Opaque => (Blend::Opaque, 0.0),
                    Finish::Masked => (Blend::Mask, 0.5),
                    Finish::Glass => (Blend::Alpha, 0.0),
                    Finish::Additive => (Blend::Add, 0.0),
                    Finish::Modulate => (Blend::Multiply, 0.0),
                };
                let light = match s.finish {
                    Finish::Modulate => Light::Unlit2x,
                    _ if lit.is_some() => Light::Vertex,
                    Finish::Additive => Light::Unlit,
                    _ => Light::Dynamic,
                };
                let grey = s.texture.is_none() && !matches!(s.finish, Finish::Additive | Finish::Modulate);
                out.push(Draw {
                    mesh: lit.unwrap_or(s.mesh),
                    tex: s.texture,
                    lightmap: None,
                    model: prop.world,
                    joints: None,
                    color: if grey { [0.5, 0.5, 0.5, 1.0] } else { [1.0; 4] },
                    blend,
                    cutoff,
                    two_sided: s.two_sided,
                    light,
                    uv: Mat3::IDENTITY.to_cols_array(),
                    depth: distance - s.bias,
                    overlay: false,
                });
            }
        }
    }
}

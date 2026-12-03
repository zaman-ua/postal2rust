//! Skeletal characters: one rig per actor ([`crate::draw::characters`]), posed from its animation
//! instance and skinned on the GPU.

use super::store::Store;
use crate::draw::characters::{bounds, draw_scale, mesh_to_world, pick_lod, render_hidden, OwnBody, RigTracker, Rigs, Watch};
use glam::{Mat3, Mat4, Vec3};
use p2anim::model::{c_mat, rig_model, skin_alpha, RigData, SkinAlpha, SkinSection};
use p2game::host::GameHost;
use p2gles::bridge::{Link, View};
use p2gles::dynamic::{Blend, Draw, Light, MeshIn};
use p2scene::scene::to_bevy;
use std::collections::HashMap;
use std::sync::Arc;
use upkg::library::{Library, Obj};
use uscript::vm::{ObjId, Vm};

/// A decoded mesh on the GPU, shared by every skin of it.
struct Mesh {
    data: RigData,
    inverse_bind: Vec<Mat4>,
    parts: Vec<Part>,
    /// `lods[k][part]` is LOD `k + 1` of `parts[part]`.
    lods: Vec<Vec<Option<u64>>>,
}

struct Part {
    slot: usize,
    material: Option<Obj>,
    mesh: u64,
}

#[derive(Clone, Copy)]
struct Surface {
    texture: Option<u64>,
    masked: bool,
}

pub(super) struct Rig {
    mesh: Arc<Mesh>,
    /// Per part.
    surfaces: Vec<Surface>,
    lod: usize,
    /// The skinning matrices last posed.
    pose: Option<Arc<Vec<Mat4>>>,
}

#[derive(Default)]
struct Meshes(HashMap<(String, usize), Option<Arc<Mesh>>, foldhash::fast::FixedState>);

#[derive(Default)]
pub(super) struct Characters {
    meshes: Meshes,
    pub(super) tracker: RigTracker<Rig>,
}

fn upload(store: &mut Store, link: &mut Link, s: &SkinSection) -> Option<u64> {
    store.mesh(link, &MeshIn { pos: &s.positions, normal: Some(&s.normals), uv0: Some(&s.uvs), uv1: None, color: None, joints: Some(&s.joints), weights: Some(&s.weights), indices: &s.indices })
}

impl Meshes {
    fn get(&mut self, store: &mut Store, link: &mut Link, lib: &Library, obj: &Obj) -> Option<Arc<Mesh>> {
        self.0
            .entry(obj.key())
            .or_insert_with(|| {
                let model = rig_model(lib, obj, &[])?;
                let mut parts = Vec::new();
                for p in &model.parts {
                    parts.push(Part { slot: p.slot, material: p.material.clone(), mesh: upload(store, link, &p.section)? });
                }
                let lods = model.lods.iter().map(|l| l.iter().map(|s| s.as_ref().and_then(|s| upload(store, link, s))).collect()).collect();
                Some(Arc::new(Mesh { data: model.data, inverse_bind: model.inverse_bind, parts, lods }))
            })
            .clone()
    }
}

struct Maker<'a> {
    meshes: &'a mut Meshes,
    store: &'a mut Store,
    link: &'a mut Link,
    lib: &'a Library,
}

impl Maker<'_> {
    fn surfaces(&mut self, mesh: &Mesh, skins: &[Option<Obj>]) -> Vec<Surface> {
        mesh.parts
            .iter()
            .map(|p| {
                let material = skins.get(p.slot).cloned().flatten().or_else(|| p.material.clone());
                Surface {
                    texture: material.as_ref().and_then(|m| self.store.material(self.link, self.lib, m, false)),
                    masked: material.as_ref().is_some_and(|m| skin_alpha(self.lib, m) == SkinAlpha::Mask),
                }
            })
            .collect()
    }
}

impl Rigs for Maker<'_> {
    type Rig = Rig;

    fn create(&mut self, _: ObjId, mesh: &Obj, skins: &[Option<Obj>]) -> Option<Rig> {
        let mesh = self.meshes.get(self.store, self.link, self.lib, mesh)?;
        let surfaces = self.surfaces(&mesh, skins);
        Some(Rig { mesh, surfaces, lod: 0, pose: None })
    }

    fn remove(&mut self, _: Rig) {}

    fn reskin(&mut self, rig: &mut Rig, _: &Obj, skins: &[Option<Obj>]) -> Option<usize> {
        let mesh = rig.mesh.clone();
        rig.surfaces = self.surfaces(&mesh, skins);
        Some(rig.surfaces.len())
    }
}

impl Characters {
    /// Makes rigs for actors that appeared since the last frame, drops those of actors that went.
    pub(super) fn sync(&mut self, host: &GameHost, vm: &Vm, store: &mut Store, link: &mut Link) -> usize {
        self.tracker.sync(host, vm, &mut Maker { meshes: &mut self.meshes, store, link, lib: &host.lib })
    }

    /// Poses the rigs `view` could see and adds their draws. The others cost neither a pose nor
    /// matrices (script reads bones through the animation instance, which computes them on demand).
    pub(super) fn draws(&mut self, host: &GameHost, vm: &Vm, view: &View, own: Option<&OwnBody>, out: &mut Vec<Draw>) {
        let c = c_mat();
        let ci = c.inverse();
        let mut anims = host.anims.borrow_mut();
        let watch = Watch::frame(vm);
        for (&a, tracked) in &mut self.tracker.rigs {
            let rig = &mut tracked.rig;
            let hidden = render_hidden(vm, a)
                || own.is_some_and(|o| o.contains(vm, a))
                || anims.get(&a).is_some_and(|x| bounds(vm, a, x).is_some_and(|(center, radius)| !view.sees(center, radius)));
            watch.rig(vm, a, hidden, &anims);
            if hidden {
                continue;
            }
            if !rig.mesh.lods.is_empty() {
                let distance = (view.pos - to_bevy(vm.actor_loc(a))).length() / draw_scale(vm, a);
                rig.lod = pick_lod(distance, rig.lod, rig.mesh.lods.len() + 1);
            }
            // A rig whose actor lost its animation instance keeps its last pose.
            if let Some(x) = anims.get_mut(&a) {
                let to_world = c * mesh_to_world(vm, a, x);
                rig.pose = Some(Arc::new(x.inst.bone_matrices().iter().zip(&rig.mesh.inverse_bind).map(|(m, bind)| to_world * *m * ci * *bind).collect()));
            }
            let Some(pose) = &rig.pose else { continue };
            // A sphere of 3 m about the root bone, as the Bevy frontend culls.
            let Some(root) = pose.first().zip(rig.mesh.inverse_bind.first()).map(|(skin, bind)| (*skin * bind.inverse()).w_axis.truncate()) else { continue };
            let distance = (root - view.pos).length();
            if !view.sees_at_distance(root, 3.0, distance) {
                continue;
            }
            for (i, (part, surface)) in rig.mesh.parts.iter().zip(&rig.surfaces).enumerate() {
                // The wanted level, or the nearest finer one that has faces for this part.
                let mesh = (1..=rig.lod).rev().find_map(|k| rig.mesh.lods[k - 1][i]).unwrap_or(part.mesh);
                out.push(Draw {
                    mesh,
                    tex: surface.texture,
                    lightmap: None,
                    model: Mat4::IDENTITY,
                    joints: Some(pose.clone()),
                    color: if surface.texture.is_some() { [1.0; 4] } else { [0.7, 0.6, 0.5, 1.0] },
                    blend: if surface.masked { Blend::Mask } else { Blend::Opaque },
                    cutoff: if surface.masked { 0.5 } else { 0.0 },
                    two_sided: false,
                    light: Light::Dynamic,
                    uv: Mat3::IDENTITY.to_cols_array(),
                    depth: distance,
                    overlay: false,
                });
            }
        }
    }
}

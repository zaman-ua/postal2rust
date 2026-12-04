//! Skeletal characters: one rig per actor ([`crate::draw::characters`]), posed from its animation
//! instance and skinned on the GPU.

use super::store::Store;
use crate::draw::characters::{bounds, draw_scale, mesh_to_world, pick_lod, render_hidden, skins_of, OwnBody, RigTracker, Rigs, Watch};
use glam::{Mat3, Mat4, Vec3};
use p2anim::hdmesh::Variant;
use p2anim::model::{c_mat, rig_model, skin_alpha, SkinAlpha, SkinSection};
use p2game::host::{ActorAnim, GameHost};
use p2gles::bridge::{Link, View};
use p2gles::dynamic::{Blend, Draw, Light, MeshIn};
use p2scene::scene::to_render;
use std::collections::HashMap;
use std::sync::Arc;
use upkg::library::{Library, Obj};
use uscript::prop;
use uscript::vm::{ObjId, Value, Vm};

/// A decoded mesh on the GPU, shared by every skin of it.
struct Mesh {
    inverse_bind: Vec<Mat4>,
    parts: Vec<Part>,
    /// `lods[k][part]` is LOD `k + 1` of `parts[part]`.
    lods: Vec<Vec<Option<u64>>>,
    /// Per part: the twice-smoothed full LOD for close up (smoothed-model pack), if any.
    near: Vec<Option<u64>>,
    /// Per part: the authored full LOD where `parts` holds the smoothed one, for the middle distance.
    plain: Vec<Option<u64>>,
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

impl Rig {
    /// Skinning matrices from the animation instance, placed by `to_world` (Unreal space).
    fn skin(&mut self, to_world: Mat4, x: &mut ActorAnim) {
        let c = c_mat();
        let (to_world, ci) = (c * to_world, c.inverse());
        self.pose = Some(Arc::new(x.inst.bone_matrices().iter().zip(&self.mesh.inverse_bind).map(|(m, bind)| to_world * *m * ci * *bind).collect()));
    }

    fn draws(&self, distance: f32, out: &mut Vec<Draw>) {
        let Some(pose) = &self.pose else { return };
        let near = self.lod == 0 && distance < near_distance();
        let plain = self.lod == 0 && distance > smooth_distance();
        for (i, (part, surface)) in self.mesh.parts.iter().zip(&self.surfaces).enumerate() {
            // The wanted level, or the nearest finer one that has faces for this part.
            let mesh = (1..=self.lod).rev().find_map(|k| self.mesh.lods[k - 1][i]).unwrap_or(part.mesh);
            let mesh = if near {
                self.mesh.near.get(i).copied().flatten().unwrap_or(mesh)
            } else if plain {
                self.mesh.plain.get(i).copied().flatten().unwrap_or(mesh)
            } else {
                mesh
            };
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

#[derive(Default)]
struct Meshes(HashMap<(String, usize), Option<Arc<Mesh>>, foldhash::fast::FixedState>);

#[derive(Default)]
pub(super) struct Characters {
    meshes: Meshes,
    pub(super) tracker: RigTracker<Rig>,
    /// First-person rigs by actor, with the mesh they were made for; None: that mesh cannot be.
    view_models: HashMap<ObjId, (String, Option<Rig>), foldhash::fast::FixedState>,
}

/// `P2GAME_SMOOTH=0`: characters as authored even with a smoothed-model pack installed.
fn smooth_models() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| p2anim::hdmesh::installed() && std::env::var("P2GAME_SMOOTH").map_or(true, |v| v != "0"))
}

/// Closer than this (metres; first-person arms always), a rig draws its twice-smoothed mesh:
/// `P2GAME_SMOOTH_NEAR`, 0 (off) by default. Sixteen times the authored triangles: the weapon in
/// hand alone was 44 thousand, 2 ms of GPU time on the board, and looks the same as smoothed once.
/// It halves when the GL thread falls behind.
fn near_base() -> f32 {
    static D: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *D.get_or_init(|| std::env::var("P2GAME_SMOOTH_NEAR").ok().and_then(|s| s.parse().ok()).unwrap_or(0.0))
}

fn near_distance() -> f32 {
    near_base() * (1.0 - 0.5 * p2gles::adapt::pressure())
}

/// Farther than this (metres), a rig at the full LOD draws the authored mesh: about 90 pixels tall
/// at 800x480, where the rounder silhouette no longer shows but its four times the triangles still
/// cost the GPU (2.6 ms in the view from save 18 with all the smoothed meshes). `P2GAME_SMOOTH_FAR`
/// changes it; it shrinks when the GL thread falls behind.
fn smooth_distance() -> f32 {
    static D: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    let d = *D.get_or_init(|| std::env::var("P2GAME_SMOOTH_FAR").ok().and_then(|s| s.parse().ok()).unwrap_or(8.0));
    d * (1.0 - 0.5 * p2gles::adapt::pressure())
}

/// `P2GAME_SMOOTH_LOD1=1`: the smoothed second LOD from the pack too (past 12 m: 30-60 pixels tall).
fn smooth_lod1() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("P2GAME_SMOOTH_LOD1").is_ok_and(|v| v != "0"))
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
                // Smoothed sections from the pack replace the authored ones part by part.
                let key = smooth_models().then(|| obj.pkg.full_path(upkg::ObjRef::Export(obj.export)).to_ascii_lowercase());
                let baked = |v: Variant, i: usize| key.as_deref().and_then(|k| p2anim::hdmesh::lookup(k, v, i));
                let mut parts = Vec::new();
                let mut near = Vec::new();
                let mut plain = Vec::new();
                for (i, p) in model.parts.iter().enumerate() {
                    let full = baked(Variant::Full, i);
                    parts.push(Part { slot: p.slot, material: p.material.clone(), mesh: upload(store, link, full.as_ref().unwrap_or(&p.section))? });
                    near.push((near_base() > 0.0).then(|| baked(Variant::Near, i)).flatten().and_then(|s| upload(store, link, &s)));
                    plain.push(if full.is_some() { upload(store, link, &p.section) } else { None });
                }
                let lods = model
                    .lods
                    .iter()
                    .enumerate()
                    .map(|(k, l)| l.iter().enumerate().map(|(i, s)| {
                        let smoothed = (k == 0 && smooth_lod1()).then(|| baked(Variant::Lod1, i)).flatten();
                        smoothed.as_ref().or(s.as_ref()).and_then(|s| upload(store, link, s))
                    }).collect())
                    .collect();
                Some(Arc::new(Mesh { inverse_bind: model.inverse_bind, parts, lods, near, plain }))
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

    /// Forgets every rig (the level went away).
    pub(super) fn clear(&mut self) {
        self.tracker.clear();
        self.view_models.clear();
    }

    /// Adds the draws of the view model's actors, each posed by its own animation instance.
    pub(super) fn view_model(&mut self, host: &GameHost, vm: &mut Vm, wanted: &[(ObjId, f32)], eye: Vec3, store: &mut Store, link: &mut Link, out: &mut Vec<Draw>) {
        self.view_models.retain(|&a, _| vm.objects.get(a).is_some_and(|o| !o.deleted));
        for &(a, _) in wanted {
            let path = vm.field(a, prop!("Mesh")).and_then(Value::as_resource).unwrap_or_default().to_string();
            if self.view_models.get(&a).is_some_and(|(made, _)| made.eq_ignore_ascii_case(&path)) {
                continue;
            }
            let mut rig = None;
            if !path.is_empty() && host.ensure(vm, a) {
                let mesh = host.anims.borrow().get(&a).map(|x| x.mesh.obj.clone());
                if let Some(mesh) = mesh {
                    rig = Maker { meshes: &mut self.meshes, store, link, lib: &host.lib }.create(a, &mesh, &skins_of(vm, host, a));
                }
            }
            match &rig {
                Some(_) => println!("FP rig for {} ({path})", vm.object_name(a)),
                None => println!("FP rig FAILED for {} ({path:?})", vm.object_name(a)),
            }
            self.view_models.insert(a, (path, rig));
        }
        let mut anims = host.anims.borrow_mut();
        for &(a, _) in wanted {
            let Some((_, Some(rig))) = self.view_models.get_mut(&a) else { continue };
            if let Some(x) = anims.get_mut(&a) {
                rig.skin(mesh_to_world(vm, a, x), x);
            }
            rig.draws((Vec3::ZERO - eye).length().min(1.0), out);
        }
    }

    /// Poses the rigs `view` could see and adds their draws. The others cost neither a pose nor
    /// matrices (script reads bones through the animation instance, which computes them on demand).
    pub(super) fn draws(&mut self, host: &GameHost, vm: &Vm, view: &View, own: Option<&OwnBody>, out: &mut Vec<Draw>) {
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
                let distance = (view.pos - to_render(vm.actor_loc(a))).length() / draw_scale(vm, a);
                rig.lod = pick_lod(distance, rig.lod, rig.mesh.lods.len() + 1);
            }
            // A rig whose actor lost its animation instance keeps its last pose.
            if let Some(x) = anims.get_mut(&a) {
                rig.skin(mesh_to_world(vm, a, x), x);
            }
            let Some(pose) = &rig.pose else { continue };
            // A sphere of 3 m about the root bone, as the old Bevy frontend culled.
            let Some(root) = pose.first().zip(rig.mesh.inverse_bind.first()).map(|(skin, bind)| (*skin * bind.inverse()).w_axis.truncate()) else { continue };
            let distance = (root - view.pos).length();
            if !view.sees_at_distance(root, 3.0, distance) {
                continue;
            }
            rig.draws(distance, out);
        }
    }
}

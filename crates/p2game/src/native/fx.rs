//! Script-driven particles, fluids and projector decals: the snapshots of `p2game::fx_glue`,
//! built into batches by [`p2fx::draw`] and kept on the GPU.

use super::store::Store;
use glam::{Quat, Vec3};
use p2fx::draw::{Batches, Key, Look};
use p2fx::geom::{to_render, to_unreal, Batch, View};
use p2fx::load::TexData;
use p2fx::vm::FxFrame;
use p2gles::bridge::Link;
use p2gles::dynamic::{MeshIn, ParticleDraw};
use p2scene::scene::PixelFormat;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// A batch on the GPU.
struct Slot {
    mesh: u64,
    texture: Option<u64>,
    look: Look,
}

impl Slot {
    fn draw(&self) -> ParticleDraw {
        ParticleDraw { mesh: self.mesh, tex: self.texture, style: self.look.style, z_test: self.look.z_test, z_write: self.look.z_write, alpha_ref: self.look.alpha_reference(), alpha_test: self.look.alpha_test, order: self.look.sort_order() }
    }
}

#[derive(Default)]
struct Gpu {
    /// By texture data and wrap mode; the data is held so that its address stays its own.
    textures: HashMap<(usize, bool), (Arc<TexData>, Option<u64>)>,
    blend: Vec<[f32; 4]>,
}

impl Gpu {
    fn texture(&mut self, store: &mut Store, link: &mut Link, data: &Arc<TexData>, repeat: bool) -> Option<u64> {
        self.textures
            .entry((Arc::as_ptr(data) as usize, repeat))
            .or_insert_with(|| {
                let mut mips = Vec::new();
                let mut offset = 0;
                for level in 0..data.levels.max(1) {
                    let size = ((data.width >> level).max(1) * (data.height >> level).max(1) * 4) as usize;
                    let Some(mip) = data.rgba.get(offset..offset + size) else { break };
                    mips.push(mip.to_vec());
                    offset += size;
                }
                (data.clone(), store.texture(link, data.width, data.height, PixelFormat::Rgba8, mips, repeat))
            })
            .1
    }

    /// Uploads `batch` into `slot` (made with `look` if there is none yet) and adds its draw.
    fn show(&mut self, store: &mut Store, link: &mut Link, slot: &mut Option<Slot>, batch: &Batch, look: impl FnOnce() -> Look, out: &mut Vec<ParticleDraw>) {
        // Three vertices or fewer make no quad.
        if batch.positions.len() <= 3 {
            return;
        }
        self.blend.clear();
        // Particle meshes carry their sub-image blend in the weights slot.
        self.blend.extend(batch.blend.iter().map(|&b| [b, 0.0, 0.0, 0.0]));
        let mesh = MeshIn { pos: &batch.positions, normal: None, uv0: Some(&batch.uv0), uv1: Some(&batch.uv1), color: Some(&batch.colors), joints: None, weights: Some(&self.blend), indices: &batch.indices };
        match slot {
            Some(s) => {
                if !store.update_mesh(link, s.mesh, &mesh) {
                    return;
                }
            }
            None => {
                let Some(mesh) = store.mesh(link, &mesh) else { return };
                let look = look();
                let texture = look.texture.as_ref().and_then(|t| self.texture(store, link, t, look.repeat));
                *slot = Some(Slot { mesh, texture, look });
            }
        }
        out.extend(slot.as_ref().map(Slot::draw));
    }
}

#[derive(Default)]
pub(super) struct Effects {
    /// Where the level's frame hook puts each snapshot.
    pub(super) queue: Arc<Mutex<Option<FxFrame>>>,
    frame: Option<FxFrame>,
    batches: Batches,
    systems: HashMap<Key, Option<Slot>>,
    decals: HashMap<u64, Option<Slot>>,
    gpu: Gpu,
}

impl Effects {
    /// Forgets the effects of the level that went away.
    pub(super) fn clear(&mut self, store: &mut Store, link: &mut Link) {
        for (_, slot) in self.systems.drain() {
            if let Some(s) = slot {
                store.remove_mesh(link, s.mesh);
            }
        }
        for (_, slot) in self.decals.drain() {
            if let Some(s) = slot {
                store.remove_mesh(link, s.mesh);
            }
        }
        for (_, (_, texture)) in self.gpu.textures.drain() {
            if let Some(t) = texture {
                store.remove_texture(link, t);
            }
        }
        self.batches = Batches::default();
        self.frame = None;
    }

    /// Takes the newest snapshot. Returns the camera it asks for (demos, screenshots), render
    /// space: (eye, target).
    pub(super) fn receive(&mut self) -> Option<(Vec3, Vec3)> {
        if let Some(f) = self.queue.lock().unwrap_or_else(|p| p.into_inner()).take() {
            self.frame = Some(f);
        }
        let (eye, target) = self.frame.as_ref()?.camera?;
        Some((to_render(Vec3::from(eye)), to_render(Vec3::from(target))))
    }

    /// Adds the particle and decal draws as seen from `eye` / `rotation` (render space); those of
    /// systems on the held weapon go to `first_person`, facing that camera.
    pub(super) fn draws(&mut self, eye: Vec3, rotation: Quat, held: (Vec3, Quat), store: &mut Store, link: &mut Link, out: &mut Vec<ParticleDraw>, first_person: &mut Vec<ParticleDraw>) {
        let Effects { frame, batches, systems, decals, gpu, .. } = self;
        let Some(frame) = frame else { return };
        let facing = |eye: Vec3, rotation: Quat| {
            let direction = |v: Vec3| Vec3::new(v.x, v.z, v.y);
            View { location: to_unreal(eye), forward: direction(rotation * Vec3::NEG_Z), up: direction(rotation * Vec3::Y), right: direction(rotation * Vec3::X) }
        };
        let held = Some(facing(held.0, held.1)).filter(|_| std::env::var_os("P2FX_NO_FP_LAYER").is_none());
        batches.systems(frame, &facing(eye, rotation), held.as_ref(), |s| {
            let out = if s.first_person { &mut *first_person } else { &mut *out };
            gpu.show(store, link, systems.entry(s.key).or_default(), s.batch, || s.look(), out)
        });
        systems.retain(|key, slot| {
            let keep = batches.contains(key);
            if let (false, Some(s)) = (keep, slot) {
                store.remove_mesh(link, s.mesh);
            }
            keep
        });
        // Decal geometry never changes: uploaded once.
        let mut alive = HashSet::new();
        for d in p2fx::draw::decals(frame) {
            alive.insert(d.id);
            match decals.entry(d.id).or_default() {
                Some(s) => out.push(s.draw()),
                slot => gpu.show(store, link, slot, &d.batch, || Look::decal(d), out),
            }
        }
        decals.retain(|id, slot| {
            let keep = alive.contains(id);
            if let (false, Some(s)) = (keep, slot) {
                store.remove_mesh(link, s.mesh);
            }
            keep
        });
    }
}

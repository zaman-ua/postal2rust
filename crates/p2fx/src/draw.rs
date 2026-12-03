//! What of a [`FxFrame`] has to be drawn: one batch of triangles per (system, sub-emitter / mesh
//! section) and one per decal. Shared by the renderers.

use crate::geom::{Batch, View, build_emitter_def, build_mesh_section};
use crate::load::{FxEmitter, TexData};
use crate::vm::{FxFrame, SysSnap};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use upkg::emitter::{DrawStyle, EmitterKind, ParticleEmitter};

/// A batch of a running system: (system id, sub-emitter, section).
pub type Key = (u64, usize, usize);

/// How a batch is drawn.
#[derive(Clone)]
pub struct Look {
    /// EParticleDrawStyle as a byte.
    pub style: u8,
    pub z_test: bool,
    pub z_write: bool,
    pub texture: Option<Arc<TexData>>,
    pub repeat: bool,
    pub alpha_test: bool,
    pub alpha_ref: i32,
    /// Position among the sub-emitters of its system.
    pub order: i32,
}

impl Look {
    /// Draw order among particle batches, ascending.
    pub fn sort_order(&self) -> f32 {
        self.order as f32 * -0.001
    }

    /// The alpha test reference, 0..1.
    pub fn alpha_reference(&self) -> f32 {
        self.alpha_ref.clamp(0, 255) as f32 / 255.0
    }

    /// The batch of sub-emitter `index` (or of one section of its mesh).
    pub fn of(def: &ParticleEmitter, res: &FxEmitter, section: Option<usize>, index: usize) -> Look {
        let mut look = Look { style: def.draw_style as u8, z_test: def.z_test, z_write: def.z_write, texture: res.texture.clone(), repeat: def.kind == EmitterKind::Beam, alpha_test: def.alpha_test, alpha_ref: def.alpha_ref, order: index as i32 };
        if let (Some(s), Some(mesh)) = (section, &res.mesh) {
            let section = &mesh.sections[s];
            if def.use_mesh_blend_mode {
                (look.style, look.z_test, look.z_write) = (section.style as u8, true, section.style == DrawStyle::Regular);
            }
            look.texture = section.texture.clone();
            look.alpha_test |= section.masked;
            look.repeat = true;
        }
        look
    }

    /// A projector decal.
    pub fn decal(decal: &crate::decal::DecalDraw) -> Look {
        Look { style: decal.style as u8, z_test: true, z_write: false, texture: decal.texture.clone(), repeat: false, alpha_test: false, alpha_ref: 0, order: -50 }
    }
}

/// One batch of a system for this frame.
pub struct SystemBatch<'a> {
    pub key: Key,
    pub system: &'a SysSnap,
    pub section: Option<usize>,
    /// Empty when there is nothing to show.
    pub batch: &'a Batch,
    /// The key was not there in the previous call.
    pub new: bool,
    /// Built for the first-person view.
    pub first_person: bool,
    pub view: View,
}

impl SystemBatch<'_> {
    pub fn emitter(&self) -> usize {
        self.key.1
    }

    pub fn look(&self) -> Look {
        let i = self.key.1;
        Look::of(&self.system.defs[i], &self.system.res[i], self.section, i)
    }
}

/// Builds the batches frame after frame.
#[derive(Default)]
pub struct Batches {
    known: HashSet<Key>,
    /// First batches of keys that were new last time. A renderer that cannot show something on the
    /// frame it creates it would never show an effect that lives a single frame (pistol / shotgun
    /// muzzle flash, life 0.05 s); the first batch is therefore given again next time, if the
    /// system has nothing newer to draw by then (FIDELITY #9, p10 shotgun cloud).
    held: HashMap<Key, Batch>,
}

impl Batches {
    /// Calls `each` for every batch of `frame`, facing `view`. Systems attached to the held weapon
    /// face `first_person` where there is one. Keys not passed to `each` are gone.
    pub fn systems(&mut self, frame: &FxFrame, view: &View, first_person: Option<&View>, mut each: impl FnMut(SystemBatch)) {
        let mut alive = HashSet::new();
        let held = std::mem::take(&mut self.held);
        let mut batch = Batch::default();
        for system in &frame.systems {
            let (view, first_person) = match first_person {
                Some(v) if system.first_person => (v, true),
                _ => (view, false),
            };
            for (i, def) in system.defs.iter().enumerate() {
                let state = &system.state.emitters[i];
                let res = &system.res[i];
                let sections = match (&res.mesh, def.kind == EmitterKind::Mesh) {
                    (Some(m), true) => (0..m.sections.len()).map(Some).collect(),
                    (None, true) => vec![],
                    _ => vec![None],
                };
                for section in sections {
                    let key = (system.id, i, section.unwrap_or(0));
                    batch.clear();
                    if !(state.disabled && state.live == 0) {
                        match (section, &res.mesh) {
                            (Some(s), Some(m)) => build_mesh_section(def, state, &system.owner, m, s, &mut batch),
                            _ => build_emitter_def(def, state, &system.owner, view, &mut batch),
                        }
                    }
                    let new = !self.known.contains(&key);
                    if batch.is_empty() {
                        if let Some(b) = held.get(&key) {
                            batch.clone_from(b);
                        }
                    }
                    alive.insert(key);
                    each(SystemBatch { key, system, section, batch: &batch, new, first_person, view: *view });
                    if new && !batch.is_empty() {
                        self.held.insert(key, batch.clone());
                    }
                }
            }
        }
        self.known = alive;
    }

    /// True if the last call had `key`.
    pub fn contains(&self, key: &Key) -> bool {
        self.known.contains(key)
    }
}

/// The decals of `frame` to draw (`P2FX_NO_DECALS=1`: none). Their geometry never changes.
pub fn decals(frame: &FxFrame) -> impl Iterator<Item = &Arc<crate::decal::DecalDraw>> {
    let none = std::env::var_os("P2FX_NO_DECALS").is_some();
    frame.decals.iter().filter(move |_| !none)
}

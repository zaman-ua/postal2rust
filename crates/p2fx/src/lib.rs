//! p2fx: Unreal Engine 2 particle systems (Emitter / ParticleEmitter), loading POSTAL 2 emitter
//! classes and placed Emitter actors from the user's own install. The simulation, VM bridge,
//! geometry and decals are renderer-independent (glam math); the Bevy adapter is behind the
//! `bevy` feature.
//!
//! - [`load`] resolves classes / actors into self-contained [`load::FxSystem`] definitions.
//! - [`sim`] is the CPU simulation (UE2 rules, Unreal space).
//! - [`geom`] builds per-sub-emitter vertex batches (billboards, strips, sparks, beams, meshes).
//! - [`draw`] walks a frame of script-driven effects for a renderer: what to draw and how.
//! - `FxPlugin` (feature `bevy`) ticks every emitter in parallel, rebuilds the batches in parallel and uploads one
//!   mesh per sub-emitter drawn with `ParticleMaterial`, which reproduces the UE2 draw styles.
//!
//! Use: add `FxPlugin`, then `spawn_emitter(&mut commands, system, transform)`.
//!
//! Script-driven effects (Emitter actors living in the uscript VM, fluids, projector decals):
//! [`vm`] (simulation bridge + natives, no Bevy world needed), [`decal`], and `FxVmPlugin` /
//! `render_vm::FxFrameQueue` (feature `bevy`) to draw the per-frame snapshot.

pub mod collide;
pub mod decal;
pub mod draw;
pub mod geom;
pub mod load;
#[cfg(feature = "bevy")]
mod plugin;
#[cfg(feature = "bevy")]
pub mod render_vm;
pub mod sim;
pub mod vm;

pub use load::FxLibrary;
#[cfg(feature = "bevy")]
pub use plugin::*;
#[cfg(feature = "bevy")]
pub use render_vm::{FxFrameQueue, FxVmPlugin};

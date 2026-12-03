//! p2fx: Unreal Engine 2 particle systems (Emitter / ParticleEmitter), loading POSTAL 2 emitter
//! classes and placed Emitter actors from the user's own install. The simulation, VM bridge,
//! geometry and decals are renderer-independent (glam math).
//!
//! - [`load`] resolves classes / actors into self-contained [`load::FxSystem`] definitions.
//! - [`sim`] is the CPU simulation (UE2 rules, Unreal space).
//! - [`geom`] builds per-sub-emitter vertex batches (billboards, strips, sparks, beams, meshes).
//! - [`draw`] walks a frame of script-driven effects for a renderer: what to draw and how.
//!
//! Script-driven effects (Emitter actors living in the uscript VM, fluids, projector decals):
//! [`vm`] (simulation bridge + natives) and [`decal`]; [`draw`] hands a frame of them to a renderer.

pub mod collide;
pub mod decal;
pub mod draw;
pub mod geom;
pub mod load;
pub mod sim;
pub mod vm;

pub use load::FxLibrary;

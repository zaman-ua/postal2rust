//! Shared character support for POSTAL 2 skeletal meshes:
//! - [`runtime`]: UE2 animation runtime (channels, tweening, blending,
//!   notifies, bone controllers, root motion, attachments). This is what the game VM's actor
//!   animation natives call.
//! - [`notify`]: decoding of `AnimNotify_*` objects.
//! - [`character`]: appearance from class defaults.
//! - [`model`]: decoded geometry, skins and textures, for any renderer.
//! - [`space`]: Unreal <-> render space conversions (glam only).

pub mod character;
pub mod model;
pub mod notify;
pub mod notify_host;
pub mod ragdoll;
pub mod runtime;
pub mod space;
pub mod subdiv;
pub mod hdmesh;

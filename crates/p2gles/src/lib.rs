//! p2gles: thin OpenGL ES 3.0 renderer for POSTAL 2 (UE2-style baked lighting).
//! The `p2gles` binary is a standalone fly-through viewer; `p2game` drives [`bridge`] (frame
//! protocol, render thread) on top of [`renderer::Renderer`] and [`dynamic`].

pub mod adapt;
pub mod bridge;
pub mod dynamic;
pub mod occlude;
mod program;
pub mod renderer;
mod shaders;
mod stream;

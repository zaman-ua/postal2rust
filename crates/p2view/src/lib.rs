//! p2view library: builds renderable scenes from POSTAL 2 maps in the user's own install and
//! spawns them into a Bevy world. Used by the p2view viewer binary and other front ends.

pub mod baked;
pub mod outdoor;
pub use p2scene::projectors;
pub use p2scene::scene;
pub mod spawn;
pub use p2scene::terrain_clip;
pub mod uvanim;
pub mod zones;

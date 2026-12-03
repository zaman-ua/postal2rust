//! p2scene: builds renderable scene data from POSTAL 2 maps in the user's own install, with no
//! renderer or ECS dependency (glam math only). Used by the GLES renderer and by p2view's Bevy
//! spawner.

pub mod deco;
pub mod light;
pub mod projectors;
pub mod scene;
pub mod terrain_clip;
pub mod uvanim;
pub mod zones;

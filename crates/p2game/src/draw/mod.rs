//! What the window frontends share on the way to p2gles; nothing here knows an engine.
//!
//! - [`camera`], [`fog`]: where the camera is, how it sees, the zone's distance fog;
//! - [`characters`]: which actors are drawn as skeletal characters, one rig each;
//! - [`hud`]: the HUD and menus straight from the canvas queue;
//! - [`level`]: a level's scene, built ahead, and which of it stays baked;
//! - [`stats`]: the periodic frame report.

pub(crate) mod camera;
pub(crate) mod characters;
pub(crate) mod fog;
pub(crate) mod hud;
pub(crate) mod level;
pub(crate) mod stats;

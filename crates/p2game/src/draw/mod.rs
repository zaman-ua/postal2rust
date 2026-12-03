//! What the window frontends share on the way to p2gles; nothing here knows an engine.
//!
//! - [`hud`]: the HUD and menus straight from the canvas queue;
//! - [`level`]: a level's scene, built ahead, and which of it stays baked;
//! - [`stats`]: the periodic frame report.

pub(crate) mod hud;
pub(crate) mod level;
pub(crate) mod stats;

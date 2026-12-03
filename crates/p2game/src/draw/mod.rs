//! What the window frontends share on the way to p2gles; nothing here knows an engine.
//!
//! - [`camera`], [`fog`]: where the camera is, how it sees, the zone's distance fog;
//! - [`characters`]: which actors are drawn as skeletal characters, one rig each;
//! - [`props`]: static mesh actors drawn besides the baked world, one drawable each;
//! - [`movers`]: the map's static mesh actors that can still move;
//! - [`firstperson`]: what Canvas.DrawActor asks for: the view model's actors, camera and light;
//! - [`testhooks`]: commands, probes and screenshots scheduled from the environment;
//! - [`hud`]: the HUD and menus straight from the canvas queue;
//! - [`level`]: a level's scene, built ahead, and which of it stays baked;
//! - [`stats`], [`report`]: the periodic reports in the log.

pub(crate) mod camera;
pub(crate) mod characters;
pub(crate) mod fog;
pub(crate) mod firstperson;
pub(crate) mod hud;
pub(crate) mod movers;
pub(crate) mod pilot;
pub(crate) mod props;
pub(crate) mod report;
pub(crate) mod level;
pub(crate) mod stats;
pub(crate) mod testhooks;
pub(crate) mod video;

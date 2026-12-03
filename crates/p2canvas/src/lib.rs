//! UE2 Canvas (HUD and menu 2D drawing), renderer-independent.
//!
//! - [`canvas::Canvas`]: the script-visible Canvas state and the native drawing operations
//!   (DrawTile, DrawText, StrLen, TextSize, ...), queueing textured quads. No renderer in its
//!   logic, so VM natives and tests can drive it directly.
//! - [`font::CanvasFont`]: bitmap fonts loaded from the user's packages.
//! - [`eval::MaterialDb`]: flattens material graphs (Shader, Combiner, FinalBlend, ColorModifier,
//!   TexPanner/Rotator/Scaler/Oscillator, ConstantColor, FadeColor, MaterialSwitch, animated
//!   textures) into something one shader can draw, animated by time.
//! - [`batch::Batcher`]: groups the queue into draw calls with evaluated materials and decoded
//!   textures, for any renderer.

pub mod batch;
pub mod canvas;
pub mod eval;
pub mod font;
pub mod natives;
pub mod shell;

pub use canvas::{Canvas, DrawItem, MaterialSizer, Rgba, style};
pub use font::CanvasFont;

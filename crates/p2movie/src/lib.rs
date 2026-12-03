//! Clean-room id RoQ movie playback for POSTAL 2 (`Movies\*.RoQ`).
//!
//! * [`roq`]: chunk parser and decoder (VQ codebooks, 4x4/2x2 blocks, motion compensation,
//!   DPCM audio).
//! * [`player`]: the UE2 `Movie` / HUD movie natives as a renderer-independent state machine.

pub mod player;
pub mod roq;

pub use player::{MoviePlayer, Placement, find_movie};
pub use roq::{Decoder, Event, RoqError};

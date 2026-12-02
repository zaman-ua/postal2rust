//! Detail that follows the load of the GL thread.
//!
//! On the Mali-G31 board the GL thread's time per frame is mostly per draw call (about 0.065 ms each) and little per triangle or per
//! pixel, and some views of a town are far heavier than the rest (600 draws and 400k triangles looking down a street: 45 ms per frame,
//! against 12 ms with the head turned). The far, small things add draws and triangles and next to nothing to the picture. When the GL
//! thread's smoothed time per frame is above its target, [`pressure`] rises from 0 towards 1 and the renderer leaves out more of them:
//! small far triangles of the baked world ([`crate::renderer`]), small far props, and a coarser level of detail for characters (both in the
//! game's collection of the frame). It falls back slowly when the load drops, so light views keep all their detail.
//!
//! `P2GLES_ADAPT_MS=N` sets the target (default 30 ms, a little under 30 fps of GL time); 0 turns it off.

use std::sync::atomic::{AtomicU32, Ordering};

static PRESSURE: AtomicU32 = AtomicU32::new(0);

/// How much detail to give up right now, 0 (none) to 1 (all of it).
pub fn pressure() -> f32 {
    f32::from_bits(PRESSURE.load(Ordering::Relaxed))
}

pub fn target_ms() -> f32 {
    static T: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("P2GLES_ADAPT_MS").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(30.0))
}

/// Integrates the GL thread's frame times into [`pressure`].
pub struct Controller {
    ema: Option<f32>,
    p: f32,
}

impl Default for Controller {
    fn default() -> Self {
        Controller { ema: None, p: 0.0 }
    }
}

impl Controller {
    /// One frame's GL time (draw and swap, ms). Returns the new pressure.
    pub fn update(&mut self, ms: f32) -> f32 {
        let target = target_ms();
        if target <= 0.0 {
            return 0.0;
        }
        // A frame that stalled on an upload or a load says nothing about the view.
        let ms = ms.min(target * 2.5);
        let ema = match self.ema {
            Some(e) => e * 0.85 + ms * 0.15,
            None => ms,
        };
        self.ema = Some(ema);
        let err = ema - target;
        // Up at a rate that closes a 12 ms gap in about 15 frames; down five times slower, with a dead band around the target.
        if err > 1.0 {
            self.p += 0.006 * (err - 1.0);
        } else if err < -2.0 {
            self.p -= 0.0012 * (-err - 2.0);
        }
        self.p = self.p.clamp(0.0, 1.0);
        PRESSURE.store(self.p.to_bits(), Ordering::Relaxed);
        self.p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rises_when_over_target_and_falls_back_slowly() {
        let mut c = Controller::default();
        for _ in 0..40 {
            c.update(42.0);
        }
        let high = c.p;
        assert!(high > 0.9, "a long 42 ms stretch asks for nearly all of it ({high})");
        for _ in 0..40 {
            c.update(12.0);
        }
        assert!(c.p < high && c.p > 0.0, "it comes back slower than it rose ({} after 40 light frames)", c.p);
        for _ in 0..600 {
            c.update(12.0);
        }
        assert_eq!(c.p, 0.0, "and reaches nothing in a light view");
    }

    #[test]
    fn stays_put_near_the_target() {
        let mut c = Controller::default();
        for _ in 0..200 {
            c.update(30.0);
        }
        assert_eq!(c.p, 0.0);
        for _ in 0..200 {
            c.update(31.0);
        }
        assert_eq!(c.p, 0.0, "within the dead band");
    }
}

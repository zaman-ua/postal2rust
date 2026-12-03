//! The `gles:` line of the log, every 5 s.

use p2gles::bridge::{Done, Drawn};
use std::time::{Duration, Instant};

/// Timing report, printed every 5 s.
pub(crate) struct FrameStats {
    frames: u64,
    window_start: Instant,
    window_frames: u32,
    collect: Duration,
    wait: Duration,
    render: Duration,
    drawn: Drawn,
}

impl Default for FrameStats {
    fn default() -> Self {
        FrameStats { frames: 0, window_start: Instant::now(), window_frames: 0, collect: Duration::ZERO, wait: Duration::ZERO, render: Duration::ZERO, drawn: Drawn::default() }
    }
}

impl FrameStats {
    /// Takes in what the backend says about a frame it drew.
    pub(crate) fn drawn(&mut self, done: &Done) {
        self.render += done.busy;
        self.drawn = done.drawn;
    }

    pub(crate) fn record(&mut self, collect: Duration, wait: Duration, threaded: bool) {
        self.frames += 1;
        self.window_frames += 1;
        self.collect += collect;
        self.wait += wait;
        let elapsed = self.window_start.elapsed();
        if elapsed.as_secs() < 5 {
            return;
        }
        let frames = self.window_frames as f64;
        let per_frame = |d: Duration| d.as_secs_f64() * 1000.0 / frames;
        let ms = per_frame(elapsed);
        let wait = if threaded { format!(", main thread waited {:.2} ms for it", per_frame(self.wait)) } else { String::new() };
        println!(
            "gles: {ms:.1} ms/frame ({:.0} fps), {} draws, {} tris (behind walls: {} chunks, {} meshes); ECS collect {:.2} ms, GL draw+swap {:.2} ms{wait} (per frame); detail given up {:.2}",
            1000.0 / ms,
            self.drawn.draws,
            self.drawn.tris,
            self.drawn.hidden.0,
            self.drawn.hidden.1,
            per_frame(self.collect),
            per_frame(self.render),
            p2gles::adapt::pressure()
        );
        self.window_start = Instant::now();
        self.window_frames = 0;
        self.collect = Duration::ZERO;
        self.wait = Duration::ZERO;
        self.render = Duration::ZERO;
    }
}

/// A captured frame's rows come bottom-up; pictures are stored top-down.
pub(crate) fn top_down(pixels: &[u8], width: u32) -> Vec<u8> {
    pixels.chunks_exact((width * 4) as usize).rev().flatten().copied().collect()
}

/// Writes top-down RGBA pixels as a PNG.
#[cfg(feature = "native-gles")]
pub(crate) fn save_png(path: &std::path::Path, width: u32, height: u32, pixels: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut w| w.write_image_data(pixels)).map_err(|e| e.to_string())
}

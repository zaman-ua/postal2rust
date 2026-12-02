//! Streaming Ogg Vorbis music: a worker thread decodes the file a few seconds ahead of the mixer into a small ring of
//! frames, so starting a song costs the game thread a file open and a header read (not the half second a whole-file decode took
//! on the board's A55) and a song takes about two megabytes instead of sixty. The song loops by reopening the file.
//!
//! The mixer asks for a window of frames per block ([`MusicStream::window`]); the worker keeps `AHEAD_SECS` of audio decoded
//! beyond the mixer's position and drops what is behind it. The worker ends when the stream is dropped.

use std::collections::VecDeque;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How far ahead of the mixer the worker decodes.
const AHEAD_SECS: f64 = 2.5;
/// Frames decoded per step (a chunk is appended under one lock).
const CHUNK_SECS: f64 = 0.25;
/// Frames kept behind the mixer position (interpolation reads one frame back and one ahead).
const KEEP_BEHIND: u64 = 16;

struct Ring {
    /// Frame index of `data[0]` (interleaved, `channels` per frame).
    base: u64,
    data: VecDeque<f32>,
    /// The mixer's position, in frames: the worker decodes up to `AHEAD_SECS` beyond it.
    demand: u64,
    /// The file could not be (re)opened: no more frames will come.
    failed: bool,
}

pub struct MusicStream {
    shared: Arc<Mutex<Ring>>,
    pub sample_rate: u32,
    pub channels: u16,
    pub name: String,
}

fn open_decoder(path: &Path) -> Option<rodio::Decoder<BufReader<std::fs::File>>> {
    let f = std::fs::File::open(path).ok()?;
    rodio::Decoder::try_from(BufReader::with_capacity(64 * 1024, f)).ok()
}

impl MusicStream {
    /// Opens `path` (reads its Vorbis headers) and starts the decoding worker. None if it is not decodable.
    pub fn open(path: &Path) -> Option<MusicStream> {
        use rodio::Source;
        let dec = open_decoder(path)?;
        let channels = dec.channels().get();
        let sample_rate = dec.sample_rate().get();
        let shared = Arc::new(Mutex::new(Ring { base: 0, data: VecDeque::new(), demand: 0, failed: false }));
        let worker = shared.clone();
        let path: PathBuf = path.to_path_buf();
        let name = path.display().to_string();
        std::thread::Builder::new().name("music-decode".into()).spawn(move || decode_loop(worker, dec, path, channels, sample_rate)).ok()?;
        Some(MusicStream { shared, sample_rate, channels: channels.clamp(1, 2), name })
    }

    /// Copies the frames from `from` (at most `frames`) into `out` (interleaved, `self.channels` per frame) and tells the worker
    /// where the mixer is. Returns the frame index of `out[0]` and how many frames were available; fewer than asked means the
    /// worker has not caught up (or failed).
    pub fn window(&self, from: u64, frames: usize, out: &mut Vec<f32>) -> (u64, usize) {
        let ch = self.channels as usize;
        let mut r = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        r.demand = from;
        out.clear();
        let end = r.base + (r.data.len() / ch.max(1)) as u64;
        let start = from.max(r.base);
        if start >= end {
            return (start, 0);
        }
        let n = ((end - start) as usize).min(frames);
        let skip = ((start - r.base) as usize) * ch;
        out.extend(r.data.iter().skip(skip).take(n * ch));
        (start, n)
    }

    pub fn failed(&self) -> bool {
        self.shared.lock().unwrap_or_else(|e| e.into_inner()).failed
    }
}

fn decode_loop(shared: Arc<Mutex<Ring>>, mut dec: rodio::Decoder<BufReader<std::fs::File>>, path: PathBuf, src_channels: u16, rate: u32) {
    let src = src_channels.max(1) as usize;
    // The ring holds one or two channels per frame (more are reduced to the first two).
    let out = src_channels.clamp(1, 2) as usize;
    let ahead = (AHEAD_SECS * rate as f64) as u64;
    let chunk = ((CHUNK_SECS * rate as f64) as usize).max(1);
    let want = chunk * src;
    let mut buf: Vec<f32> = Vec::with_capacity(want);
    loop {
        // The stream was dropped (the voice ended): only this worker still holds the ring.
        if Arc::strong_count(&shared) == 1 {
            return;
        }
        let wait = {
            let r = shared.lock().unwrap_or_else(|e| e.into_inner());
            r.base + (r.data.len() / out) as u64 >= r.demand + ahead
        };
        if wait {
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        // Decode one chunk outside the lock; when the file ends, reopen it (the song loops).
        buf.clear();
        let mut empty_rounds = 0;
        while buf.len() < want {
            let before = buf.len();
            buf.extend(dec.by_ref().take(want - before));
            if buf.len() >= want {
                break;
            }
            empty_rounds = if buf.len() == before { empty_rounds + 1 } else { 0 };
            match open_decoder(&path) {
                Some(d) if empty_rounds < 3 => dec = d,
                _ => {
                    shared.lock().unwrap_or_else(|e| e.into_inner()).failed = true;
                    return;
                }
            }
        }
        let mut r = shared.lock().unwrap_or_else(|e| e.into_inner());
        if src > 2 {
            for f in buf.chunks_exact(src) {
                r.data.push_back(f[0]);
                r.data.push_back(f[1]);
            }
        } else {
            let whole = buf.len() / src * src;
            r.data.extend(buf[..whole].iter().copied());
        }
        // Drop what the mixer has passed.
        let keep_from = r.demand.saturating_sub(KEEP_BEHIND);
        if keep_from > r.base {
            let frames = ((keep_from - r.base) as usize).min(r.data.len() / out);
            r.data.drain(..frames * out);
            r.base += frames as u64;
        }
    }
}

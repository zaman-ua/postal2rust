//! Buffers rewritten every frame (gathered world indices, instance transforms, HUD and particle meshes).
//!
//! Respecifying a buffer with `glBufferData` while the GPU may still read it makes Mesa's panfrost
//! take a fresh BO from its cache each time: madvise, mmap, page faults on the first write and munmap
//! when the old one is dropped. On the board that was ≈47 BOs per frame and about a sixth of the GL
//! thread's time. A ring of buffers, each rewritten in place (`glBufferSubData`) once the GPU is done
//! with it a few frames later, keeps the same mapped BOs. `P2GLES_STREAM_RING=0` goes back to
//! respecifying one buffer.

use glow::HasContext;

/// Buffers per ring: the GPU runs at most two frames behind the GL thread.
pub(crate) const RING: usize = 3;

pub(crate) fn ring_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("P2GLES_STREAM_RING").map_or(true, |v| v != "0"))
}

/// Fills the buffer bound to `target` with `data`, growing it (to a power of two) when it does not fit.
/// `capacity` is the buffer's current size in bytes.
pub(crate) unsafe fn write(gl: &glow::Context, target: u32, capacity: &mut usize, data: &[u8]) {
    unsafe {
        if !ring_on() {
            gl.buffer_data_u8_slice(target, data, glow::STREAM_DRAW);
            *capacity = data.len();
            return;
        }
        if data.len() > *capacity {
            *capacity = data.len().next_power_of_two().max(4096);
            gl.buffer_data_size(target, *capacity as i32, glow::DYNAMIC_DRAW);
        }
        if !data.is_empty() {
            gl.buffer_sub_data_u8_slice(target, 0, data);
        }
    }
}

/// A ring of buffers for data uploaded once per frame.
pub(crate) struct StreamBuffer {
    bufs: [(glow::Buffer, usize); RING],
    next: usize,
}

impl StreamBuffer {
    pub(crate) unsafe fn new(gl: &glow::Context) -> StreamBuffer {
        StreamBuffer { bufs: std::array::from_fn(|_| (unsafe { gl.create_buffer().unwrap() }, 0)), next: 0 }
    }

    /// Binds the next buffer of the ring to `target`, fills it with `data` and returns it.
    pub(crate) unsafe fn upload(&mut self, gl: &glow::Context, target: u32, data: &[u8]) -> glow::Buffer {
        let (buffer, capacity) = &mut self.bufs[self.next];
        if ring_on() {
            self.next = (self.next + 1) % RING;
        }
        unsafe {
            gl.bind_buffer(target, Some(*buffer));
            write(gl, target, capacity, data);
        }
        *buffer
    }

    pub(crate) unsafe fn destroy(&self, gl: &glow::Context) {
        for (b, _) in self.bufs {
            unsafe { gl.delete_buffer(b) };
        }
    }
}

#[inline]
pub(crate) fn bytes<T: Copy>(data: &[T]) -> &[u8] {
    // SAFETY: plain numeric data (u32/f32) without padding.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

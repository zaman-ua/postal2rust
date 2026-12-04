//! The vertex layout of `DYN_VS`: packing (no GL, any thread) and upload.

use glam::{Mat4, Vec3};
use glow::HasContext;
use std::cell::Cell;

pub const MAX_JOINTS: usize = 64;
const STRIDE: usize = 80;

/// CPU mesh as the host has it. Missing attributes are filled with neutral values.
pub struct MeshIn<'a> {
    pub pos: &'a [[f32; 3]],
    pub normal: Option<&'a [[f32; 3]]>,
    pub uv0: Option<&'a [[f32; 2]]>,
    pub uv1: Option<&'a [[f32; 2]]>,
    pub color: Option<&'a [[f32; 4]]>,
    pub joints: Option<&'a [[u16; 4]]>,
    pub weights: Option<&'a [[f32; 4]]>,
    pub indices: &'a [u32],
}

/// A mesh in the GPU's vertex layout, ready to upload from whichever thread owns the context.
pub struct PackedMesh {
    pub(super) vertices: Vec<u8>,
    pub(super) indices: Vec<u8>,
    pub(super) count: i32,
    pub(super) extended_joints: bool,
    pub(super) bounds: std::sync::Arc<Bounds>,
}

/// A box given by its centre and half extents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Box3 {
    pub(super) centre: Vec3,
    pub(super) half: Vec3,
}

impl Box3 {
    /// The box around this one moved by `m`.
    fn moved(self, m: &Mat4) -> (Vec3, Vec3) {
        let c = m.transform_point3(self.centre);
        let h = m.x_axis.truncate().abs() * self.half.x + m.y_axis.truncate().abs() * self.half.y + m.z_axis.truncate().abs() * self.half.z;
        (c - h, c + h)
    }
}

/// Where a mesh's vertices can end up.
pub(super) struct Bounds {
    /// The box of all vertices, in mesh space.
    whole: Box3,
    /// Per joint, the box of the vertices it moves; `None` if the weights of some vertex do not
    /// add up to one (a skinned vertex is then not bound by its joints' boxes).
    joints: Option<Vec<(u16, Box3)>>,
}

impl Bounds {
    fn of(m: &MeshIn) -> Bounds {
        let boxed = |lo: Vec3, hi: Vec3| Box3 { centre: (lo + hi) * 0.5, half: (hi - lo) * 0.5 };
        let empty = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let (mut lo, mut hi) = empty;
        let mut per: std::collections::BTreeMap<u16, (Vec3, Vec3)> = Default::default();
        let mut normalised = true;
        for (i, p) in m.pos.iter().enumerate() {
            let p = Vec3::from(*p);
            (lo, hi) = (lo.min(p), hi.max(p));
            let Some(joints) = m.joints.and_then(|a| a.get(i)) else { continue };
            let weights = m.weights.and_then(|a| a.get(i).copied()).unwrap_or([1.0, 0.0, 0.0, 0.0]);
            normalised &= (weights.iter().sum::<f32>() - 1.0).abs() < 0.02 && weights.iter().all(|&w| w >= 0.0);
            for (&j, w) in joints.iter().zip(weights) {
                if w > 0.0 {
                    let b = per.entry(j).or_insert(empty);
                    *b = (b.0.min(p), b.1.max(p));
                }
            }
        }
        let joints = (m.joints.is_some() && normalised).then(|| per.into_iter().map(|(j, (lo, hi))| (j, boxed(lo, hi))).collect());
        Bounds { whole: boxed(lo, hi), joints }
    }

    /// The world box of the mesh as drawn with `model`, or skinned with `joints`; `None` if unknown.
    pub(super) fn world(&self, model: &Mat4, joints: Option<&[Mat4]>) -> Option<(Vec3, Vec3)> {
        let Some(joints) = joints else { return Some(self.whole.moved(model)) };
        let mut out: Option<(Vec3, Vec3)> = None;
        for &(j, b) in self.joints.as_ref()? {
            let (lo, hi) = b.moved(joints.get(j as usize)?);
            out = Some(out.map_or((lo, hi), |o| (o.0.min(lo), o.1.max(hi))));
        }
        out
    }
}

/// Interleaves a mesh into the layout of `DYN_VS` (no GL calls); `None` if there is nothing to draw.
pub fn pack_mesh(m: &MeshIn) -> Option<PackedMesh> {
    let n = m.pos.len();
    if n == 0 || m.indices.is_empty() {
        return None;
    }
    let mut buf = Vec::with_capacity(n * STRIDE);
    let f = |buf: &mut Vec<u8>, v: &[f32]| {
        for x in v {
            buf.extend_from_slice(&x.to_ne_bytes());
        }
    };
    let mut extended_joints = false;
    for i in 0..n {
        f(&mut buf, &m.pos[i]);
        f(&mut buf, &m.normal.and_then(|a| a.get(i).copied()).unwrap_or([0.0, 1.0, 0.0]));
        f(&mut buf, &m.uv0.and_then(|a| a.get(i).copied()).unwrap_or([0.0; 2]));
        f(&mut buf, &m.uv1.and_then(|a| a.get(i).copied()).unwrap_or([0.0; 2]));
        f(&mut buf, &m.color.and_then(|a| a.get(i).copied()).unwrap_or([1.0; 4]));
        let weights = m.weights.and_then(|a| a.get(i).copied()).unwrap_or([1.0, 0.0, 0.0, 0.0]);
        f(&mut buf, &weights);
        for (joint, weight) in m.joints.and_then(|a| a.get(i).copied()).unwrap_or([0; 4]).into_iter().zip(weights) {
            let joint = if weight == 0.0 { 0 } else { joint };
            extended_joints |= joint as usize >= MAX_JOINTS;
            buf.extend_from_slice(&joint.to_ne_bytes());
        }
    }
    debug_assert_eq!(buf.len(), n * STRIDE);
    let indices = m.indices.iter().flat_map(|i| i.to_ne_bytes()).collect();
    Some(PackedMesh { vertices: buf, indices, count: m.indices.len() as i32, extended_joints, bounds: std::sync::Arc::new(Bounds::of(m)) })
}

pub(super) struct GpuMesh {
    pub(super) vao: glow::VertexArray,
    pub(super) vbo: glow::Buffer,
    pub(super) ibo: glow::Buffer,
    pub(super) count: i32,
    pub(super) extended_joints: bool,
    pub(super) bounds: std::sync::Arc<Bounds>,
    /// Whether this VAO has the per-instance attributes enabled (vertex array state).
    pub(super) instanced: Cell<bool>,
    /// Sizes of `vbo` and `ibo` in bytes.
    pub(super) capacity: (usize, usize),
    /// Meshes rewritten every frame (HUD, particles) rotate through these, see `crate::stream`.
    pub(super) spare: Vec<Slot>,
}

/// A vertex array with its own buffers, waiting for the GPU to finish with it.
pub(super) struct Slot {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ibo: glow::Buffer,
    capacity: (usize, usize),
    instanced: bool,
}

impl GpuMesh {
    /// Replaces the contents. With the stream ring on, the data goes into the slot the GPU used
    /// `RING` replacements ago instead of reallocating the buffers it may still read.
    pub(super) unsafe fn replace(&mut self, gl: &glow::Context, packed: &PackedMesh) {
        unsafe {
            if crate::stream::ring_on() {
                let next = if self.spare.len() + 1 >= crate::stream::RING {
                    self.spare.remove(0)
                } else {
                    let (vao, vbo, ibo) = new_vao(gl);
                    Slot { vao, vbo, ibo, capacity: (0, 0), instanced: false }
                };
                let old = Slot { vao: self.vao, vbo: self.vbo, ibo: self.ibo, capacity: self.capacity, instanced: self.instanced.get() };
                self.spare.push(old);
                (self.vao, self.vbo, self.ibo, self.capacity) = (next.vao, next.vbo, next.ibo, next.capacity);
                self.instanced.set(next.instanced);
            }
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            crate::stream::write(gl, glow::ARRAY_BUFFER, &mut self.capacity.0, &packed.vertices);
            crate::stream::write(gl, glow::ELEMENT_ARRAY_BUFFER, &mut self.capacity.1, &packed.indices);
            self.count = packed.count;
            self.extended_joints = packed.extended_joints;
            self.bounds = packed.bounds.clone();
        }
    }

    pub(super) unsafe fn destroy(self, gl: &glow::Context) {
        for s in self.spare.into_iter().chain([Slot { vao: self.vao, vbo: self.vbo, ibo: self.ibo, capacity: (0, 0), instanced: false }]) {
            unsafe {
                gl.delete_vertex_array(s.vao);
                gl.delete_buffer(s.vbo);
                gl.delete_buffer(s.ibo);
            }
        }
    }
}

/// A new vertex array in the layout of `DYN_VS` with empty buffers; leaves it bound.
unsafe fn new_vao(gl: &glow::Context) -> (glow::VertexArray, glow::Buffer, glow::Buffer) {
    unsafe {
        let vao = gl.create_vertex_array().unwrap();
        gl.bind_vertex_array(Some(vao));
        let vbo = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        let stride = STRIDE as i32;
        for (loc, size, off) in [(0u32, 3, 0), (1, 3, 12), (2, 2, 24), (3, 2, 32), (4, 4, 40), (5, 4, 56)] {
            gl.enable_vertex_attrib_array(loc);
            gl.vertex_attrib_pointer_f32(loc, size, glow::FLOAT, false, stride, off);
        }
        gl.enable_vertex_attrib_array(6);
        gl.vertex_attrib_pointer_i32(6, 4, glow::UNSIGNED_SHORT, stride, 72);
        let ibo = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
        (vao, vbo, ibo)
    }
}

/// A new vertex array in the layout of `DYN_VS`; leaves it bound.
pub(super) unsafe fn new_mesh(gl: &glow::Context, packed: &PackedMesh) -> GpuMesh {
    unsafe {
        let (vao, vbo, ibo) = new_vao(gl);
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &packed.vertices, glow::STATIC_DRAW);
        gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &packed.indices, glow::STATIC_DRAW);
        GpuMesh {
            vao,
            vbo,
            ibo,
            count: packed.count,
            extended_joints: packed.extended_joints,
            bounds: packed.bounds.clone(),
            instanced: Cell::new(false),
            capacity: (packed.vertices.len(), packed.indices.len()),
            spare: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_follow_the_model_matrix_and_the_joints() {
        let mesh = MeshIn {
            pos: &[[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 4.0, 0.0]],
            normal: None,
            uv0: None,
            uv1: None,
            color: None,
            joints: Some(&[[0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 0, 0]]),
            weights: None,
            indices: &[0, 1, 2],
        };
        let b = Bounds::of(&mesh);
        let moved = Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0));
        assert_eq!(b.world(&moved, None), Some((Vec3::new(10.0, 0.0, 0.0), Vec3::new(12.0, 4.0, 0.0))));
        // Joint 1 (the second and third vertex) is moved away, joint 0 stays.
        assert_eq!(b.world(&moved, Some(&[Mat4::IDENTITY, moved])), Some((Vec3::ZERO, Vec3::new(12.0, 4.0, 0.0))));
        assert_eq!(b.world(&moved, Some(&[Mat4::IDENTITY])), None, "a missing joint: unknown");
    }

    #[test]
    fn packing_preserves_weighted_joint_indices_above_the_uniform_limit() {
        let mut mesh = MeshIn {
            pos: &[[0.0; 3]],
            normal: None,
            uv0: None,
            uv1: None,
            color: None,
            joints: Some(&[[63, 64, 129, u16::MAX]]),
            weights: Some(&[[0.5, 0.25, 0.25, 0.0]]),
            indices: &[0, 0, 0],
        };
        let packed = pack_mesh(&mesh).unwrap();
        let joints: Vec<_> = packed.vertices[72..80].chunks_exact(2).map(|j| u16::from_ne_bytes([j[0], j[1]])).collect();
        assert_eq!(joints, [63, 64, 129, 0]);
        assert!(packed.extended_joints);

        mesh.weights = None; // Only joint 63 has a nonzero weight.
        assert!(!pack_mesh(&mesh).unwrap().extended_joints);
    }
}


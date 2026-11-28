//! The vertex layout of `DYN_VS`: packing (no GL, any thread) and upload.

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
    Some(PackedMesh { vertices: buf, indices, count: m.indices.len() as i32, extended_joints })
}

pub(super) struct GpuMesh {
    pub(super) vao: glow::VertexArray,
    pub(super) vbo: glow::Buffer,
    pub(super) ibo: glow::Buffer,
    pub(super) count: i32,
    pub(super) extended_joints: bool,
    /// Whether this VAO has the per-instance attributes enabled (vertex array state).
    pub(super) instanced: Cell<bool>,
}

/// A new vertex array in the layout of `DYN_VS`; leaves it bound.
pub(super) unsafe fn new_mesh(gl: &glow::Context, packed: &PackedMesh) -> GpuMesh {
    unsafe {
        let vao = gl.create_vertex_array().unwrap();
        gl.bind_vertex_array(Some(vao));
        let vbo = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &packed.vertices, glow::STATIC_DRAW);
        let stride = STRIDE as i32;
        for (loc, size, off) in [(0u32, 3, 0), (1, 3, 12), (2, 2, 24), (3, 2, 32), (4, 4, 40), (5, 4, 56)] {
            gl.enable_vertex_attrib_array(loc);
            gl.vertex_attrib_pointer_f32(loc, size, glow::FLOAT, false, stride, off);
        }
        gl.enable_vertex_attrib_array(6);
        gl.vertex_attrib_pointer_i32(6, 4, glow::UNSIGNED_SHORT, stride, 72);
        let ibo = gl.create_buffer().unwrap();
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
        gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &packed.indices, glow::STATIC_DRAW);
        GpuMesh { vao, vbo, ibo, count: packed.count, extended_joints: packed.extended_joints, instanced: Cell::new(false) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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


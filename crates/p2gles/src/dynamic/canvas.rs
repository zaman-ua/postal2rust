//! HUD and menus: p2canvas batches in painter's order.

use super::Dynamic;
use crate::program;
use glam::Mat4;
use glow::HasContext;
use std::collections::HashMap;

/// How a canvas batch blends with the framebuffer (p2canvas `Blend`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CanvasBlend {
    Opaque,
    Alpha,
    /// src + dst * (1 - src)
    Translucent,
    /// src * dst * 2
    Modulate,
    /// premultiplied alpha
    AlphaModulate,
    Darken,
    Brighten,
    Invisible,
}

#[derive(Clone)]
pub struct CanvasDraw {
    pub mesh: u64,
    pub tex: [Option<u64>; 3],
    pub tint: [f32; 4],
    pub slot_color: [[f32; 4]; 3],
    /// Per slot: (m00, m01, t0, _) and (m10, m11, t1, _).
    pub xu: [[f32; 4]; 3],
    pub xv: [[f32; 4]; 3],
    pub kinds: [i32; 3],
    pub ops: [i32; 4],
    pub modulate: f32,
    pub alpha_test: f32,
    pub blend: CanvasBlend,
}

pub(super) struct CanvasProg {
    pub(super) p: glow::Program,
    pub(super) loc: HashMap<&'static str, Option<glow::UniformLocation>>,
}

impl CanvasProg {
    pub(super) fn new(gl: &glow::Context, vs: &str, fs: &str, names: &[&'static str]) -> CanvasProg {
        unsafe {
            let p = program::link(gl, "canvas", vs, fs);
            gl.use_program(Some(p));
            let mut loc = HashMap::new();
            for &n in names {
                loc.insert(n, gl.get_uniform_location(p, n));
            }
            for (i, n) in ["uTex0", "uTex1", "uTex2"].iter().enumerate() {
                if let Some(l) = loc.get(n) {
                    gl.uniform_1_i32(l.as_ref(), i as i32);
                }
            }
            if let Some(l) = loc.get("uTex") {
                gl.uniform_1_i32(l.as_ref(), 0);
            }
            CanvasProg { p, loc }
        }
    }
}

impl Dynamic {
    /// Draws the HUD batches (already in painter's order) over the frame: pixel coordinates,
    /// origin at the centre, y up, no depth.
    pub fn render_canvas(&mut self, gl: &glow::Context, size: (u32, u32), draws: &[CanvasDraw]) {
        if draws.is_empty() {
            return;
        }
        let (w, h) = (size.0 as f32, size.1 as f32);
        let vp = Mat4::orthographic_rh_gl(-w * 0.5, w * 0.5, -h * 0.5, h * 0.5, -1000.0, 1000.0);
        let c = &self.canvas;
        // The uniform locations are looked up once per frame, and a uniform or texture is only set when it
        // differs from the previous batch's (HUD and menu batches mostly share most of them): on the board
        // every upload costs the driver far more than the comparison.
        let (l_tint, l_slot, l_xu, l_xv, l_kinds, l_ops, l_params) = (c.loc["uTint"].as_ref(), c.loc["uSlotColor[0]"].as_ref(), c.loc["uXu[0]"].as_ref(), c.loc["uXv[0]"].as_ref(), c.loc["uKinds"].as_ref(), c.loc["uOps"].as_ref(), c.loc["uParams"].as_ref());
        unsafe {
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.depth_mask(false);
            gl.use_program(Some(c.p));
            gl.uniform_matrix_4_f32_slice(c.loc["uVP"].as_ref(), false, &vp.to_cols_array());
            let mut cur_vao = None;
            let mut cur_blend: Option<CanvasBlend> = None;
            let mut cur_tex: [Option<Option<u64>>; 3] = [None; 3];
            let (mut tint, mut slot, mut xu, mut xv): (Option<[f32; 4]>, Option<[[f32; 4]; 3]>, Option<[[f32; 4]; 3]>, Option<[[f32; 4]; 3]>) = (None, None, None, None);
            let (mut kinds, mut ops, mut params): (Option<[i32; 3]>, Option<[i32; 4]>, Option<[f32; 2]>) = (None, None, None);
            let flat = |a: &[[f32; 4]; 3]| -> [f32; 12] {
                let mut o = [0.0; 12];
                for (i, v) in a.iter().enumerate() {
                    o[i * 4..i * 4 + 4].copy_from_slice(v);
                }
                o
            };
            for d in draws {
                let Some(m) = self.meshes.get(&d.mesh) else { continue };
                if cur_blend != Some(d.blend) {
                    cur_blend = Some(d.blend);
                    match d.blend {
                        CanvasBlend::Opaque => gl.disable(glow::BLEND),
                        b => {
                            gl.enable(glow::BLEND);
                            let (s, t) = match b {
                                CanvasBlend::Alpha => (glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA),
                                CanvasBlend::Translucent => (glow::ONE, glow::ONE_MINUS_SRC_COLOR),
                                CanvasBlend::Modulate => (glow::DST_COLOR, glow::SRC_COLOR),
                                CanvasBlend::AlphaModulate => (glow::ONE, glow::ONE_MINUS_SRC_ALPHA),
                                CanvasBlend::Darken => (glow::ZERO, glow::ONE_MINUS_SRC_COLOR),
                                CanvasBlend::Brighten => (glow::ONE, glow::ONE),
                                _ => (glow::ZERO, glow::ONE),
                            };
                            gl.blend_func(s, t);
                        }
                    }
                }
                for (unit, tex) in d.tex.iter().enumerate() {
                    if cur_tex[unit] != Some(*tex) {
                        cur_tex[unit] = Some(*tex);
                        gl.active_texture(glow::TEXTURE0 + unit as u32);
                        gl.bind_texture(glow::TEXTURE_2D, Some(tex.and_then(|t| self.textures.get(&t).copied()).unwrap_or(self.white)));
                    }
                }
                if tint != Some(d.tint) {
                    tint = Some(d.tint);
                    gl.uniform_4_f32_slice(l_tint, &d.tint);
                }
                if slot != Some(d.slot_color) {
                    slot = Some(d.slot_color);
                    gl.uniform_4_f32_slice(l_slot, &flat(&d.slot_color));
                }
                if xu != Some(d.xu) {
                    xu = Some(d.xu);
                    gl.uniform_4_f32_slice(l_xu, &flat(&d.xu));
                }
                if xv != Some(d.xv) {
                    xv = Some(d.xv);
                    gl.uniform_4_f32_slice(l_xv, &flat(&d.xv));
                }
                if kinds != Some(d.kinds) {
                    kinds = Some(d.kinds);
                    gl.uniform_3_i32_slice(l_kinds, &d.kinds);
                }
                if ops != Some(d.ops) {
                    ops = Some(d.ops);
                    gl.uniform_4_i32_slice(l_ops, &d.ops);
                }
                if params != Some([d.modulate, d.alpha_test]) {
                    params = Some([d.modulate, d.alpha_test]);
                    gl.uniform_4_f32(l_params, d.modulate, d.alpha_test, 0.0, 0.0);
                }
                if cur_vao != Some(d.mesh) {
                    gl.bind_vertex_array(Some(m.vao));
                    cur_vao = Some(d.mesh);
                }
                gl.draw_elements(glow::TRIANGLES, m.count, glow::UNSIGNED_INT, 0);
                self.draws += 1;
                self.tris += m.count as u64 / 3;
            }
            gl.active_texture(glow::TEXTURE0);
            gl.bind_vertex_array(None);
            gl.disable(glow::BLEND);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
        }
    }
}


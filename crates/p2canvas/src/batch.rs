//! Renderer-independent batching of the frame's [`DrawItem`]s.
//!
//! Immediate mode, like the original: every frame the Canvas queue is rebuilt from scratch. Runs of
//! consecutive items that share a material, style and filtering become one batch (one draw call),
//! in call order. Materials are evaluated once per (material, style, filtering) and again every
//! frame only when animated; textures are decoded once. Render adapters (the Bevy plugin in
//! `render`, the GLES front end in p2game) turn [`Batch`]es and [`TexImage`]s into their own
//! objects, keyed by the stable ids handed out here.

use crate::canvas::DrawItem;
use crate::eval::{Blend, Evaluated, MaterialDb, SlotSource, UvXform};
use std::collections::HashMap;
use std::sync::Arc;
use upkg::library::Obj;
use upkg::texture::read_texture;

/// Shader parameters of a canvas material (linear colours).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasUniformData {
    pub tint: [f32; 4],
    pub slot_colors: [[f32; 4]; 3],
    pub xforms: [UvXform; 3],
    pub kinds: [u32; 3],
    pub ops: [u32; 4],
    pub modulate: f32,
    pub alpha_test: f32,
}

/// A material as the canvas shader draws it. Texture ids index [`Batcher::take_new_images`].
#[derive(Clone, Debug, PartialEq)]
pub struct BatchMaterial {
    pub uniform: CanvasUniformData,
    pub tex: [Option<u32>; 3],
    pub blend: Blend,
}

/// Block-compressed texture data kept as the package has it (see [`set_bc_passthrough`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bc {
    Bc1,
    Bc2,
    Bc3,
}

impl Bc {
    /// Bytes of one 4x4 block.
    pub fn block_bytes(self) -> usize {
        if self == Bc::Bc1 { 8 } else { 16 }
    }

    /// Bytes of a `w`x`h` level.
    pub fn level_bytes(self, w: u32, h: u32) -> usize {
        w.div_ceil(4) as usize * h.div_ceil(4) as usize * self.block_bytes()
    }
}

static BC_PASSTHROUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets [`load_image`] hand DXT1/3/5 textures over undecoded (`TexImage::bc`): a 1024x1024 sheet is 1 MB instead of 4, and the
/// GL thread's upload of it is a fraction of the ~50 ms the RGBA8 copy took (a HUD page appearing in the middle of a fight).
/// Only for adapters that take block-compressed data (the GLES host); the Bevy plugin decodes everything.
pub fn set_bc_passthrough(on: bool) {
    BC_PASSTHROUGH.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A decoded canvas texture: RGBA8 sRGB, mip levels largest first, concatenated (`bc`: the package's DXT blocks, same layout).
pub struct TexImage {
    pub bc: Option<Bc>,
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub data: Vec<u8>,
    pub clamp_u: bool,
    pub clamp_v: bool,
    /// Nearest filtering (Canvas.bNoSmooth).
    pub nearest: bool,
}

/// One draw call: quads `quads` of the frame's vertex arrays with material `material`.
#[derive(Clone, Debug)]
pub struct Batch {
    /// Stable id of the (material, style, filtering) combination.
    pub material_id: u32,
    /// The material changed (or is new) since the last frame it was drawn.
    pub changed: bool,
    pub quads: std::ops::Range<usize>,
}

/// The frame's quads, four vertices and six indices each, in canvas pixels centred on the screen
/// (x right, y up: `x - width / 2`, `height / 2 - y`), colours linear.
#[derive(Default)]
pub struct Quads {
    pub pos: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub color: Vec<[f32; 4]>,
}

impl Quads {
    fn clear(&mut self) {
        self.pos.clear();
        self.uv.clear();
        self.color.clear();
    }

    fn push(&mut self, it: &DrawItem, sw: f32, sh: f32) {
        let (x0, y0, x1, y1) = (it.x - sw * 0.5, sh * 0.5 - it.y, it.x + it.w - sw * 0.5, sh * 0.5 - (it.y + it.h));
        self.pos.extend_from_slice(&[[x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0], [x0, y1, 0.0]]);
        self.uv.extend_from_slice(&[[it.u0, it.v0], [it.u1, it.v0], [it.u1, it.v1], [it.u0, it.v1]]);
        let c = srgba_u8_to_linear(it.color.0);
        self.color.extend_from_slice(&[c; 4]);
    }

    /// The vertex range of a batch's quads.
    pub fn vertices(&self, quads: &std::ops::Range<usize>) -> std::ops::Range<usize> {
        quads.start * 4..quads.end * 4
    }

    /// Triangle indices for `n` quads starting at vertex 0 (the winding the canvas has always used).
    pub fn indices(n: usize, out: &mut Vec<u32>) {
        out.clear();
        out.reserve(n * 6);
        for q in 0..n as u32 {
            let base = q * 4;
            out.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
}

/// sRGB to linear, as `bevy_color` does it.
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.0 {
        v
    } else if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn srgba_u8_to_linear(c: [u8; 4]) -> [f32; 4] {
    let f = |v: u8| srgb_to_linear(v as f32 / 255.0);
    [f(c[0]), f(c[1]), f(c[2]), c[3] as f32 / 255.0]
}

/// Decodes a texture with its full mip chain (stops at the first level of an unexpected size).
pub fn load_image(tex_obj: &Obj, nearest: bool) -> Option<TexImage> {
    let tex = read_texture(&tex_obj.pkg, tex_obj.export).ok()?;
    let (w, h) = (tex.mips.first()?.width, tex.mips.first()?.height);
    let mut data = Vec::new();
    let mut levels = 0u32;
    let (mut ew, mut eh) = (w, h);
    let bc = match tex.format {
        upkg::texture::TexFormat::Dxt1 => Some(Bc::Bc1),
        upkg::texture::TexFormat::Dxt3 => Some(Bc::Bc2),
        upkg::texture::TexFormat::Dxt5 => Some(Bc::Bc3),
        _ => None,
    }
    .filter(|_| BC_PASSTHROUGH.load(std::sync::atomic::Ordering::Relaxed) && w % 4 == 0 && h % 4 == 0);
    for level in 0..tex.mips.len() {
        let m = &tex.mips[level];
        if m.width != ew || m.height != eh {
            break;
        }
        if let Some(bc) = bc {
            let need = bc.level_bytes(ew, eh);
            if m.data.len() < need {
                break;
            }
            data.extend_from_slice(&m.data[..need]);
            levels += 1;
            if ew == 1 && eh == 1 {
                break;
            }
            ew = (ew / 2).max(1);
            eh = (eh / 2).max(1);
            continue;
        }
        let Ok((_, _, px)) = tex.decode_rgba(level) else { break };
        data.extend_from_slice(&px);
        levels += 1;
        if ew == 1 && eh == 1 {
            break;
        }
        ew = (ew / 2).max(1);
        eh = (eh / 2).max(1);
    }
    if levels == 0 {
        return None;
    }
    Some(TexImage { bc, width: w, height: h, levels, data, clamp_u: tex.props.byte("UClampMode") == Some(1), clamp_v: tex.props.byte("VClampMode") == Some(1), nearest })
}

type MatKey = (String, usize, u8, bool);

struct MatEntry {
    id: u32,
    material: BatchMaterial,
    animated: bool,
    /// Changed since the adapter last saw it.
    dirty: bool,
}

/// Groups draw items into batches and keeps the material and texture caches between frames.
#[derive(Default)]
pub struct Batcher {
    images: HashMap<(String, usize, bool), Option<u32>>,
    new_images: Vec<(u32, TexImage)>,
    materials: HashMap<MatKey, MatEntry>,
    by_id: Vec<MatKey>,
    pub quads: Quads,
}

impl Batcher {
    fn image(&mut self, tex: &Obj, nearest: bool) -> Option<u32> {
        let key = (tex.pkg.name.clone(), tex.export, nearest);
        if let Some(id) = self.images.get(&key) {
            return *id;
        }
        let id = load_image(tex, nearest).map(|img| {
            let id = self.images.len() as u32;
            self.new_images.push((id, img));
            id
        });
        self.images.insert(key, id);
        id
    }

    fn material(&mut self, ev: &Evaluated, nearest: bool) -> BatchMaterial {
        let mut d = CanvasUniformData { tint: ev.tint, modulate: 1.0, alpha_test: ev.alpha_test.unwrap_or(-1.0), ..Default::default() };
        let mut tex: [Option<u32>; 3] = [None, None, None];
        for (i, s) in ev.slots.iter().enumerate() {
            d.xforms[i] = s.xform;
            match &s.source {
                SlotSource::Empty => d.kinds[i] = 0,
                SlotSource::Texture(t) => match self.image(t, nearest) {
                    Some(id) => {
                        d.kinds[i] = 1;
                        d.slot_colors[i] = s.color;
                        tex[i] = Some(id);
                    }
                    None => d.kinds[i] = 0,
                },
                SlotSource::Color(c) => {
                    d.kinds[i] = 2;
                    // Constant colours are authored in sRGB.
                    d.slot_colors[i] = [srgb_to_linear(c[0]), srgb_to_linear(c[1]), srgb_to_linear(c[2]), c[3]];
                }
            }
        }
        if let Some(c) = &ev.combine {
            d.ops = [c.color_op as u32, c.alpha_op as u32, c.invert_mask as u32, 1];
            d.modulate = c.modulate;
        } else if ev.opacity_from_mask {
            d.ops = [0, 0, 0, 2];
        }
        BatchMaterial { uniform: d, tex, blend: ev.blend }
    }

    /// The material of a batch from this frame.
    pub fn material_of(&self, id: u32) -> &BatchMaterial {
        &self.materials[&self.by_id[id as usize]].material
    }

    /// Textures decoded since the last call, to be uploaded by the adapter.
    pub fn take_new_images(&mut self) -> Vec<(u32, TexImage)> {
        std::mem::take(&mut self.new_images)
    }

    /// Distinct materials and textures seen so far.
    pub fn cache_sizes(&self) -> (usize, usize) {
        (self.materials.len(), self.images.len())
    }

    /// Batches the frame's items (canvas of `size` pixels, time `t`) into `out`, filling
    /// [`Batcher::quads`]. Items whose material cannot be evaluated are dropped.
    pub fn build(&mut self, db: &Arc<MaterialDb>, items: &[DrawItem], size: (f32, f32), t: f32, out: &mut Vec<Batch>) {
        out.clear();
        self.quads.clear();
        let (sw, sh) = size;
        let mut start = 0;
        while start < items.len() {
            let a = &items[start];
            let mut end = start + 1;
            while end < items.len() {
                let b = &items[end];
                if b.material.export != a.material.export || !Arc::ptr_eq(&b.material.pkg, &a.material.pkg) || b.style != a.style || b.no_smooth != a.no_smooth {
                    break;
                }
                end += 1;
            }
            let key: MatKey = (a.material.pkg.name.clone(), a.material.export, a.style, a.no_smooth);
            let found = match self.materials.get(&key).map(|e| (e.id, e.animated)) {
                Some((id, animated)) => {
                    if animated && let Some(ev) = db.evaluate(&a.material, a.style, t) {
                        let m = self.material(&ev, a.no_smooth);
                        let e = self.materials.get_mut(&key).unwrap();
                        if e.material != m {
                            e.material = m;
                            e.dirty = true;
                        }
                    }
                    Some(id)
                }
                None => db.evaluate(&a.material, a.style, t).map(|ev| {
                    let material = self.material(&ev, a.no_smooth);
                    let id = self.by_id.len() as u32;
                    self.by_id.push(key.clone());
                    self.materials.insert(key.clone(), MatEntry { id, material, animated: ev.animated, dirty: true });
                    id
                }),
            };
            if let Some(material_id) = found {
                let e = self.materials.get_mut(&key).unwrap();
                let changed = std::mem::take(&mut e.dirty);
                let first = self.quads.pos.len() / 4;
                for it in &items[start..end] {
                    self.quads.push(it, sw, sh);
                }
                out.push(Batch { material_id, changed, quads: first..first + (end - start) });
            }
            start = end;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb_matches_the_standard_curve() {
        assert_eq!(srgb_to_linear(0.0), 0.0);
        assert!((srgb_to_linear(1.0) - 1.0).abs() < 1e-6);
        assert!((srgb_to_linear(0.5) - 0.214_041).abs() < 1e-5);
        assert!((srgb_to_linear(0.04) - 0.04 / 12.92).abs() < 1e-7);
        assert_eq!(srgba_u8_to_linear([255, 0, 0, 128])[3], 128.0 / 255.0);
    }

    #[test]
    fn quad_indices_keep_the_canvas_winding() {
        let mut idx = Vec::new();
        Quads::indices(2, &mut idx);
        assert_eq!(idx, [0, 2, 1, 0, 3, 2, 4, 6, 5, 4, 7, 6]);
    }
}

//! The HUD and menus straight from the canvas queue: [`p2canvas::batch::Batcher`] groups the
//! frame's items into draw calls and the batches go to p2gles as packed meshes, with no engine
//! assets or entities in between (the Bevy frontend can still go through p2canvas's Bevy meshes:
//! `P2GAME_GLES_HUD_BEVY=1`).

use p2canvas::batch::{Batch, Batcher, Quads, TexImage};
use p2canvas::canvas::Canvas;
use p2canvas::eval::MaterialDb;
use p2gles::bridge::{Cmd, Link, Texture};
use p2gles::dynamic::{pack_mesh, CanvasBlend, CanvasDraw, MeshIn};
use p2scene::scene::PixelFormat;
use std::sync::Arc;

/// Key spaces of the HUD's GPU meshes (one per batch slot, rewritten every frame) and textures.
/// Bevy asset keys are hashes, so these fixed high prefixes do not meet them in practice.
const MESH_KEYS: u64 = 0xC0A5_0000_0000_0000;
const TEXTURE_KEYS: u64 = 0xC0A6_0000_0000_0000;

#[derive(Default)]
pub(crate) struct DirectHud {
    batcher: Batcher,
    batches: Vec<Batch>,
    indices: Vec<u32>,
}

fn texture(t: TexImage) -> Texture {
    let mut mips = Vec::with_capacity(t.levels as usize);
    let mut off = 0usize;
    for level in 0..t.levels {
        let (w, h) = ((t.width >> level).max(1), (t.height >> level).max(1));
        let size = t.bc.map_or(w as usize * h as usize * 4, |bc| bc.level_bytes(w, h));
        let Some(mip) = t.data.get(off..off + size) else { break };
        mips.push(mip.to_vec());
        off += size;
    }
    let format = match t.bc {
        None => PixelFormat::Rgba8,
        Some(p2canvas::batch::Bc::Bc1) => PixelFormat::Bc1,
        Some(p2canvas::batch::Bc::Bc2) => PixelFormat::Bc2,
        Some(p2canvas::batch::Bc::Bc3) => PixelFormat::Bc3,
    };
    Texture { width: t.width, height: t.height, format, mips, repeat: !t.clamp_u }
}

impl DirectHud {
    /// Batches and uploads the canvas queue (emptying it); the draws in painter's order.
    pub(crate) fn draws(&mut self, link: &mut Link, canvas: &mut Canvas, db: &Arc<MaterialDb>) -> Vec<CanvasDraw> {
        let items = std::mem::take(&mut canvas.items);
        let hud = self;
        let mut batches = std::mem::take(&mut hud.batches);
        hud.batcher.build(db, &items, (canvas.size_x as f32, canvas.size_y as f32), canvas.time, &mut batches);
        for (id, img) in hud.batcher.take_new_images() {
            link.send(Cmd::Texture(TEXTURE_KEYS | id as u64, texture(img)));
        }
        let mut draws = Vec::with_capacity(batches.len());
        for (slot, b) in batches.iter().enumerate() {
            let q: &Quads = &hud.batcher.quads;
            let v = q.vertices(&b.quads);
            Quads::indices(b.quads.len(), &mut hud.indices);
            let mesh = MeshIn { pos: &q.pos[v.clone()], normal: None, uv0: Some(&q.uv[v.clone()]), uv1: None, color: Some(&q.color[v]), joints: None, weights: None, indices: &hud.indices };
            let Some(packed) = pack_mesh(&mesh) else { continue };
            let key = MESH_KEYS | slot as u64;
            link.send(Cmd::Mesh(key, packed));
            let m = hud.batcher.material_of(b.material_id);
            draws.push(canvas_draw(key, m.tex.map(|t| t.map(|t| TEXTURE_KEYS | t as u64)), &m.uniform, m.blend));
        }
        hud.batches = batches;
        draws
    }
}

pub(crate) fn canvas_draw(mesh: u64, tex: [Option<u64>; 3], d: &p2canvas::batch::CanvasUniformData, blend: p2canvas::eval::Blend) -> CanvasDraw {
    use p2canvas::eval::Blend as B;
    CanvasDraw {
        mesh,
        tex,
        tint: d.tint,
        slot_color: d.slot_colors,
        xu: d.xforms.map(|x| [x.m[0], x.m[1], x.t[0], 0.0]),
        xv: d.xforms.map(|x| [x.m[2], x.m[3], x.t[1], 0.0]),
        kinds: d.kinds.map(|k| k as i32),
        ops: d.ops.map(|o| o as i32),
        modulate: d.modulate,
        alpha_test: d.alpha_test,
        blend: match blend {
            B::Opaque => CanvasBlend::Opaque,
            B::Alpha => CanvasBlend::Alpha,
            B::Translucent => CanvasBlend::Translucent,
            B::Modulate => CanvasBlend::Modulate,
            B::AlphaModulate => CanvasBlend::AlphaModulate,
            B::Darken => CanvasBlend::Darken,
            B::Brighten => CanvasBlend::Brighten,
            B::Invisible => CanvasBlend::Invisible,
        },
    }
}

//! The HUD and menus straight from the canvas queue: [`p2canvas::batch::Batcher`] groups the
//! frame's items into draw calls and the batches go to p2gles as packed meshes, with no Bevy mesh,
//! material or image assets and no canvas entities in between. `P2GAME_GLES_HUD_BEVY=1` keeps the
//! old route through p2canvas's Bevy meshes for A/B checks.

use super::Gles;
use super::collect::canvas_draw;
use p2canvas::batch::{Batch, Batcher, Quads, TexImage};
use p2canvas::canvas::Canvas;
use p2canvas::eval::MaterialDb;
use p2gles::bridge::{Cmd, Texture};
use p2gles::dynamic::{pack_mesh, CanvasDraw, MeshIn};
use p2view::scene::PixelFormat;
use std::sync::Arc;

/// Key spaces of the HUD's GPU meshes (one per batch slot, rewritten every frame) and textures.
/// Bevy asset keys are hashes, so these fixed high prefixes do not meet them in practice.
const MESH_KEYS: u64 = 0xC0A5_0000_0000_0000;
const TEXTURE_KEYS: u64 = 0xC0A6_0000_0000_0000;

/// Whether the HUD takes the direct route (the default with p2gles).
pub(crate) fn direct() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| super::enabled() && std::env::var_os("P2GAME_GLES_HUD_BEVY").is_none())
}

#[derive(Default)]
pub(super) struct DirectHud {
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

impl Gles {
    /// Batches and uploads the canvas queue (emptying it); the draws in painter's order.
    pub(super) fn direct_hud(&mut self, canvas: &mut Canvas, db: &Arc<MaterialDb>) -> Vec<CanvasDraw> {
        let items = std::mem::take(&mut canvas.items);
        let hud = &mut self.hud;
        let mut batches = std::mem::take(&mut hud.batches);
        hud.batcher.build(db, &items, (canvas.size_x as f32, canvas.size_y as f32), canvas.time, &mut batches);
        for (id, img) in hud.batcher.take_new_images() {
            self.link.send(Cmd::Texture(TEXTURE_KEYS | id as u64, texture(img)));
        }
        let mut draws = Vec::with_capacity(batches.len());
        for (slot, b) in batches.iter().enumerate() {
            let q: &Quads = &hud.batcher.quads;
            let v = q.vertices(&b.quads);
            Quads::indices(b.quads.len(), &mut hud.indices);
            let mesh = MeshIn { pos: &q.pos[v.clone()], normal: None, uv0: Some(&q.uv[v.clone()]), uv1: None, color: Some(&q.color[v]), joints: None, weights: None, indices: &hud.indices };
            let Some(packed) = pack_mesh(&mesh) else { continue };
            let key = MESH_KEYS | slot as u64;
            self.link.send(Cmd::Mesh(key, packed));
            let m = hud.batcher.material_of(b.material_id);
            draws.push(canvas_draw(key, m.tex.map(|t| t.map(|t| TEXTURE_KEYS | t as u64)), &m.uniform, m.blend));
        }
        hud.batches = batches;
        draws
    }
}

//! What p2gles holds for this frontend: keys handed out for meshes and textures as they go up.

use p2anim::model::{self, Pixels, TexImage};
use p2gles::bridge::{Cmd, Link, Texture};
use p2gles::dynamic::{pack_mesh, MeshIn};
use p2scene::scene::PixelFormat;
use std::collections::HashMap;
use upkg::library::{Library, Obj};

#[derive(Default)]
pub(super) struct Store {
    /// The HUD's keys are high up ([`crate::draw::hud`]); these count from 1.
    last: u64,
    /// By (material, with its opacity texture).
    materials: HashMap<((String, usize), bool), Option<u64>, foldhash::fast::FixedState>,
}

impl Store {
    pub(super) fn mesh(&mut self, link: &mut Link, mesh: &MeshIn) -> Option<u64> {
        let packed = pack_mesh(mesh)?;
        self.last += 1;
        link.send(Cmd::Mesh(self.last, packed));
        Some(self.last)
    }

    /// New contents for a mesh made by [`Store::mesh`]; false if there is nothing to draw (the old
    /// contents stay).
    pub(super) fn update_mesh(&mut self, link: &mut Link, key: u64, mesh: &MeshIn) -> bool {
        let Some(packed) = pack_mesh(mesh) else { return false };
        link.send(Cmd::Mesh(key, packed));
        true
    }

    pub(super) fn remove_mesh(&mut self, link: &mut Link, key: u64) {
        link.send(Cmd::RemoveMesh(key));
    }

    pub(super) fn texture(&mut self, link: &mut Link, width: u32, height: u32, format: PixelFormat, mips: Vec<Vec<u8>>, repeat: bool) -> Option<u64> {
        if mips.is_empty() || width == 0 || height == 0 {
            return None;
        }
        self.last += 1;
        link.send(Cmd::Texture(self.last, Texture { width, height, format, mips, repeat }));
        Some(self.last)
    }

    pub(super) fn remove_texture(&mut self, link: &mut Link, key: u64) {
        link.send(Cmd::RemoveTexture(key));
    }

    pub(super) fn image(&mut self, link: &mut Link, t: &TexImage) -> Option<u64> {
        let format = match t.pixels {
            Pixels::Rgba8 => PixelFormat::Rgba8,
            Pixels::Bc1 => PixelFormat::Bc1,
            Pixels::Bc2 => PixelFormat::Bc2,
            Pixels::Bc3 => PixelFormat::Bc3,
        };
        self.texture(link, t.width, t.height, format, t.mips().map(<[u8]>::to_vec).collect(), true)
    }

    /// The texture of a package material, uploaded once. With `opacity`, a Shader's Opacity
    /// texture (window glass) replaces the diffuse alpha.
    pub(super) fn material(&mut self, link: &mut Link, lib: &Library, mat: &Obj, opacity: bool) -> Option<u64> {
        let key = (mat.key(), opacity);
        if let Some(t) = self.materials.get(&key) {
            return *t;
        }
        let image = lib.material_texture(mat).and_then(|info| {
            let t = info.texture?;
            let texture = upkg::texture::read_texture(&t.pkg, t.export).ok()?;
            let alpha = info.opacity.filter(|_| opacity).and_then(|o| upkg::texture::read_texture(&o.pkg, o.export).ok()?.decode_rgba(0).ok());
            model::texture_image(&texture, alpha.as_ref())
        });
        let uploaded = image.and_then(|i| self.image(link, &i));
        self.materials.insert(key, uploaded);
        uploaded
    }
}

//! Model data of characters and props with no engine in it: skinned sections per level of
//! detail, static mesh geometry, textures ready for a GPU. The game's renderer makes GPU assets of
//! it; the native renderer uploads it as it is.

use crate::runtime::Skeleton;
pub use crate::space::{UU_PER_M, actor_mat, c_mat, rotator_mat, to_render};
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::Arc;
use upkg::ObjRef;
use upkg::library::{Library, Obj};
use upkg::skeletal::{SkeletalMesh, read_skeletal_mesh};
use upkg::texture::read_texture;

/// Decoded mesh data needed per frame.
pub struct RigData {
    pub mesh: SkeletalMesh,
    pub skeleton: Arc<Skeleton>,
    /// Mesh space to actor space (LodMesh scale / origin / rotation).
    pub mesh_xform: Mat4,
}

impl RigData {
    pub fn bone(&self, name: &str) -> Option<usize> {
        self.skeleton.bone(name)
    }

    /// Bind-pose mesh-space bone matrices.
    pub fn bind_world(&self) -> Vec<Mat4> {
        let s = &self.skeleton;
        let mut w: Vec<Mat4> = Vec::with_capacity(s.len());
        for b in 0..s.len() {
            let l = s.ref_pose[b].mat();
            w.push(if b == 0 || s.parents[b] == b { l } else { w[s.parents[b]] * l });
        }
        w
    }
}

/// One material's faces of a skeletal level of detail, in render space.
pub struct SkinSection {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
}

/// The sections of one level of detail, one per material that has faces: (material, section).
pub fn lod_sections(lod: &upkg::skeletal::LodModel) -> Vec<(usize, SkinSection)> {
    // Per-point top-4 influences.
    let mut infl: Vec<Vec<(f32, u16)>> = vec![Vec::new(); lod.points.len()];
    for i in &lod.influences {
        infl[i.point as usize].push((i.weight, i.bone));
    }
    let (joint_idx, joint_w): (Vec<[u16; 4]>, Vec<[f32; 4]>) = infl
        .iter_mut()
        .map(|v| {
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            v.truncate(4);
            let sum: f32 = v.iter().map(|x| x.0).sum::<f32>().max(1e-6);
            let mut idx = [0u16; 4];
            let mut w = [0f32; 4];
            for (k, &(wt, b)) in v.iter().enumerate() {
                idx[k] = b;
                w[k] = wt / sum;
            }
            if v.is_empty() {
                w[0] = 1.0;
            }
            (idx, w)
        })
        .unzip();

    let pos: Vec<Vec3> = lod.points.iter().map(|&p| to_render(p)).collect();
    let centroid = pos.iter().copied().sum::<Vec3>() / pos.len().max(1) as f32;
    // The Y/Z swap mirrors the mesh, so pick the winding that makes faces point outward.
    let mut outward = 0.0;
    for f in &lod.faces {
        let [a, b, cc] = f.wedges.map(|w| pos[lod.wedges[w as usize].point as usize]);
        outward += (b - a).cross(cc - a).dot((a + b + cc) / 3.0 - centroid);
    }
    let flip = outward < 0.0;
    let tri = |f: &upkg::skeletal::Face| if flip { [f.wedges[0], f.wedges[2], f.wedges[1]] } else { f.wedges };
    let mut pnorm = vec![Vec3::ZERO; pos.len()];
    for f in &lod.faces {
        let [a, b, cc] = tri(f).map(|w| lod.wedges[w as usize].point as usize);
        let n = (pos[b] - pos[a]).cross(pos[cc] - pos[a]);
        for p in [a, b, cc] {
            pnorm[p] += n;
        }
    }

    let nmat = lod.faces.iter().map(|f| f.material as usize + 1).max().unwrap_or(1);
    let mut out = Vec::new();
    for mat in 0..nmat {
        let faces: Vec<&upkg::skeletal::Face> = lod.faces.iter().filter(|f| f.material as usize == mat).collect();
        if faces.is_empty() {
            continue;
        }
        let mut remap = vec![u32::MAX; lod.wedges.len()];
        let (mut p, mut n, mut uv, mut ji, mut jw, mut idx) = (vec![], vec![], vec![], vec![], vec![], vec![]);
        for f in &faces {
            for w in tri(f) {
                let w = w as usize;
                if remap[w] == u32::MAX {
                    remap[w] = p.len() as u32;
                    let we = lod.wedges[w];
                    let pt = we.point as usize;
                    p.push(pos[pt].to_array());
                    n.push(pnorm[pt].normalize_or_zero().to_array());
                    uv.push(we.uv);
                    ji.push(joint_idx[pt]);
                    jw.push(joint_w[pt]);
                }
                idx.push(remap[w]);
            }
        }
        out.push((mat, SkinSection { positions: p, normals: n, uvs: uv, joints: ji, weights: jw, indices: idx }));
    }
    out
}

/// How a skin material's alpha is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkinAlpha {
    Opaque,
    /// Alpha-tested at one half.
    Mask,
}

/// Alpha handling of a skin material as UE2 draws it: alpha-tested only when the material asks for
/// it (Shader OB_Masked / AlphaTest, Opacity = Diffuse, a bMasked texture, or a blending wrapper),
/// else opaque. Texture alpha alone is not coverage: xPatchTex.BaliShad (the butterfly
/// knife) uses BaliTex's alpha (under 128 everywhere) as its SpecularityMask, so a blanket alpha
/// test cut the whole knife away.
pub fn skin_alpha(lib: &Library, mat: &Obj) -> SkinAlpha {
    let Some(info) = lib.material_texture(mat) else { return SkinAlpha::Mask };
    let tex_masked = info.texture.as_ref().and_then(|t| read_texture(&t.pkg, t.export).ok()).is_some_and(|t| t.masked);
    // Blending wrappers keep the alpha test the rigs always used (no sorting for skinned parts).
    if info.blended || info.masked || tex_masked {
        SkinAlpha::Mask
    } else {
        SkinAlpha::Opaque
    }
}

/// A section of the full mesh with the material it is drawn with.
pub struct SkinPart {
    /// Material slot of the mesh: what an actor's `Skins` overrides.
    pub slot: usize,
    pub material: Option<Obj>,
    pub section: SkinSection,
}

/// A skeletal mesh with its skins resolved, ready to become GPU resources.
pub struct RigModel {
    pub data: RigData,
    /// Inverse bind pose per bone, render space.
    pub inverse_bind: Vec<Mat4>,
    /// The sections of the full mesh.
    pub parts: Vec<SkinPart>,
    /// Coarser levels of detail: `lods[k][part]` is the section of LOD `k + 1` for `parts[part]`
    /// (`None`: that level has no faces for the part). They share the parts' materials.
    pub lods: Vec<Vec<Option<SkinSection>>>,
}

/// Decodes a skeletal mesh with optional per-material skin overrides.
pub fn rig_model(lib: &Library, mesh_obj: &Obj, skins: &[Option<Obj>]) -> Option<RigModel> {
    let mesh = read_skeletal_mesh(&mesh_obj.pkg, mesh_obj.export).ok()?;
    let lod = mesh.lods.first()?;
    if lod.faces.is_empty() {
        return None;
    }
    let skeleton = Arc::new(Skeleton::from_mesh(&mesh));
    let mesh_xform = skeleton.mesh_xform;
    let data = RigData { mesh, skeleton, mesh_xform };
    let c = c_mat();
    let ci = c.inverse();
    let inverse_bind = data.bind_world().iter().map(|m| c * m.inverse() * ci).collect();
    let mesh = &data.mesh;
    let mut parts = Vec::new();
    let mut part_materials = Vec::new();
    for (mat, section) in lod_sections(&mesh.lods[0]) {
        // Material: explicit skin, else the mesh's own Skins property, else its texture list.
        let material = skins.get(mat).cloned().flatten().or_else(|| {
            let r = mesh.props.object_at("Skins", mat as u32).filter(|o| *o != ObjRef::Null).or_else(|| mesh.textures.get(mat).copied())?;
            lib.resolve(&mesh_obj.pkg, r)
        });
        parts.push(SkinPart { slot: mat, material, section });
        part_materials.push(mat);
    }
    let lods = mesh
        .lods
        .iter()
        .skip(1)
        .map(|l| {
            let mut built: HashMap<usize, SkinSection> = lod_sections(l).into_iter().collect();
            part_materials.iter().map(|m| built.remove(m)).collect()
        })
        .collect();
    Some(RigModel { data, inverse_bind, parts, lods })
}

/// A static mesh in render space: shared vertices and the indices of each section.
pub struct StaticGeometry {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Empty for a section without faces.
    pub sections: Vec<Vec<u32>>,
}

pub fn static_geometry(sm: &upkg::staticmesh::StaticMesh) -> StaticGeometry {
    // Static mesh vertices are in actor units; converted per vertex with the same C as bones, so
    // an actor transform C * M * C^-1 composes correctly.
    let positions: Vec<[f32; 3]> = sm.positions.iter().map(|p| to_render(*p).to_array()).collect();
    let normals = sm.normals.iter().map(|n| Vec3::new(n[0], n[2], n[1]).normalize_or_zero().to_array()).collect();
    let uvs = if sm.uvs.len() == positions.len() { sm.uvs.clone() } else { vec![[0.0; 2]; positions.len()] };
    // The Y/Z swap mirrors geometry: reverse the winding.
    let sections = (0..sm.sections.len()).map(|s| sm.section_indices(s).chunks(3).filter(|t| t.len() == 3).flat_map(|t| [t[0] as u32, t[2] as u32, t[1] as u32]).collect()).collect();
    StaticGeometry { positions, normals, uvs, sections }
}

/// Pixel layout of a [`TexImage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pixels {
    Rgba8,
    Bc1,
    Bc2,
    Bc3,
}

/// A texture's mip levels, largest first, one after another.
pub struct TexImage {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub pixels: Pixels,
    pub data: Vec<u8>,
}

impl TexImage {
    /// The levels one by one.
    pub fn mips(&self) -> impl Iterator<Item = &[u8]> {
        let block = match self.pixels {
            Pixels::Rgba8 => 0usize,
            Pixels::Bc1 => 8,
            Pixels::Bc2 | Pixels::Bc3 => 16,
        };
        let mut at = 0usize;
        (0..self.levels).map_while(move |level| {
            let (w, h) = ((self.width >> level).max(1) as usize, (self.height >> level).max(1) as usize);
            let len = if block == 0 { w * h * 4 } else { w.div_ceil(4) * h.div_ceil(4) * block };
            let mip = self.data.get(at..at + len)?;
            at += len;
            Some(mip)
        })
    }
}

static BC_PASSTHROUGH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets block-compressed (DXT) skins and prop textures go to the renderer as they are, which then keeps them compressed on the
/// GPU: 4-8x less to upload (a 512x512 skin took ~10 ms of the GL thread as RGBA8 and a quarter of that compressed), to hold and to
/// fetch. Only for renderers that take BC data (the `P2GAME_GLES` host); otherwise everything is decoded to RGBA8.
pub fn set_bc_passthrough(on: bool) {
    BC_PASSTHROUGH.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A package texture ready for a GPU: its block-compressed mips untouched when allowed (and no opacity texture has to be merged
/// into the alpha), else every mip decoded to RGBA8.
pub fn texture_image(tex: &upkg::texture::Texture<'_>, opacity: Option<&(u32, u32, Vec<u8>)>) -> Option<TexImage> {
    use upkg::texture::TexFormat;
    let (w, h) = (tex.mips.first()?.width, tex.mips.first()?.height);
    let bc = match tex.format {
        TexFormat::Dxt1 => Some(Pixels::Bc1),
        TexFormat::Dxt3 => Some(Pixels::Bc2),
        TexFormat::Dxt5 => Some(Pixels::Bc3),
        _ => None,
    };
    if let (true, None, Some(format), true) = (BC_PASSTHROUGH.load(std::sync::atomic::Ordering::Relaxed), opacity, bc, w % 4 == 0 && h % 4 == 0 && w > 0) {
        let mut data = Vec::new();
        let mut levels = 0u32;
        let (mut ew, mut eh) = (w, h);
        for m in &tex.mips {
            let need = tex.format.data_size(ew, eh).unwrap_or(usize::MAX);
            if m.width != ew || m.height != eh || m.data.len() < need {
                break;
            }
            data.extend_from_slice(&m.data[..need]);
            levels += 1;
            if ew == 1 && eh == 1 {
                break;
            }
            ew = (ew / 2).max(1);
            eh = (eh / 2).max(1);
        }
        if levels > 0 {
            return Some(TexImage { width: w, height: h, levels, pixels: format, data });
        }
    }
    let mut data = Vec::new();
    let mut levels = 0u32;
    let (mut ew, mut eh) = (w, h);
    for level in 0..tex.mips.len() {
        let m = &tex.mips[level];
        if m.width != ew || m.height != eh {
            break;
        }
        let Ok((_, _, mut px)) = tex.decode_rgba(level) else { break };
        if let Some((sw, sh, src)) = opacity {
            upkg::texture::merge_alpha(&mut px, ew, eh, src, *sw, *sh);
        }
        data.extend_from_slice(&px);
        levels += 1;
        if ew == 1 && eh == 1 {
            break;
        }
        ew = (ew / 2).max(1);
        eh = (eh / 2).max(1);
    }
    (levels > 0).then(|| TexImage { width: w, height: h, levels, pixels: Pixels::Rgba8, data })
}

//! Scene baking (static geometry -> a few big buffers, spatial chunks) and the GLES 3.0 draw loop.

use crate::occlude::DepthBuffer;
use crate::program;
use crate::shaders::{FS, VS};
use glam::{Mat4, Vec3, Vec4};
use glow::HasContext;
use p2scene::scene::{Blend, MeshData, PixelFormat, SceneData};
use std::collections::HashMap;

/// Anisotropic filtering level for mip-mapped textures: `P2GLES_ANISO=N` (default 4; 0 or 1 = off). On the Mali-G31 board 4x costs
/// nothing measurable (pilot walk p50 34.2 against 34.3 ms without) and keeps ground and walls sharp at a slant; 8x was no better.
fn aniso_level() -> Option<f32> {
    static A: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *A.get_or_init(|| {
        let v = std::env::var("P2GLES_ANISO").ok().and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(4.0);
        (v > 1.0).then_some(v)
    })
}


const NONE: u32 = u32::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
struct V {
    pos: [f32; 3],
    uv: [f32; 2],
    uv2: [f32; 2],
    col: [u8; 4],
}
const VSIZE: i32 = std::mem::size_of::<V>() as i32;

/// Pass order: opaque, alpha-tested, terrain splat layers, then blended (sorted back to front).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Pass {
    Opaque = 0,
    Masked = 1,
    Splat = 2,
    Blended = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Key {
    tex: u32,
    lm: u32,
    alpha_map: u32,
    blend: u8, // Blend as u8
    two_sided: bool,
    mode: u8,
    pass: Pass,
    order: u32,
    /// One-pass terrain: index in `Renderer::terrain_progs` (base layer only), else NONE.
    terrain: u32,
    /// One-pass terrain: the blended layers with weight in this chunk (bit k: layer k).
    layers: u32,
}

fn blend_id(b: Blend) -> u8 {
    match b {
        Blend::Opaque => 0,
        Blend::Masked => 1,
        Blend::Translucent => 2,
        Blend::Modulate => 3,
        Blend::Additive => 4,
        Blend::Darken => 5,
    }
}

#[derive(Default)]
struct Chunk {
    verts: Vec<V>,
    idx: Vec<u32>,
    lo: Vec3,
    hi: Vec3,
}

/// `glDrawRangeElements` (glow 0.17 has no wrapper), loaded by main.rs from the EGL display.
pub type DrawRangeElementsFn = unsafe extern "system" fn(u32, u32, u32, i32, u32, *const std::ffi::c_void);
pub static DRAW_RANGE_ELEMENTS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();

/// One draw call of the baked world: a chunk, or the visible chunks of one material gathered.
enum Item {
    /// A single chunk and how many of its indices to draw (all, unless it is thinned by distance).
    One(usize, i32),
    Many { key: Key, first: i32, count: i32, vmin: u32, vmax: u32 },
}

struct Draw {
    key: Key,
    first: i32, // first index
    count: i32,
    /// Vertex index range of this draw: passed to glDrawRangeElements so the driver does not scan
    /// the index buffer on the CPU (Panfrost spent ~88% of the frame doing that).
    vmin: u32,
    vmax: u32,
    lo: Vec3,
    hi: Vec3,
    centre: Vec3,
    /// Area (square metres) of each triangle of the chunk, largest first; the triangles are stored in that order, so the first
    /// `3 * n` indices are the `n` largest. Empty for chunks that are never thinned (blended, small).
    areas: Vec<f32>,
}

/// Distance (metres) from which opaque and alpha-tested chunks drop their smallest triangles (`P2GLES_TRI_LOD_MIN`).
const LOD_MIN_DIST: f32 = 60.0;

/// Triangles smaller than this many square pixels on screen are left out of chunks farther than [`LOD_MIN_DIST`]
/// (`P2GLES_TRI_PX`, default 1, 0 = draw everything); [`crate::adapt`] raises it by up to 5 when the GL thread is behind. At 100-400 m
/// about every third triangle of a town view is under a pixel: it adds the GL thread's time per triangle and next to nothing to the
/// picture.
fn tri_px() -> f32 {
    static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("P2GLES_TRI_PX").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(1.0))
}

/// Indices to draw of a chunk whose triangle areas (largest first) are `areas`, seen from `dist` metres with a focal length of
/// `focal_px` pixels: the triangles covering at least `tri_px` square pixels.
fn thinned_indices(areas: &[f32], tri_px: f32, dist: f32, focal_px: f32) -> i32 {
    let min_area = tri_px * (dist / focal_px).powi(2);
    (areas.partition_point(|&a| a >= min_area) * 3) as i32
}

fn tri_lod_min() -> f32 {
    static V: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var("P2GLES_TRI_LOD_MIN").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(LOD_MIN_DIST))
}

/// The large triangles of one opaque chunk, as occluders (largest first).
struct Occluder {
    lo: Vec3,
    hi: Vec3,
    two_sided: bool,
    areas: Vec<f32>,
    tris: Vec<[Vec3; 3]>,
}

/// Smallest triangle (square metres) kept as an occluder.
const OCCLUDER_AREA: f32 = 0.5;
/// A triangle is rasterised as an occluder when it covers about this many pixels of the occlusion
/// buffer, and at most this many are rasterised per view, nearest chunks first.
const OCCLUDER_PIXELS: f32 = 20.0;
const OCCLUDER_BUDGET: u32 = 4000;

fn occluder(two_sided: bool, verts: &[V], idx: &[u32]) -> Option<Occluder> {
    let mut tris: Vec<(f32, [Vec3; 3])> = idx
        .chunks_exact(3)
        .filter_map(|t| {
            let p = [t[0], t[1], t[2]].map(|i| Vec3::from(verts[i as usize].pos));
            let area = (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5;
            (area >= OCCLUDER_AREA).then_some((area, p))
        })
        .collect();
    if tris.is_empty() {
        return None;
    }
    tris.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (lo, hi) = tris.iter().flat_map(|t| t.1).fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| (lo.min(p), hi.max(p)));
    Some(Occluder { lo, hi, two_sided, areas: tris.iter().map(|t| t.0).collect(), tris: tris.iter().map(|t| t.1).collect() })
}

/// `P2GLES_OCCLUDE=0` draws what is behind walls too.
fn occlusion_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("P2GLES_OCCLUDE").map_or(true, |v| v.trim() != "0"))
}

/// `P2GLES_OCCLUDE_VERIFY=1`: everything culled as hidden is drawn again, unseen, inside an
/// occlusion query against the finished depth buffer: any sample that passes was a wrong cull.
pub fn occlusion_verify() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("P2GLES_OCCLUDE_VERIFY").is_some())
}

pub struct Options {
    pub chunk: f32,
    pub fog: Option<(f32, f32)>,
    pub no_cull: bool,
    /// Actors (map export indices) left out of the bake: movers, drawn by the dynamic pass.
    pub skip_exports: std::collections::HashSet<usize>,
}

struct Baker {
    chunks: HashMap<(Key, i32, i32), Chunk>,
    cell: f32,
}

impl Baker {
    fn chunk(&mut self, key: Key, x: f32, z: f32) -> (&mut Chunk, (i32, i32)) {
        let c = ((x / self.cell).floor() as i32, (z / self.cell).floor() as i32);
        let ch = self.chunks.entry((key, c.0, c.1)).or_insert_with(|| Chunk { lo: Vec3::splat(f32::MAX), hi: Vec3::splat(f32::MIN), ..Default::default() });
        (ch, c)
    }
}

fn push_vert(ch: &mut Chunk, v: V) -> u32 {
    let p = Vec3::from(v.pos);
    ch.lo = ch.lo.min(p);
    ch.hi = ch.hi.max(p);
    ch.verts.push(v);
    (ch.verts.len() - 1) as u32
}

fn pack(c: f32) -> u8 {
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

pub struct Renderer {
    gl: glow::Context,
    /// [0] no discard (opaque, splat, blended), [1] alpha-tested (masked pass).
    progs: [glow::Program; 2],
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    shared_ibo: Option<glow::Buffer>,
    draws: Vec<Draw>,
    /// The baked world's indices on the CPU, to gather the visible chunks of one material into a
    /// single draw call (`compact`).
    idx_cpu: Vec<u32>,
    stream_ibo: crate::stream::StreamBuffer,
    /// The ring buffer holding this frame's gathered indices.
    stream_cur: Option<glow::Buffer>,
    stream: Vec<u32>,
    /// Visible chunks of a material are drawn as one call (`P2GLES_COMPACT=0` draws them one by one).
    compact: bool,
    /// One index buffer per draw record (`P2GLES_ONE_IBO=1`: one shared buffer). Panfrost caches
    /// index min/max per buffer in a small cache; with one shared buffer for ~240 draws the cache
    /// thrashed and the driver rescanned the index ranges on the CPU every frame (~88% of a frame).
    ibos: Vec<Option<glow::Buffer>>,
    order: [Vec<usize>; 4],
    visible_blended: Vec<usize>,
    textures: HashMap<u32, glow::Texture>,
    lightmaps: HashMap<u32, glow::Texture>,
    alphas: HashMap<u32, glow::Texture>,
    terrain_progs: Vec<TerrainProg>,
    white: glow::Texture,
    pub fog: (f32, f32),
    pub fog_color: [f32; 3],
    no_cull: bool,
    pub stats: Stats,
    us: [Uniforms; 2],
    pub total_tris: u64,
    /// false: the host clears (multi-camera frames); `render` only draws.
    pub clear: bool,
    /// `P2GLES_SKIP` and `P2GLES_ONE_PROG`.
    skip_passes: [bool; 4],
    one_program: bool,
    /// Masked pass with alpha to coverage (multisampled surface).
    a2c: bool,
    occluders: Vec<Occluder>,
    /// Leave out what is behind the occluders (see [`crate::occlude`]).
    pub occlude: bool,
    /// The view's occlusion buffer, filled by `render` (see [`crate::occlude`]).
    depth: DepthBuffer,
    /// Whether `depth` holds the occluders of the last view.
    occluding: bool,
    /// (chunks checked, chunks with visible samples) under `P2GLES_OCCLUDE_VERIFY`.
    pub verified: (u64, u64),
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
    pub draws: u32,
    pub tris: u64,
    /// Chunks in the view cone left out because they are behind occluders.
    pub hidden: u32,
    /// Time spent rasterising the occluders, microseconds.
    pub occlusion_us: u32,
}

struct Uniforms {
    vp: glow::UniformLocation,
    cam: glow::UniformLocation,
    mode: glow::UniformLocation,
    cst: glow::UniformLocation,
    atest: glow::UniformLocation,
    fopaque: glow::UniformLocation,
    use_alpha: Option<glow::UniformLocation>,
    fog: glow::UniformLocation,
    fog_color: glow::UniformLocation,
    has_atest: bool,
}

pub static MIPS_GENERATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// DXT1/3/5 mips uploaded as-is (GL_EXT_texture_compression_s3tc): 4-8x less memory and
/// texture bandwidth than the RGBA8 decode. The chain stops where the package's does.
/// Without S3TC in the driver (Mali's own GLES driver offers only ETC2/ASTC) the blocks are
/// decoded to RGBA8 here instead.
pub(crate) unsafe fn upload_bc(gl: &glow::Context, w: u32, h: u32, fmt: PixelFormat, mips: &[Vec<u8>], aniso: bool) -> Option<glow::Texture> {
    let (gl_fmt, block) = match fmt {
        PixelFormat::Bc1 => (0x83F1u32, 8u32), // COMPRESSED_RGBA_S3TC_DXT1_EXT (keeps 1-bit alpha)
        PixelFormat::Bc2 => (0x83F2, 16),      // DXT3
        PixelFormat::Bc3 => (0x83F3, 16),      // DXT5
        PixelFormat::Rgba8 => return None,
    };
    if !s3tc(gl) {
        let tf = match fmt {
            PixelFormat::Bc1 => upkg::texture::TexFormat::Dxt1,
            PixelFormat::Bc2 => upkg::texture::TexFormat::Dxt3,
            _ => upkg::texture::TexFormat::Dxt5,
        };
        let mut rgba = Vec::new();
        for (i, m) in mips.iter().enumerate() {
            let (lw, lh) = ((w >> i).max(1), (h >> i).max(1));
            match upkg::texture::decode_raw(tf, m, lw, lh) {
                Ok(px) => rgba.push(px),
                Err(_) => break,
            }
        }
        if rgba.is_empty() {
            return None;
        }
        let levels: Vec<&[u8]> = rgba.iter().map(|m| m.as_slice()).collect();
        BC_DECODED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        return Some(unsafe { upload_tex(gl, w, h, &levels, true, aniso) });
    }
    unsafe {
        let t = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        let mut n = 0;
        for (i, m) in mips.iter().enumerate() {
            let (lw, lh) = ((w >> i).max(1), (h >> i).max(1));
            let need = (lw.div_ceil(4) * lh.div_ceil(4) * block) as usize;
            if m.len() < need {
                break;
            }
            gl.compressed_tex_image_2d(glow::TEXTURE_2D, i as i32, gl_fmt as i32, lw as i32, lh as i32, 0, need as i32, &m[..need]);
            n += 1;
        }
        if n == 0 || gl.get_error() != glow::NO_ERROR {
            gl.delete_texture(t);
            return None;
        }
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, n - 1);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, if n > 1 { glow::LINEAR_MIPMAP_LINEAR } else { glow::LINEAR } as i32);
        if n > 1
            && let Some(a) = aniso_level().filter(|_| aniso)
        {
            gl.tex_parameter_f32(glow::TEXTURE_2D, 0x84FE, a);
        }
        BC_UPLOADED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(t)
    }
}

pub static BC_UPLOADED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// DXT textures decoded on the CPU because the driver has no S3TC.
pub static BC_DECODED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Whether the driver takes DXT blocks (`GL_EXT_texture_compression_s3tc`); `P2GLES_S3TC=0`
/// decodes them on the CPU anyway.
fn s3tc(gl: &glow::Context) -> bool {
    static S3TC: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *S3TC.get_or_init(|| {
        let ext = gl.supported_extensions();
        let on = std::env::var("P2GLES_S3TC").map_or(true, |v| v != "0")
            && (ext.contains("GL_EXT_texture_compression_s3tc") || ext.contains("GL_ANGLE_texture_compression_dxt5"));
        if !on {
            println!("gles: no S3TC in the driver: DXT textures are decoded on the CPU");
        }
        on
    })
}

/// One mip level down: each destination pixel is the average of the (up to) 2x2 source pixels under it, per channel.
fn box_down(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 4];
    for y in 0..dh {
        let (y0, y1) = ((y * 2).min(sh - 1), (y * 2 + 1).min(sh - 1));
        for x in 0..dw {
            let (x0, x1) = ((x * 2).min(sw - 1), (x * 2 + 1).min(sw - 1));
            for c in 0..4 {
                let sum = src[(y0 * sw + x0) * 4 + c] as u32 + src[(y0 * sw + x1) * 4 + c] as u32 + src[(y1 * sw + x0) * 4 + c] as u32 + src[(y1 * sw + x1) * 4 + c] as u32;
                out[(y * dw + x) * 4 + c] = ((sum + 2) / 4) as u8;
            }
        }
    }
    out
}

pub(crate) unsafe fn upload_tex(gl: &glow::Context, w: u32, h: u32, mips: &[&[u8]], repeat: bool, aniso: bool) -> glow::Texture {
    unsafe {
        let t = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        let wrap = if repeat { glow::REPEAT } else { glow::CLAMP_TO_EDGE } as i32;
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        let mut n = 0;
        for (i, m) in mips.iter().enumerate() {
            let (lw, lh) = ((w >> i).max(1), (h >> i).max(1));
            if m.len() != (lw * lh * 4) as usize {
                break;
            }
            gl.tex_image_2d(glow::TEXTURE_2D, i as i32, glow::RGBA8 as i32, lw as i32, lh as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(m)));
            n += 1;
        }
        if n == 0 {
            return t;
        }
        // Full chain down to 1x1? Packages often ship a partial chain (or none): sampling a
        // large texture minified without mips thrashes the texture cache (Mali-G31: the frame
        // cost barely dropped at quarter resolution). The missing levels are averaged on the CPU
        // (2x2 boxes) and uploaded like the others: `glGenerateMipmap` made the driver flush and
        // wait for the GPU, 7-13 ms of the GL thread for a 64x64 to 256x256 texture the first
        // time it was drawn (`P2GLES_GPU_MIPS=1` brings the GPU path back).
        let full = 32 - w.max(h).leading_zeros() as i32;
        let gen_mips = n < full && std::env::var_os("P2GLES_NO_GENMIPS").is_none();
        let mut cpu_mips = false;
        if gen_mips && std::env::var_os("P2GLES_GPU_MIPS").is_none() {
            let mut level = n as usize;
            let (mut lw, mut lh) = ((w >> (level - 1)).max(1), (h >> (level - 1)).max(1));
            let mut prev: Vec<u8> = mips[level - 1].to_vec();
            while level < full as usize {
                let (nw, nh) = ((lw / 2).max(1), (lh / 2).max(1));
                prev = box_down(&prev, lw as usize, lh as usize, nw as usize, nh as usize);
                gl.tex_image_2d(glow::TEXTURE_2D, level as i32, glow::RGBA8 as i32, nw as i32, nh as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&prev)));
                (lw, lh) = (nw, nh);
                level += 1;
                n += 1;
            }
            cpu_mips = true;
            MIPS_GENERATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if cpu_mips {
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, n - 1);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
        } else if gen_mips {
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_BASE_LEVEL, 0);
            gl.generate_mipmap(glow::TEXTURE_2D);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
            MIPS_GENERATED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else if n > 1 {
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_LEVEL, n - 1);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
        } else {
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        }
        if (n > 1 || gen_mips)
            && let Some(a) = aniso_level().filter(|_| aniso)
        {
            gl.tex_parameter_f32(glow::TEXTURE_2D, 0x84FE, a); // TEXTURE_MAX_ANISOTROPY_EXT
        }
        t
    }
}

impl Renderer {
    pub fn new(gl: glow::Context, data: &SceneData, opts: &Options) -> Renderer {
        let t0 = std::time::Instant::now();
        let ext_aniso = gl.supported_extensions().contains("GL_EXT_texture_filter_anisotropic");
        unsafe {
            // Programs: the same shader with and without the alpha-test discard.
            let a2c = program::alpha_to_coverage(&gl);
            let build = |masked: bool| -> (glow::Program, Uniforms) {
                let fs = if masked { program::masked_source(FS, a2c) } else { FS.into() };
                let prog = program::link(&gl, "world", VS, &fs);
                gl.use_program(Some(prog));
                let loc = |n: &str| gl.get_uniform_location(prog, n);
                let req = |n: &str| loc(n).unwrap_or_else(|| panic!("uniform {n}"));
                // uAlphaTest is optimised out of the program without discard: use a dummy location then.
                let atest = loc("uAlphaTest").unwrap_or_else(|| req("uForceOpaque"));
                let u = Uniforms { vp: req("uVP"), cam: req("uCam"), mode: req("uMode"), cst: req("uConst"), atest, fopaque: req("uForceOpaque"), use_alpha: loc("uUseAlphaMap"), fog: req("uFog"), fog_color: req("uFogColor"), has_atest: masked };
                gl.uniform_1_i32(Some(&req("uTex")), 0);
                if let Some(l) = loc("uLm") { gl.uniform_1_i32(Some(&l), 1); }
                if let Some(l) = loc("uAlphaMap") { gl.uniform_1_i32(Some(&l), 2); }
                (prog, u)
            };
            let (p0, u0) = build(false);
            let (p1, u1) = build(true);
            let progs = [p0, p1];
            let us = [u0, u1];

            // ------------- bake -------------
            let mut baker = Baker { chunks: HashMap::new(), cell: opts.chunk };
            let ambient = data.zone.as_ref().map(|z| [z.ambient[0] * z.ambient_brightness, z.ambient[1] * z.ambient_brightness, z.ambient[2] * z.ambient_brightness]).unwrap_or([0.0; 3]);
            let usable: Vec<bool> = data
                .lightmaps
                .iter()
                .map(|l| {
                    let ok = l.width <= 16384 && l.height <= 16384 && l.rgba.len() as u64 == l.width as u64 * l.height as u64 * 4;
                    let n = (l.rgba.len() / 4).max(1) as u64;
                    let sum: u64 = l.rgba.as_chunks::<4>().0.iter().map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64).sum();
                    ok && sum / (3 * n) >= 8
                })
                .collect();
            let mat_key = |mat: u32, mode: u8, lm: u32| -> Key {
                let m = &data.materials[mat as usize];
                let pass = match m.blend {
                    Blend::Opaque => Pass::Opaque,
                    Blend::Masked => Pass::Masked,
                    _ => Pass::Blended,
                };
                Key { tex: m.texture.unwrap_or(NONE), lm, alpha_map: NONE, blend: blend_id(m.blend), two_sided: m.two_sided, mode, pass, order: 0, terrain: NONE, layers: 0 }
            };
            // The mode for unlit blend types.
            let fix_mode = |k: &mut Key| match k.blend {
                3 => k.mode = 4,
                4 | 5 => k.mode = 3,
                _ => {}
            };

            // World BSP: split triangles into cells.
            for m in &data.world {
                let lm = m.lightmap.filter(|&l| usable.get(l as usize).copied().unwrap_or(false)).filter(|_| !m.uvs_b.is_empty());
                let mut key = mat_key(m.material, if lm.is_some() { 1 } else { 0 }, lm.unwrap_or(NONE));
                fix_mode(&mut key);
                bake_split(&mut baker, key, m, |i| V { pos: m.positions[i], uv: m.uvs[i], uv2: if m.uvs_b.is_empty() { [0.0; 2] } else { m.uvs_b[i] }, col: [0, 0, 0, 255] });
            }
            // Static meshes: bake the transform, one chunk per instance origin cell.
            for inst in data.instances.iter().filter(|i| !opts.skip_exports.contains(&i.export)) {
                let src = &data.meshes[inst.mesh as usize];
                let mat = &data.materials[inst.material as usize];
                if src.positions.is_empty() {
                    continue;
                }
                let colors: Option<Vec<[u8; 4]>> = inst.light.as_ref().filter(|c| !src.source.is_empty() && src.source.iter().all(|&v| (v as usize) < c.len())).map(|c| {
                    let za = inst.zone_ambient.map(|a| a.map(|v| v * 0.65)).unwrap_or(ambient);
                    let g = inst.glow * 0.5;
                    src.source
                        .iter()
                        .map(|&v| {
                            let c = c[v as usize];
                            let f = |k: usize| ((c[k] as f32 + za[k] + g).min(255.0)) as u8;
                            [f(0), f(1), f(2), 255]
                        })
                        .collect()
                });
                let mode = if inst.unlit { 3 } else if colors.is_some() { 2 } else { 0 };
                let mut key = mat_key(inst.material, mode, NONE);
                fix_mode(&mut key);
                let _ = mat;
                let o = inst.transform.w_axis;
                let (ch, _) = baker.chunk(key, o.x, o.z);
                let base = ch.verts.len() as u32;
                for i in 0..src.positions.len() {
                    let p = inst.transform.transform_point3(Vec3::from(src.positions[i]));
                    let col = colors.as_ref().map(|c| c[i]).unwrap_or([0, 0, 0, 255]);
                    push_vert(ch, V { pos: p.to_array(), uv: src.uvs.get(i).copied().unwrap_or([0.0; 2]), uv2: [0.0; 2], col });
                }
                ch.idx.extend(src.indices.iter().map(|&i| i + base));
            }
            // Terrain layers. A terrain whose layers can be mixed in one pass draws its base layer
            // with them (`terrain_groups`) and none of the blended ones.
            let terrain_groups = terrain_groups(data);
            for (li, l) in data.terrain.iter().enumerate() {
                let m = &l.mesh;
                if terrain_groups.iter().any(|g| g.layers.contains(&li)) {
                    continue;
                }
                let mut key = Key { tex: l.texture.unwrap_or(NONE), lm: NONE, alpha_map: if l.order > 0 && l.alpha.is_some() { li as u32 } else { NONE }, blend: 0, two_sided: false, mode: if m.colors.is_empty() { 0 } else { 2 }, pass: if l.order == 0 { Pass::Opaque } else { Pass::Splat }, order: l.order, terrain: NONE, layers: 0 };
                if let Some(gi) = terrain_groups.iter().position(|g| g.base == li) {
                    key.terrain = gi as u32;
                    // Last of the opaque pass, as the blended layers were after it: the depth test
                    // then drops what buildings cover before the layers are sampled.
                    key.order = TERRAIN_LAST;
                }
                // Referenced triangles only (the bounding corners are appended unreferenced).
                bake_split(&mut baker, key, m, |i| {
                    let c = m.colors.get(i).copied().unwrap_or([0.5, 0.5, 0.5, 1.0]);
                    // linear light factor -> gamma, stored halved (shader doubles it)
                    let g = |v: f32| pack(v.max(0.0).powf(1.0 / 2.2) * 0.5);
                    V { pos: m.positions[i], uv: m.uvs[i], uv2: m.uvs_b.get(i).copied().unwrap_or([0.0; 2]), col: [g(c[0]), g(c[1]), g(c[2]), 255] }
                });
            }

            // One-pass terrain chunks carry the layers that have weight in them.
            if !terrain_groups.is_empty() {
                let chunks = std::mem::take(&mut baker.chunks);
                baker.chunks = chunks
                    .into_iter()
                    .map(|((mut k, cx, cz), ch)| {
                        if k.terrain != NONE {
                            k.layers = chunk_layers(data, &terrain_groups[k.terrain as usize], &ch.verts);
                        }
                        ((k, cx, cz), ch)
                    })
                    .collect();
            }

            // ------------- finalise buffers -------------
            let mut keys: Vec<_> = baker.chunks.into_iter().collect();
            keys.sort_by_key(|((k, cx, cz), _)| (k.pass as u8, k.order, k.tex, k.lm, k.alpha_map, k.blend, k.two_sided, k.mode, k.terrain, k.layers, *cx, *cz));
            let mut verts: Vec<V> = Vec::new();
            let mut idx: Vec<u32> = Vec::new();
            let mut draws = Vec::new();
            let mut occluders = Vec::new();
            let mut total_tris = 0u64;
            for ((key, _, _), mut ch) in keys {
                if ch.idx.is_empty() {
                    continue;
                }
                // Opaque and alpha-tested chunks do not depend on the order of their triangles (depth test): store them largest
                // first, so that a far chunk can be drawn as a prefix without its sub-pixel triangles.
                let mut areas = Vec::new();
                if matches!(key.pass, Pass::Opaque | Pass::Masked) && ch.idx.len() >= 3 * 48 {
                    let area = |t: &[u32]| {
                        let p = |i: u32| Vec3::from(ch.verts[i as usize].pos);
                        (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).length() * 0.5
                    };
                    let mut tris: Vec<(f32, [u32; 3])> = ch.idx.chunks_exact(3).map(|t| (area(t), [t[0], t[1], t[2]])).collect();
                    tris.sort_by(|a, b| b.0.total_cmp(&a.0));
                    areas = tris.iter().map(|t| t.0).collect();
                    ch.idx = tris.iter().flat_map(|t| t.1).collect();
                }
                if key.pass == Pass::Opaque && key.blend == 0 {
                    occluders.extend(occluder(key.two_sided, &ch.verts, &ch.idx));
                }
                let base = verts.len() as u32;
                let first = idx.len() as i32;
                verts.extend_from_slice(&ch.verts);
                idx.extend(ch.idx.iter().map(|i| i + base));
                total_tris += ch.idx.len() as u64 / 3;
                draws.push(Draw { key, first, count: ch.idx.len() as i32, vmin: base, vmax: base + ch.verts.len() as u32 - 1, lo: ch.lo, hi: ch.hi, centre: (ch.lo + ch.hi) * 0.5, areas });
            }
            if std::env::var_os("P2GLES_HIST").is_some() {
                let mut h = [0usize; 6];
                let mut t = [0u64; 6];
                for d in &draws {
                    let tris = d.count as u64 / 3;
                    let b = [50, 200, 800, 3000, 12000].iter().filter(|&&e| tris >= e).count();
                    h[b] += 1;
                    t[b] += tris;
                }
                println!("hist: draw records by triangles <50 {}({}t)  <200 {}({}t)  <800 {}({}t)  <3000 {}({}t)  <12000 {}({}t)  more {}({}t)", h[0], t[0], h[1], t[1], h[2], t[2], h[3], t[3], h[4], t[4], h[5], t[5]);
            }
            let mut order: [Vec<usize>; 4] = Default::default();
            for (i, d) in draws.iter().enumerate() {
                order[d.key.pass as usize].push(i);
            }
            let vao = gl.create_vertex_array().unwrap();
            gl.bind_vertex_array(Some(vao));
            let vbo = gl.create_buffer().unwrap();
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, std::slice::from_raw_parts(verts.as_ptr() as *const u8, verts.len() * VSIZE as usize), glow::STATIC_DRAW);
            let mut ibos = vec![None; draws.len()];
            let shared_ibo = if std::env::var_os("P2GLES_ONE_IBO").is_some() {
                let ibo = gl.create_buffer().unwrap();
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ibo));
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, std::slice::from_raw_parts(idx.as_ptr() as *const u8, idx.len() * 4), glow::STATIC_DRAW);
                Some(ibo)
            } else {
                for (d, slot) in draws.iter().zip(&mut ibos) {
                    let b = gl.create_buffer().unwrap();
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(b));
                    let sl = &idx[d.first as usize..(d.first + d.count) as usize];
                    gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, std::slice::from_raw_parts(sl.as_ptr() as *const u8, sl.len() * 4), glow::STATIC_DRAW);
                    *slot = Some(b);
                }
                None
            };
            gl.enable_vertex_attrib_array(0);
            gl.vertex_attrib_pointer_f32(0, 3, glow::FLOAT, false, VSIZE, 0);
            gl.enable_vertex_attrib_array(1);
            gl.vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, VSIZE, 12);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 2, glow::FLOAT, false, VSIZE, 20);
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 4, glow::UNSIGNED_BYTE, true, VSIZE, 28);
            println!("bake: {} verts ({} MB), {} tris, {} draw records ({} opaque, {} masked, {} splat, {} blended) in {} ms", verts.len(), (verts.len() * VSIZE as usize + idx.len() * 4) >> 20, total_tris, draws.len(), order[0].len(), order[1].len(), order[2].len(), order[3].len(), t0.elapsed().as_millis());

            // ------------- textures -------------
            let t1 = std::time::Instant::now();
            let mut textures = HashMap::new();
            let mut lightmaps = HashMap::new();
            let mut alphas = HashMap::new();
            let diffuse = |textures: &mut HashMap<u32, glow::Texture>, tex: u32| {
                if tex != NONE && !textures.contains_key(&tex) {
                    let t = &data.textures[tex as usize];
                    if t.format == PixelFormat::Rgba8 {
                        let mips: Vec<&[u8]> = t.mips.iter().map(|m| m.as_slice()).collect();
                        textures.insert(tex, upload_tex(&gl, t.width, t.height, &mips, true, ext_aniso));
                    } else if let Some(tx) = upload_bc(&gl, t.width, t.height, t.format, &t.mips, ext_aniso) {
                        textures.insert(tex, tx);
                    }
                }
            };
            for g in &terrain_groups {
                for &li in &g.layers {
                    diffuse(&mut textures, data.terrain[li].texture.unwrap_or(NONE));
                }
            }
            for d in &draws {
                let k = d.key;
                diffuse(&mut textures, k.tex);
                if k.lm != NONE && !lightmaps.contains_key(&k.lm) {
                    let l = &data.lightmaps[k.lm as usize];
                    lightmaps.insert(k.lm, upload_tex(&gl, l.width, l.height, &[l.rgba.as_slice()], false, false));
                }
                if k.alpha_map != NONE && !alphas.contains_key(&k.alpha_map) {
                    let (w, h, bytes) = data.terrain[k.alpha_map as usize].alpha.as_ref().unwrap();
                    if bytes.len() as u32 >= w * h {
                        let t = gl.create_texture().unwrap();
                        gl.bind_texture(glow::TEXTURE_2D, Some(t));
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::R8 as i32, *w as i32, *h as i32, 0, glow::RED, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&bytes[..(*w * *h) as usize])));
                        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
                        for p in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                            gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::LINEAR as i32);
                        }
                        for p in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                            gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::CLAMP_TO_EDGE as i32);
                        }
                        alphas.insert(k.alpha_map, t);
                    }
                }
            }
            let white = upload_tex(&gl, 1, 1, &[&[153, 153, 153, 255]], true, false);
            let terrain_progs: Vec<TerrainProg> = terrain_groups.iter().map(|g| TerrainProg::new(&gl, data, g)).collect();
            if !terrain_progs.is_empty() {
                println!("terrain: {} terrain(s) drawn in one pass with {:?} blended layers", terrain_progs.len(), terrain_groups.iter().map(|g| g.layers.len()).collect::<Vec<_>>());
            }
            println!("textures: {} diffuse ({} DXT as-is, {} DXT decoded, {} with generated mips), {} lightmaps, {} alpha maps uploaded in {} ms", textures.len(), BC_UPLOADED.load(std::sync::atomic::Ordering::Relaxed), BC_DECODED.load(std::sync::atomic::Ordering::Relaxed), MIPS_GENERATED.load(std::sync::atomic::Ordering::Relaxed), lightmaps.len(), alphas.len(), t1.elapsed().as_millis());

            let fog = opts.fog.or(data.zone.as_ref().and_then(|z| z.fog).map(|(_, s, e)| (s, e))).unwrap_or((250.0, 1400.0));
            let fog_color = data.zone.as_ref().and_then(|z| z.fog).map(|(c, _, _)| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]).unwrap_or([0.55, 0.68, 0.85]);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            gl.front_face(glow::CCW);
            // Diagnostics, read once: P2GLES_SKIP=opaque,masked,splat,blend leaves those passes out.
            let skip = std::env::var("P2GLES_SKIP").unwrap_or_default();
            let skip_passes = ["opaque", "masked", "splat", "blend"].map(|pass| skip.contains(pass));
            let one_program = std::env::var_os("P2GLES_ONE_PROG").is_some();
            let compact = std::env::var("P2GLES_COMPACT").map_or(true, |v| v != "0");
            let stream_ibo = crate::stream::StreamBuffer::new(&gl);
            Renderer { gl, progs, vao, vbo, shared_ibo, draws, idx_cpu: idx, stream_ibo, stream_cur: None, stream: Vec::new(), compact, ibos, order, visible_blended: Vec::new(), textures, lightmaps, alphas, terrain_progs, white, fog, fog_color, no_cull: opts.no_cull, stats: Stats::default(), us, total_tris, clear: true, skip_passes, one_program, a2c, occluders, occlude: occlusion_on(), depth: DepthBuffer::default(), occluding: false, verified: (0, 0) }
        }
    }

    pub fn render(&mut self, vp: Mat4, cam: Vec3, size: (u32, u32)) {
        let gl = &self.gl;
        // Frustum planes (Gribb/Hartmann) in world space.
        let r = |i: usize| Vec4::new(vp.x_axis[i], vp.y_axis[i], vp.z_axis[i], vp.w_axis[i]);
        let (r0, r1, r2, r3) = (r(0), r(1), r(2), r(3));
        let planes = [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r3 + r2, r3 - r2];
        let fog_end = self.fog.1;
        // Thinning of far chunks (see `tri_px`): the screen's focal length in pixels turns a distance into the area of a pixel.
        let (tri_px, lod_min) = (if tri_px() > 0.0 { tri_px() + 5.0 * crate::adapt::pressure() } else { 0.0 }, tri_lod_min());
        let focal_px = (r1.truncate().length() * size.1 as f32 * 0.5).max(1.0);
        let lod_count = |d: &Draw| -> i32 {
            if tri_px <= 0.0 || d.areas.is_empty() {
                return d.count;
            }
            let dist = (cam.clamp(d.lo, d.hi) - cam).length();
            if dist < lod_min {
                return d.count;
            }
            thinned_indices(&d.areas, tri_px, dist, focal_px)
        };
        let in_view = |lo: Vec3, hi: Vec3| -> bool {
            let near = cam.clamp(lo, hi);
            if (near - cam).length_squared() > fog_end * fog_end {
                return false;
            }
            planes.iter().all(|p| {
                let v = Vec3::new(if p.x >= 0.0 { hi.x } else { lo.x }, if p.y >= 0.0 { hi.y } else { lo.y }, if p.z >= 0.0 { hi.z } else { lo.z });
                p.x * v.x + p.y * v.y + p.z * v.z + p.w >= 0.0
            })
        };
        // The occlusion buffer of this view: the occluders large enough on screen, nearest first.
        let mut depth = std::mem::take(&mut self.depth);
        let occluding = self.occlude && !self.no_cull;
        let occlusion_start = std::time::Instant::now();
        if occluding {
            depth.begin(vp);
            let focal = (r1.truncate().length() * crate::occlude::HEIGHT as f32 * 0.5).max(1.0);
            let mut near: Vec<(f32, u32)> = self.occluders.iter().enumerate().filter(|(_, o)| in_view(o.lo, o.hi)).map(|(i, o)| ((cam.clamp(o.lo, o.hi) - cam).length_squared(), i as u32)).collect();
            near.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            'occluders: for (d2, i) in near {
                let o = &self.occluders[i as usize];
                let n = o.areas.partition_point(|&a| a >= OCCLUDER_PIXELS * d2 / (focal * focal));
                for t in &o.tris[..n] {
                    depth.triangle(t, o.two_sided);
                    if depth.triangles >= OCCLUDER_BUDGET {
                        break 'occluders;
                    }
                }
            }
        }
        let occlusion_us = occlusion_start.elapsed().as_micros() as u32;
        let mut hidden: Vec<usize> = Vec::new();
        let mut visible = |i: usize, d: &Draw, no_cull: bool| -> bool {
            if no_cull {
                return true;
            }
            if !in_view(d.lo, d.hi) {
                return false;
            }
            if occluding && depth.hidden(d.lo, d.hi) {
                hidden.push(i);
                return false;
            }
            true
        };
        let mut stats = Stats::default();
        let mut stream = std::mem::take(&mut self.stream);
        unsafe {
            gl.viewport(0, 0, size.0 as i32, size.1 as i32);
            gl.depth_mask(true);
            gl.disable(glow::BLEND);
            gl.enable(glow::DEPTH_TEST);
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            if self.clear {
                gl.clear_color(self.fog_color[0], self.fog_color[1], self.fog_color[2], 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            }
            gl.bind_vertex_array(Some(self.vao));
            for (pg, u) in self.progs.iter().zip(&self.us) {
                gl.use_program(Some(*pg));
                gl.uniform_matrix_4_f32_slice(Some(&u.vp), false, &vp.to_cols_array());
                gl.uniform_3_f32(Some(&u.cam), cam.x, cam.y, cam.z);
                gl.uniform_2_f32(Some(&u.fog), self.fog.0, self.fog.1);
                gl.uniform_3_f32(Some(&u.cst), 0.75, 0.75, 0.75);
            }
            for t in &self.terrain_progs {
                gl.use_program(Some(t.prog));
                gl.uniform_matrix_4_f32_slice(Some(&t.vp), false, &vp.to_cols_array());
                gl.uniform_3_f32(Some(&t.cam), cam.x, cam.y, cam.z);
                gl.uniform_2_f32(Some(&t.fog), self.fog.0, self.fog.1);
                gl.uniform_3_f32(Some(&t.cst), 0.75, 0.75, 0.75);
                gl.uniform_3_f32(Some(&t.fog_color), self.fog_color[0], self.fog_color[1], self.fog_color[2]);
            }

            let mut cur_tex = u32::MAX - 1;
            let mut cur_lm = u32::MAX - 1;
            let mut cur_alpha = u32::MAX - 1;
            let no_cull = self.no_cull;
            // Blended draws need a sorted list. The other passes can cull as they draw.
            if !self.skip_passes[Pass::Blended as usize] {
                let blended = &mut self.visible_blended;
                blended.clear();
                blended.extend(self.order[Pass::Blended as usize].iter().copied().filter(|&i| visible(i, &self.draws[i], no_cull)));
                blended.sort_by(|&a, &b| {
                    let da = (self.draws[a].centre - cam).length_squared();
                    let db = (self.draws[b].centre - cam).length_squared();
                    db.total_cmp(&da)
                });
            }
            let draw_range = if self.shared_ibo.is_some() && std::env::var_os("P2GLES_NO_RANGE").is_none() {
                DRAW_RANGE_ELEMENTS.get().map(|&f| std::mem::transmute::<usize, DrawRangeElementsFn>(f))
            } else {
                None
            };
            let mut items: Vec<Item> = Vec::new();
            let mut vis: Vec<usize> = Vec::new();
            for (pi, order) in self.order.iter().enumerate() {
                if self.skip_passes[pi] {
                    continue;
                }
                let blended = pi == Pass::Blended as usize;
                let list = if blended { &self.visible_blended } else { order };
                let ui = (pi == 1 && !self.one_program) as usize;
                let u = &self.us[ui];
                gl.use_program(Some(self.progs[ui]));
                if self.a2c {
                    if ui == 1 { gl.enable(glow::SAMPLE_ALPHA_TO_COVERAGE) } else { gl.disable(glow::SAMPLE_ALPHA_TO_COVERAGE) }
                }
                let mut cur_state: Option<Key> = None;
                // What to draw: single chunks, or the visible chunks of one material gathered into
                // one index range (a material is spread over many map cells; a draw call costs the
                // CPU about as much as a couple of thousand triangles).
                items.clear();
                if blended {
                    items.extend(list.iter().map(|&di| Item::One(di, self.draws[di].count)));
                } else {
                    vis.clear();
                    vis.extend(list.iter().copied().filter(|&di| visible(di, &self.draws[di], no_cull)));
                    stream.clear();
                    let mut i = 0;
                    while i < vis.len() {
                        let key = self.draws[vis[i]].key;
                        let mut j = i + 1;
                        if self.compact {
                            while j < vis.len() && self.draws[vis[j]].key == key {
                                j += 1;
                            }
                        }
                        if j - i == 1 {
                            let count = lod_count(&self.draws[vis[i]]);
                            if count > 0 {
                                items.push(Item::One(vis[i], count));
                            }
                        } else {
                            let first = stream.len() as i32;
                            let (mut vmin, mut vmax) = (u32::MAX, 0);
                            for &di in &vis[i..j] {
                                let d = &self.draws[di];
                                stream.extend_from_slice(&self.idx_cpu[d.first as usize..(d.first + lod_count(d)) as usize]);
                                vmin = vmin.min(d.vmin);
                                vmax = vmax.max(d.vmax);
                            }
                            // Everything of the material thinned away (far and tiny): no draw call at all.
                            if stream.len() as i32 > first {
                                items.push(Item::Many { key, first, count: stream.len() as i32 - first, vmin, vmax });
                            }
                        }
                        i = j;
                    }
                    if !stream.is_empty() {
                        self.stream_cur = Some(self.stream_ibo.upload(gl, glow::ELEMENT_ARRAY_BUFFER, crate::stream::bytes(&stream)));
                    }
                }
                for item in &items {
                    let k = match item {
                        Item::One(di, _) => self.draws[*di].key,
                        Item::Many { key, .. } => *key,
                    };
                    // Render state.
                    if cur_state.map(|s| (s.pass, s.blend, s.two_sided)) != Some((k.pass, k.blend, k.two_sided)) {
                        if k.two_sided {
                            gl.disable(glow::CULL_FACE);
                        } else {
                            gl.enable(glow::CULL_FACE);
                        }
                        match (k.pass, k.blend) {
                            (Pass::Opaque, _) | (Pass::Masked, _) => {
                                gl.disable(glow::BLEND);
                                gl.depth_mask(true);
                            }
                            (Pass::Splat, _) | (_, 2) => {
                                gl.enable(glow::BLEND);
                                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                                gl.depth_mask(false);
                            }
                            (_, 3) | (_, 5) => {
                                gl.enable(glow::BLEND);
                                gl.blend_func(glow::DST_COLOR, glow::ZERO);
                                gl.depth_mask(false);
                            }
                            _ => {
                                gl.enable(glow::BLEND);
                                gl.blend_func(glow::SRC_ALPHA, glow::ONE);
                                gl.depth_mask(false);
                            }
                        }
                        if u.has_atest { gl.uniform_1_i32(Some(&u.atest), (k.pass == Pass::Masked) as i32); }
                        gl.uniform_1_i32(Some(&u.fopaque), (k.pass == Pass::Opaque && k.blend == 0) as i32);
                        let fc = match k.blend {
                            3 | 5 => [1.0; 3],
                            4 => [0.0; 3],
                            _ => self.fog_color,
                        };
                        gl.uniform_3_f32(Some(&u.fog_color), fc[0], fc[1], fc[2]);
                    }
                    if cur_state.map(|s| s.mode) != Some(k.mode) {
                        gl.uniform_1_i32(Some(&u.mode), k.mode as i32);
                    }
                    if cur_state.map(|s| s.alpha_map != NONE) != Some(k.alpha_map != NONE) {
                        gl.uniform_1_i32(u.use_alpha.as_ref(), (k.alpha_map != NONE) as i32);
                    }
                    cur_state = Some(k);
                    if k.tex != cur_tex {
                        gl.active_texture(glow::TEXTURE0);
                        gl.bind_texture(glow::TEXTURE_2D, Some(*self.textures.get(&k.tex).unwrap_or(&self.white)));
                        cur_tex = k.tex;
                    }
                    if k.lm != cur_lm && k.lm != NONE {
                        gl.active_texture(glow::TEXTURE1);
                        gl.bind_texture(glow::TEXTURE_2D, self.lightmaps.get(&k.lm).copied());
                        gl.active_texture(glow::TEXTURE0);
                        cur_lm = k.lm;
                    }
                    if k.alpha_map != cur_alpha && k.alpha_map != NONE {
                        gl.active_texture(glow::TEXTURE2);
                        gl.bind_texture(glow::TEXTURE_2D, self.alphas.get(&k.alpha_map).copied());
                        gl.active_texture(glow::TEXTURE0);
                        cur_alpha = k.alpha_map;
                    }
                    // One-pass terrain: the state above is set on the world program; draw with the
                    // terrain's own and its layer textures, then go back.
                    let terrain = if k.terrain != NONE { self.terrain_progs.get(k.terrain as usize) } else { None };
                    if let Some(t) = terrain {
                        gl.use_program(Some(t.prog));
                        gl.uniform_1_i32(Some(&t.mode), k.mode as i32);
                        gl.uniform_1_i32(Some(&t.mask), k.layers as i32);
                        for (i, tex) in t.layers.iter().enumerate() {
                            gl.active_texture(glow::TEXTURE3 + i as u32);
                            gl.bind_texture(glow::TEXTURE_2D, Some(*self.textures.get(tex).unwrap_or(&self.white)));
                        }
                        for (p, a) in t.packs.iter().enumerate() {
                            gl.active_texture(glow::TEXTURE3 + (t.layers.len() + p) as u32);
                            gl.bind_texture(glow::TEXTURE_2D, Some(*a));
                        }
                        gl.active_texture(glow::TEXTURE0);
                    }
                    match item {
                        Item::One(di, count) => {
                            let d = &self.draws[*di];
                            if *count > 0 {
                                if let Some(b) = self.ibos[*di] {
                                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(b));
                                    gl.draw_elements(glow::TRIANGLES, *count, glow::UNSIGNED_INT, 0);
                                } else if let Some(draw_range) = draw_range {
                                    // The shared buffer may have been replaced by a gathered draw's.
                                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, self.shared_ibo);
                                    draw_range(glow::TRIANGLES, d.vmin, d.vmax, *count, glow::UNSIGNED_INT, (d.first as usize * 4) as *const std::ffi::c_void);
                                } else {
                                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, self.shared_ibo);
                                    gl.draw_elements(glow::TRIANGLES, *count, glow::UNSIGNED_INT, d.first * 4);
                                }
                            }
                            stats.tris += *count as u64 / 3;
                        }
                        Item::Many { first, count, vmin, vmax, .. } => {
                            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, self.stream_cur);
                            match DRAW_RANGE_ELEMENTS.get().map(|&f| std::mem::transmute::<usize, DrawRangeElementsFn>(f)) {
                                Some(draw_range) => draw_range(glow::TRIANGLES, *vmin, *vmax, *count, glow::UNSIGNED_INT, (*first as usize * 4) as *const std::ffi::c_void),
                                None => gl.draw_elements(glow::TRIANGLES, *count, glow::UNSIGNED_INT, *first * 4),
                            }
                            stats.tris += *count as u64 / 3;
                        }
                    }
                    if terrain.is_some() {
                        gl.use_program(Some(self.progs[ui]));
                    }
                    stats.draws += 1;
                }
            }
        }
        stats.hidden = hidden.len() as u32;
        stats.occlusion_us = occlusion_us;
        self.stats = stats;
        self.stream = stream;
        self.depth = depth;
        self.occluding = occluding;
        if occlusion_verify() {
            self.verify_hidden(&hidden);
        }
    }

    /// True when the box is behind the occluders of the view last rendered.
    pub fn hidden(&self, lo: Vec3, hi: Vec3) -> bool {
        self.occluding && self.depth.hidden(lo, hi)
    }

    /// See [`occlusion_verify`]. Only depth-writing chunks: layers lie in the surfaces they cover.
    fn verify_hidden(&mut self, hidden: &[usize]) {
        let gl = &self.gl;
        unsafe {
            gl.color_mask(false, false, false, false);
            gl.depth_mask(false);
            gl.depth_func(glow::LESS);
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vao));
            let query = gl.create_query().unwrap();
            for &i in hidden {
                let d = &self.draws[i];
                if !matches!(d.key.pass, Pass::Opaque | Pass::Masked) {
                    continue;
                }
                gl.use_program(Some(self.progs[(d.key.pass == Pass::Masked) as usize]));
                if d.key.two_sided {
                    gl.disable(glow::CULL_FACE);
                } else {
                    gl.enable(glow::CULL_FACE);
                }
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(*self.textures.get(&d.key.tex).unwrap_or(&self.white)));
                gl.begin_query(glow::ANY_SAMPLES_PASSED, query);
                if let Some(b) = self.ibos[i] {
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(b));
                    gl.draw_elements(glow::TRIANGLES, d.count, glow::UNSIGNED_INT, 0);
                } else {
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, self.shared_ibo);
                    gl.draw_elements(glow::TRIANGLES, d.count, glow::UNSIGNED_INT, d.first * 4);
                }
                gl.end_query(glow::ANY_SAMPLES_PASSED);
                self.verified.0 += 1;
                if gl.get_query_parameter_u32(query, glow::QUERY_RESULT) != 0 {
                    self.verified.1 += 1;
                    if self.verified.1 <= 40 {
                        println!("occlude verify: world chunk {i} {:?}..{:?} was visible", d.lo, d.hi);
                    }
                }
            }
            gl.delete_query(query);
            gl.color_mask(true, true, true, true);
            gl.depth_mask(true);
            gl.depth_func(glow::LEQUAL);
        }
    }

    /// Releases the level's GL objects while their context is current.
    pub fn destroy(self) {
        let gl = &self.gl;
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.vbo);
            self.stream_ibo.destroy(gl);
            for ibo in self.ibos.into_iter().flatten().chain(self.shared_ibo) {
                gl.delete_buffer(ibo);
            }
            for tex in self.textures.into_values().chain(self.lightmaps.into_values()).chain(self.alphas.into_values()).chain([self.white]) {
                gl.delete_texture(tex);
            }
            for prog in self.progs {
                gl.delete_program(prog);
            }
            for t in self.terrain_progs {
                gl.delete_program(t.prog);
                for a in t.packs {
                    gl.delete_texture(a);
                }
            }
        }
    }

    pub fn read_pixels(&self, w: u32, h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        unsafe {
            self.gl.finish();
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
        }
        buf
    }

    pub fn finish(&self) {
        unsafe { self.gl.finish() }
    }
}

/// Splits `m`'s triangles into cells by centroid (x, z), remapping vertices per cell.
fn bake_split(b: &mut Baker, key: Key, m: &MeshData, vert: impl Fn(usize) -> V) {
    let mut remap: HashMap<(i32, i32), HashMap<u32, u32>> = HashMap::new();
    let mut pieces = Vec::new();
    for tri in m.indices.as_chunks::<3>().0 {
        let p = |i: u32| Vec3::from(m.positions[i as usize]);
        if !is_large([p(tri[0]), p(tri[1]), p(tri[2])]) {
            let c = (p(tri[0]) + p(tri[1]) + p(tri[2])) / 3.0;
            let (ch, cell) = b.chunk(key, c.x, c.z);
            let rm = remap.entry(cell).or_default();
            for &v in tri {
                let n = *rm.entry(v).or_insert_with(|| push_vert(ch, vert(v as usize)));
                ch.idx.push(n);
            }
            continue;
        }
        pieces.clear();
        subdivide([vert(tri[0] as usize), vert(tri[1] as usize), vert(tri[2] as usize)], &mut pieces);
        for piece in &pieces {
            let c = piece.iter().fold(Vec3::ZERO, |sum, v| sum + Vec3::from(v.pos)) / 3.0;
            let (ch, _) = b.chunk(key, c.x, c.z);
            for &v in piece {
                let n = push_vert(ch, v);
                ch.idx.push(n);
            }
        }
    }
}

/// Longest triangle edge (metres) in the baked world. Fog is computed per vertex, so a huge triangle
/// takes its far corners' fog all over: the main menu's shaft (12 triangles, 625 m tall) was black.
const MAX_EDGE: f32 = 16.0;

fn long_edge(a: Vec3, b: Vec3) -> bool {
    a.distance_squared(b) > MAX_EDGE * MAX_EDGE
}

fn is_large([a, b, c]: [Vec3; 3]) -> bool {
    long_edge(a, b) || long_edge(b, c) || long_edge(c, a)
}

fn midpoint(a: V, b: V) -> V {
    let half = |x: f32, y: f32| (x + y) * 0.5;
    V {
        pos: std::array::from_fn(|i| half(a.pos[i], b.pos[i])),
        uv: std::array::from_fn(|i| half(a.uv[i], b.uv[i])),
        uv2: std::array::from_fn(|i| half(a.uv2[i], b.uv2[i])),
        col: std::array::from_fn(|i| (a.col[i] as u16 + b.col[i] as u16).div_ceil(2) as u8),
    }
}

/// Cuts a triangle until no edge is long, keeping its winding. Whether an edge is cut, and where,
/// depends only on its two ends, so triangles sharing an edge still meet without cracks.
fn subdivide(t: [V; 3], out: &mut Vec<[V; 3]>) {
    let long: [bool; 3] = std::array::from_fn(|i| long_edge(Vec3::from(t[i].pos), Vec3::from(t[(i + 1) % 3].pos)));
    // Rotated so that the cut edges come first: (a, b), then (b, c).
    let turn = |i: usize| [t[i], t[(i + 1) % 3], t[(i + 2) % 3]];
    match long.iter().filter(|&&l| l).count() {
        0 => out.push(t),
        1 => {
            let [a, b, c] = turn(long.iter().position(|&l| l).unwrap());
            let ab = midpoint(a, b);
            subdivide([a, ab, c], out);
            subdivide([ab, b, c], out);
        }
        2 => {
            let [a, b, c] = turn((0..3).find(|&i| long[i] && long[(i + 1) % 3]).unwrap());
            let (ab, bc) = (midpoint(a, b), midpoint(b, c));
            subdivide([ab, b, bc], out);
            subdivide([a, ab, bc], out);
            subdivide([a, bc, c], out);
        }
        _ => {
            let [a, b, c] = t;
            let (ab, bc, ca) = (midpoint(a, b), midpoint(b, c), midpoint(c, a));
            for piece in [[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]] {
                subdivide(piece, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: f32, z: f32) -> V {
        V { pos: [x, 0.0, z], uv: [x, z], uv2: [0.0; 2], col: [0, 0, 0, 255] }
    }

    fn area2(t: &[V; 3]) -> f32 {
        let p = |i: usize| Vec3::from(t[i].pos);
        (p(1) - p(0)).cross(p(2) - p(0)).y
    }

    #[test]
    fn large_triangles_are_cut_into_small_ones_of_the_same_total_area_and_winding() {
        // Long thin, right-angled and nearly equilateral triangles.
        for t in [[v(0.0, 0.0), v(625.0, 0.0), v(0.0, 3.0)], [v(0.0, 0.0), v(156.0, 0.0), v(0.0, 156.0)], [v(0.0, 0.0), v(40.0, 0.0), v(20.0, 35.0)]] {
            let mut out = Vec::new();
            subdivide(t, &mut out);
            assert!(out.iter().all(|p| !is_large([0, 1, 2].map(|i| Vec3::from(p[i].pos)))));
            assert!(out.iter().all(|p| area2(p) * area2(&t) > 0.0), "winding");
            let total: f32 = out.iter().map(area2).sum();
            assert!((total - area2(&t)).abs() <= area2(&t).abs() * 1e-4, "area {total} {}", area2(&t));
            // Texture coordinates follow the positions.
            assert!(out.iter().flatten().all(|q| (q.uv[0] - q.pos[0]).abs() < 1e-3 && (q.uv[1] - q.pos[2]).abs() < 1e-3));
        }
    }
}

#[cfg(test)]
mod mip_tests {
    use super::box_down;

    #[test]
    fn box_down_averages_2x2_blocks_per_channel() {
        // 4x2 RGBA: left block (0,0), (1,0), (0,1), (1,1); right block likewise.
        let px = |r: u8, g: u8, b: u8, a: u8| [r, g, b, a];
        let mut src = Vec::new();
        for row in 0..2 {
            for x in 0..4 {
                let v = (x as u8) * 40 + row as u8 * 10;
                src.extend_from_slice(&px(v, 255 - v, 7, if x < 2 { 255 } else { 0 }));
            }
        }
        let d = box_down(&src, 4, 2, 2, 1);
        // Left block: x 0..1 rows 0..1 -> r = (0+40+10+50)/4 = 25, rounded to nearest; alpha 255.
        assert_eq!(&d[0..4], &[25, 230, 7, 255]);
        // Right block: r = (80+120+90+130)/4 = 105.
        assert_eq!(&d[4..8], &[105, 150, 7, 0]);
    }

    #[test]
    fn box_down_clamps_at_odd_and_one_pixel_edges() {
        // 1x1 stays itself; a 2x1 row goes to 1x1 as the mean of both pixels.
        assert_eq!(box_down(&[10, 20, 30, 40], 1, 1, 1, 1), vec![10, 20, 30, 40]);
        assert_eq!(box_down(&[0, 0, 0, 0, 100, 200, 50, 255], 2, 1, 1, 1), vec![50, 100, 25, 128]);
    }
}

#[cfg(test)]
mod thin_tests {
    use super::thinned_indices;

    #[test]
    fn keeps_exactly_the_triangles_covering_the_threshold() {
        // 10 triangles, 100 m^2 down to 1 m^2 (largest first). 400 px focal length, 200 m away: one pixel is (200/400)^2 = 0.25 m^2.
        let areas: Vec<f32> = (0..10).map(|i| 100.0 / (1 << i.min(6)) as f32).collect();
        // threshold 1 px^2 = 0.25 m^2: everything is kept; 8 px^2 = 2 m^2: those of at least 2 m^2.
        assert_eq!(thinned_indices(&areas, 1.0, 200.0, 400.0), 30);
        let kept = areas.iter().filter(|&&a| a >= 2.0).count() as i32;
        assert_eq!(thinned_indices(&areas, 8.0, 200.0, 400.0), kept * 3);
        // Farther away a pixel covers more: fewer triangles survive.
        assert!(thinned_indices(&areas, 1.0, 800.0, 400.0) < 30);
        // Closer: all.
        assert_eq!(thinned_indices(&areas, 0.5, 10.0, 400.0), 30);
    }
}

/// A terrain drawn in one pass: its base layer and the blended layers above it.
struct TerrainGroup {
    /// Index of the base layer in `SceneData::terrain`.
    base: usize,
    /// The blended layers, in draw order.
    layers: Vec<usize>,
}

/// Draw order of one-pass terrain within the opaque pass (after everything else).
const TERRAIN_LAST: u32 = u32::MAX;

/// Blended layers one pass can take (texture units 3.. hold the layers, then the weight packs).
const TERRAIN_MAX_LAYERS: usize = 8;

/// The terrains whose layers can be mixed in one pass (`P2GLES_TERRAIN_ONEPASS=0`: none): an
/// opaque base layer, 1-8 layers with a weight map, all maps of one size, all lit alike.
fn terrain_groups(data: &SceneData) -> Vec<TerrainGroup> {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var("P2GLES_TERRAIN_ONEPASS").map_or(true, |v| v != "0")) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.terrain.len() {
        let mut j = i + 1;
        while j < data.terrain.len() && data.terrain[j].terrain == data.terrain[i].terrain {
            j += 1;
        }
        let base = &data.terrain[i];
        let layers: Vec<usize> = (i + 1..j).collect();
        let size = layers.first().and_then(|&l| data.terrain[l].alpha.as_ref()).map(|(w, h, _)| (*w, *h));
        let ok = base.order == 0
            && !layers.is_empty()
            && layers.len() <= TERRAIN_MAX_LAYERS
            && layers.iter().all(|&l| {
                let t = &data.terrain[l];
                t.order > 0
                    && t.mesh.colors.is_empty() == base.mesh.colors.is_empty()
                    && t.alpha.as_ref().is_some_and(|(w, h, a)| Some((*w, *h)) == size && a.len() as u64 >= *w as u64 * *h as u64)
            });
        if ok {
            out.push(TerrainGroup { base: i, layers });
        }
        i = j;
    }
    out
}

/// The layers of `g` whose weight map is not zero under the chunk's vertices (bit k: layer k),
/// widened by a texel for the bilinear filter.
fn chunk_layers(data: &SceneData, g: &TerrainGroup, verts: &[V]) -> u32 {
    let (lo, hi) = verts.iter().fold(([f32::MAX; 2], [f32::MIN; 2]), |(lo, hi), v| ([lo[0].min(v.uv2[0]), lo[1].min(v.uv2[1])], [hi[0].max(v.uv2[0]), hi[1].max(v.uv2[1])]));
    let [gw, gh] = data.terrain[g.base].grid;
    let mut mask = 0;
    for (k, &l) in g.layers.iter().enumerate() {
        let Some((aw, ah, a)) = data.terrain[l].alpha.as_ref() else { continue };
        let (aw, ah) = (*aw as i64, *ah as i64);
        // uv2 is grid / size + 0.5 / grid size; texel centres of the map are at (i + 0.5) / map size.
        let texel = |u: f32, size: i64, grid: u32| (u - 0.5 / grid as f32) * size as f32;
        let (x0, x1) = ((texel(lo[0], aw, gw).floor() as i64 - 1).clamp(0, aw - 1), (texel(hi[0], aw, gw).ceil() as i64 + 1).clamp(0, aw - 1));
        let (y0, y1) = ((texel(lo[1], ah, gh).floor() as i64 - 1).clamp(0, ah - 1), (texel(hi[1], ah, gh).ceil() as i64 + 1).clamp(0, ah - 1));
        if (y0..=y1).any(|y| (x0..=x1).any(|x| a[(y * aw + x) as usize] > 0)) {
            mask |= 1 << k;
        }
    }
    mask
}

struct TerrainProg {
    prog: glow::Program,
    vp: glow::UniformLocation,
    cam: glow::UniformLocation,
    mode: glow::UniformLocation,
    mask: glow::UniformLocation,
    cst: glow::UniformLocation,
    fog: glow::UniformLocation,
    fog_color: glow::UniformLocation,
    /// Texture ids of the blended layers (units 3..).
    layers: Vec<u32>,
    /// Their weight maps, four per RGBA texture (the units after the layers').
    packs: Vec<glow::Texture>,
}

impl TerrainProg {
    unsafe fn new(gl: &glow::Context, data: &SceneData, g: &TerrainGroup) -> TerrainProg {
        unsafe {
            let n = g.layers.len();
            let (vs, fs) = crate::shaders::terrain_sources(n);
            let prog = program::link(gl, "terrain", &vs, &fs);
            gl.use_program(Some(prog));
            let loc = |name: &str| gl.get_uniform_location(prog, name).unwrap_or_else(|| panic!("terrain uniform {name}"));
            gl.uniform_1_i32(Some(&loc("uTex")), 0);
            for k in 0..n {
                gl.uniform_1_i32(Some(&loc(&format!("uT{k}"))), 3 + k as i32);
            }
            let packs_n = n.div_ceil(4);
            for p in 0..packs_n {
                gl.uniform_1_i32(Some(&loc(&format!("uA{p}"))), (3 + n + p) as i32);
            }
            let (us, vs): (Vec<f32>, Vec<f32>) = (g.layers.iter().flat_map(|&l| data.terrain[l].uv_affine[0]).collect(), g.layers.iter().flat_map(|&l| data.terrain[l].uv_affine[1]).collect());
            gl.uniform_4_f32_slice(Some(&loc("uLU")), &us);
            gl.uniform_4_f32_slice(Some(&loc("uLV")), &vs);
            // The base layer's vertex weight coordinates are grid / size + 0.5 / size; the maps want + 0.5 / map size.
            let (aw, ah, _) = data.terrain[g.layers[0]].alpha.as_ref().unwrap();
            let [gw, gh] = data.terrain[g.base].grid;
            gl.uniform_2_f32(Some(&loc("uAOff")), 0.5 / *aw as f32 - 0.5 / gw as f32, 0.5 / *ah as f32 - 0.5 / gh as f32);
            let (aw, ah) = (*aw as usize, *ah as usize);
            let packs = (0..packs_n)
                .map(|p| {
                    let mut px = vec![0u8; aw * ah * 4];
                    for c in 0..4 {
                        let Some(&l) = g.layers.get(p * 4 + c) else { break };
                        let (_, _, a) = data.terrain[l].alpha.as_ref().unwrap();
                        for (i, v) in a[..aw * ah].iter().enumerate() {
                            px[i * 4 + c] = *v;
                        }
                    }
                    let t = gl.create_texture().unwrap();
                    gl.bind_texture(glow::TEXTURE_2D, Some(t));
                    gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, aw as i32, ah as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&px)));
                    for p in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::LINEAR as i32);
                    }
                    for p in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, p, glow::CLAMP_TO_EDGE as i32);
                    }
                    t
                })
                .collect();
            TerrainProg {
                vp: loc("uVP"),
                cam: loc("uCam"),
                mode: loc("uMode"),
                mask: loc("uMask"),
                cst: loc("uConst"),
                fog: loc("uFog"),
                fog_color: loc("uFogColor"),
                layers: g.layers.iter().map(|&l| data.terrain[l].texture.unwrap_or(NONE)).collect(),
                packs,
                prog,
            }
        }
    }
}

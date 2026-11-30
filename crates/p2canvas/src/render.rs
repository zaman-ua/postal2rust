//! Bevy side: turns the frame's [`crate::batch::Batch`]es into 2D meshes drawn with
//! [`CanvasMaterial`]. Batches are placed at increasing Z in the transparent 2D phase so painter's
//! order matches call order. Mesh entities and material assets are pooled and reused between
//! frames. `CanvasPlugin { bevy_flush: false }` leaves the queue to another renderer (p2gles).

use crate::batch::{Batch, Batcher, Quads, TexImage};
pub use crate::batch::CanvasUniformData;
use crate::canvas::Canvas;
use crate::eval::{Blend, MaterialDb, UvXform};
use crate::font::CanvasFont;
use bevy::asset::{AssetPath, RenderAssetUsages, embedded_asset, embedded_path};
use bevy::camera::ScalingMode;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::{Indices, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, BlendComponent, BlendFactor, BlendOperation, BlendState, Extent3d, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError, TextureDimension,
    TextureFormat,
};
use bevy::shader::ShaderRef;
use bevy::sprite_render::{AlphaMode2d, Material2d, Material2dKey, Material2dPlugin, MeshMaterial2d};
use bevy::window::PrimaryWindow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use upkg::library::{Library, Obj};

// ------------------------------------------------------------------ material

#[derive(Clone, Default, ShaderType)]
pub struct CanvasUniform {
    pub tint: Vec4,
    pub slot_color0: Vec4,
    pub slot_color1: Vec4,
    pub slot_color2: Vec4,
    pub xu0: Vec4,
    pub xv0: Vec4,
    pub xu1: Vec4,
    pub xv1: Vec4,
    pub xu2: Vec4,
    pub xv2: Vec4,
    pub kinds: UVec4,
    pub ops: UVec4,
    pub params: Vec4,
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
#[bind_group_data(CanvasMaterialKey)]
#[uniform(0, CanvasUniform)]
pub struct CanvasMaterial {
    pub uniform_data: CanvasUniformData,
    #[texture(1)]
    #[sampler(2)]
    pub tex0: Option<Handle<Image>>,
    #[texture(3)]
    #[sampler(4)]
    pub tex1: Option<Handle<Image>>,
    #[texture(5)]
    #[sampler(6)]
    pub tex2: Option<Handle<Image>>,
    pub blend: Blend,
}

impl bevy::render::render_resource::AsBindGroupShaderType<CanvasUniform> for CanvasMaterial {
    fn as_bind_group_shader_type(&self, _images: &bevy::render::render_asset::RenderAssets<bevy::render::texture::GpuImage>) -> CanvasUniform {
        let d = &self.uniform_data;
        let row = |x: &UvXform| (Vec4::new(x.m[0], x.m[1], x.t[0], 0.0), Vec4::new(x.m[2], x.m[3], x.t[1], 0.0));
        let (xu0, xv0) = row(&d.xforms[0]);
        let (xu1, xv1) = row(&d.xforms[1]);
        let (xu2, xv2) = row(&d.xforms[2]);
        CanvasUniform {
            tint: Vec4::from(d.tint),
            slot_color0: Vec4::from(d.slot_colors[0]),
            slot_color1: Vec4::from(d.slot_colors[1]),
            slot_color2: Vec4::from(d.slot_colors[2]),
            xu0,
            xv0,
            xu1,
            xv1,
            xu2,
            xv2,
            kinds: UVec4::new(d.kinds[0], d.kinds[1], d.kinds[2], 0),
            ops: UVec4::from(d.ops),
            params: Vec4::new(d.modulate, d.alpha_test, 0.0, 0.0),
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Hash, Eq, PartialEq)]
pub struct CanvasMaterialKey {
    blend: Blend,
}

impl From<&CanvasMaterial> for CanvasMaterialKey {
    fn from(m: &CanvasMaterial) -> Self {
        Self { blend: m.blend }
    }
}

fn blend_state(b: Blend) -> Option<BlendState> {
    let c = |src, dst| BlendComponent { src_factor: src, dst_factor: dst, operation: BlendOperation::Add };
    let alpha = c(BlendFactor::One, BlendFactor::OneMinusSrcAlpha);
    Some(match b {
        Blend::Opaque => return None,
        Blend::Alpha => BlendState::ALPHA_BLENDING,
        // Src + Dst * (1 - Src)
        Blend::Translucent => BlendState { color: c(BlendFactor::One, BlendFactor::OneMinusSrc), alpha },
        // Src * Dst * 2
        Blend::Modulate => BlendState { color: c(BlendFactor::Dst, BlendFactor::Src), alpha: c(BlendFactor::Zero, BlendFactor::One) },
        Blend::AlphaModulate => BlendState { color: c(BlendFactor::One, BlendFactor::OneMinusSrcAlpha), alpha },
        Blend::Darken => BlendState { color: c(BlendFactor::Zero, BlendFactor::OneMinusSrc), alpha: c(BlendFactor::Zero, BlendFactor::One) },
        Blend::Brighten => BlendState { color: c(BlendFactor::One, BlendFactor::One), alpha: c(BlendFactor::Zero, BlendFactor::One) },
        Blend::Invisible => BlendState { color: c(BlendFactor::Zero, BlendFactor::One), alpha: c(BlendFactor::Zero, BlendFactor::One) },
    })
}

impl Material2d for CanvasMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(AssetPath::from_path_buf(embedded_path!("canvas.wgsl")).with_source("embedded"))
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        // Everything goes through the sorted transparent phase so draw order is call order.
        AlphaMode2d::Blend
    }

    fn specialize(descriptor: &mut RenderPipelineDescriptor, _layout: &MeshVertexBufferLayoutRef, key: Material2dKey<Self>) -> Result<(), SpecializedMeshPipelineError> {
        if let Some(frag) = descriptor.fragment.as_mut() {
            for t in frag.targets.iter_mut().flatten() {
                t.blend = blend_state(key.bind_group_data.blend);
            }
        }
        if let Some(ds) = descriptor.depth_stencil.as_mut() {
            ds.depth_write_enabled = Some(false);
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ resources

/// Game-side access to fonts, materials and their sizes.
#[derive(Resource, Clone)]
pub struct CanvasAssets {
    pub db: Arc<MaterialDb>,
    fonts: Arc<Mutex<HashMap<String, Option<Arc<CanvasFont>>>>>,
}

impl CanvasAssets {
    pub fn new(lib: Arc<Library>) -> Self {
        Self { db: Arc::new(MaterialDb::new(lib)), fonts: Default::default() }
    }

    /// Loads a font by "Package.Name" (e.g. "p2fonts.Plain24").
    pub fn font(&self, name: &str) -> Option<Arc<CanvasFont>> {
        let key = name.to_ascii_lowercase();
        if let Some(f) = self.fonts.lock().unwrap().get(&key) {
            return f.clone();
        }
        let f = self.db.find(name, Some("Font")).and_then(|o| CanvasFont::load(&self.db.lib, &o));
        self.fonts.lock().unwrap().insert(key, f.clone());
        f
    }

    /// Finds a material object by "Package.Group.Name".
    pub fn material(&self, name: &str) -> Option<Obj> {
        self.db.find(name, None)
    }
}

/// The frame's Canvas. Fill it during `Update`; it is flushed to the GPU in `PostUpdate` and reset
/// (via `Canvas::begin_frame`) in `PreUpdate` with the window size and elapsed time.
#[derive(Resource, Default)]
pub struct HudCanvas(pub Canvas);

#[derive(Component)]
pub struct CanvasCamera;

#[derive(Component)]
struct CanvasBatch;

#[derive(Default, Resource)]
struct RenderCache {
    batcher: Batcher,
    batches: Vec<Batch>,
    indices: Vec<u32>,
    images: HashMap<u32, Handle<Image>>,
    /// By material id.
    materials: Vec<Option<Handle<CanvasMaterial>>>,
    pool: Vec<(Entity, Handle<Mesh>)>,
}

/// Last frame's batch statistics.
#[derive(Default, Resource, Clone, Copy, Debug)]
pub struct CanvasStats {
    pub batches: usize,
    pub quads: usize,
    pub materials: usize,
    pub images: usize,
}

pub struct CanvasPlugin {
    pub lib: Arc<Library>,
    /// Clear colour for the canvas camera; `None` draws over whatever earlier cameras rendered.
    pub clear: Option<Color>,
    /// Batch the queue into Bevy meshes in `PostUpdate`. Off when another renderer takes
    /// `HudCanvas::items` itself (p2game with p2gles).
    pub bevy_flush: bool,
}

#[derive(Resource, Clone, Copy)]
struct CanvasClear(Option<Color>);

impl Plugin for CanvasPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "canvas.wgsl");
        app.add_plugins(Material2dPlugin::<CanvasMaterial>::default())
            .insert_resource(CanvasAssets::new(self.lib.clone()))
            .insert_resource(CanvasClear(self.clear))
            .init_resource::<HudCanvas>()
            .init_resource::<RenderCache>()
            .init_resource::<CanvasStats>()
            .add_systems(Startup, spawn_camera)
            .add_systems(PreUpdate, begin_frame);
        if self.bevy_flush {
            app.add_systems(PostUpdate, flush);
        }
    }
}

fn spawn_camera(mut commands: Commands, clear: Res<CanvasClear>, existing: Query<(), With<CanvasCamera>>) {
    if !existing.is_empty() {
        return;
    }
    let clear_color = match clear.0 {
        Some(c) => ClearColorConfig::Custom(c),
        None => ClearColorConfig::None,
    };
    commands.spawn((
        Camera2d,
        Camera { order: 100, clear_color, ..default() },
        Projection::Orthographic(OrthographicProjection { scaling_mode: ScalingMode::Fixed { width: 640.0, height: 480.0 }, ..OrthographicProjection::default_2d() }),
        CanvasCamera,
    ));
}

fn begin_frame(time: Res<Time>, windows: Query<&Window, With<PrimaryWindow>>, mut hud: ResMut<HudCanvas>, mut cams: Query<&mut Projection, With<CanvasCamera>>) {
    let (w, h) = windows.single().map(|w| (w.physical_width().max(1) as i32, w.physical_height().max(1) as i32)).unwrap_or((640, 480));
    hud.0.begin_frame(w, h, time.elapsed_secs());
    for mut p in &mut cams {
        if let Projection::Orthographic(o) = &mut *p {
            o.scaling_mode = ScalingMode::Fixed { width: w as f32, height: h as f32 };
        }
    }
}

fn make_image(t: TexImage) -> Image {
    let mut img = Image::new_uninit(Extent3d { width: t.width, height: t.height, depth_or_array_layers: 1 }, TextureDimension::D2, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::RENDER_WORLD);
    img.data = Some(t.data);
    img.texture_descriptor.mip_level_count = t.levels;
    let filter = if t.nearest { ImageFilterMode::Nearest } else { ImageFilterMode::Linear };
    img.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: if t.clamp_u { ImageAddressMode::ClampToEdge } else { ImageAddressMode::Repeat },
        address_mode_v: if t.clamp_v { ImageAddressMode::ClampToEdge } else { ImageAddressMode::Repeat },
        mag_filter: filter,
        min_filter: filter,
        mipmap_filter: ImageFilterMode::Linear,
        ..default()
    });
    img
}

#[allow(clippy::too_many_arguments)]
fn flush(
    mut commands: Commands,
    mut hud: ResMut<HudCanvas>,
    assets: Res<CanvasAssets>,
    mut cache: ResMut<RenderCache>,
    mut stats: ResMut<CanvasStats>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<CanvasMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut batches_q: Query<(&mut Transform, &mut Visibility, &mut MeshMaterial2d<CanvasMaterial>), With<CanvasBatch>>,
) {
    let canvas = &mut hud.0;
    let items = std::mem::take(&mut canvas.items);
    let (sw, sh, t) = (canvas.size_x as f32, canvas.size_y as f32, canvas.time);
    let cache = &mut *cache;
    let mut batches = std::mem::take(&mut cache.batches);
    cache.batcher.build(&assets.db, &items, (sw, sh), t, &mut batches);
    for (id, img) in cache.batcher.take_new_images() {
        cache.images.insert(id, images.add(make_image(img)));
    }

    // Material assets, created or updated for the batches that changed.
    for b in &batches {
        let id = b.material_id as usize;
        if cache.materials.len() <= id {
            cache.materials.resize(id + 1, None);
        }
        if !b.changed && cache.materials[id].is_some() {
            continue;
        }
        let m = cache.batcher.material_of(b.material_id);
        let [tex0, tex1, tex2] = m.tex.map(|t| t.and_then(|t| cache.images.get(&t).cloned()));
        let new = CanvasMaterial { uniform_data: m.uniform.clone(), tex0, tex1, tex2, blend: m.blend };
        if let Some(mut mat) = cache.materials[id].as_ref().and_then(|h| mats.get_mut(h)) {
            *mat = new;
        } else {
            cache.materials[id] = Some(mats.add(new));
        }
    }

    // One mesh per batch; reuse pooled entities.
    let mut quads = 0;
    for (bi, b) in batches.iter().enumerate() {
        let n = b.quads.len();
        quads += n;
        let v = cache.batcher.quads.vertices(&b.quads);
        let q: &Quads = &cache.batcher.quads;
        Quads::indices(n, &mut cache.indices);
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, q.pos[v.clone()].to_vec());
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, q.uv[v.clone()].to_vec());
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, q.color[v].to_vec());
        mesh.insert_indices(Indices::U32(cache.indices.clone()));
        let mat = cache.materials[b.material_id as usize].clone().expect("material made above");
        let z = bi as f32 * 0.01;
        if let Some((e, mh)) = cache.pool.get(bi).cloned() {
            let _ = meshes.insert(&mh, mesh);
            if let Ok((mut tf, mut vis, mut mm)) = batches_q.get_mut(e) {
                tf.translation.z = z;
                *vis = Visibility::Visible;
                if mm.0 != mat {
                    mm.0 = mat;
                }
            }
        } else {
            let mh = meshes.add(mesh);
            let e = commands.spawn((Mesh2d(mh.clone()), MeshMaterial2d(mat), Transform::from_xyz(0.0, 0.0, z), NoFrustumCulling, CanvasBatch)).id();
            cache.pool.push((e, mh));
        }
    }
    for (e, _) in cache.pool.iter().skip(batches.len()) {
        if let Ok((_, mut vis, _)) = batches_q.get_mut(*e) {
            *vis = Visibility::Hidden;
        }
    }
    let (materials, images) = cache.batcher.cache_sizes();
    *stats = CanvasStats { batches: batches.len(), quads, materials, images };
    cache.batches = batches;
}

//! Frame protocol between a game front end and the GL side: the front end describes each frame as
//! plain data ([`Frame`]: cameras, draw lists, HUD) and resource updates as [`Cmd`]s; the
//! [`Backend`] owns the context and draws, with no access to game or ECS state. [`Link`] runs it
//! either inline or on its own thread. [`surfaces`] makes the EGL context on a native window.
//!
//! On its own thread the game and the renderer overlap: while frame N is being submitted to the GPU
//! (and swap waits for it) the main thread already runs the game for frame N+1. At most one frame
//! is in flight.

mod scaled;
mod view;

pub use view::View;

use crate::dynamic::{CanvasDraw, Draw, Dynamic, Env, PackedMesh, ParticleDraw, TexIn};
use crate::renderer::{occlusion_verify, Options, Renderer};
use scaled::ScaledTarget;
use glow::HasContext;
use glutin::context::{NotCurrentContext, NotCurrentGlContext, PossiblyCurrentContext};
use glutin::config::{Api, Config, ConfigTemplateBuilder, GlConfig};
use glutin::context::{ContextApi, ContextAttributesBuilder, Version};
use glutin::display::{Display, DisplayApiPreference, GlDisplay};
use glutin::prelude::*;
use glutin::surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use glam::{Mat4, Vec3};
use p2scene::scene::{PixelFormat, SceneData};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU32;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Fog ending nearer than this (metres) hides what is behind it; `zone_fog` pushes the end past any
/// map (10 km) in zones without fog.
const FOG_HIDES_BELOW: f32 = 5000.0;

/// A texture's data, owned so it can cross to the render thread.
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    /// Mip levels, largest first.
    pub mips: Vec<Vec<u8>>,
    pub repeat: bool,
}

/// What one camera draws.
pub struct CameraFrame {
    pub view_proj: Mat4,
    pub pos: Vec3,
    /// Colour to clear to; `None` keeps the previous camera's picture (depth is always cleared).
    pub clear: Option<[f32; 3]>,
    pub fog: Option<(f32, f32, [f32; 3])>,
    /// The baked world belongs to this camera.
    pub world: bool,
    pub env: Env,
    pub meshes: Vec<Draw>,
    pub particles: Vec<ParticleDraw>,
}

/// Everything needed to draw and present one frame.
pub struct Frame {
    /// Window size in pixels.
    pub size: (u32, u32),
    pub cameras: Vec<CameraFrame>,
    pub hud: Vec<CanvasDraw>,
    /// The size of the canvas the HUD is laid out on.
    pub hud_size: (u32, u32),
    /// Brightness/contrast/gamma: (offset, slope, inverse gamma).
    pub grade: Option<(f32, f32, f32)>,
    /// Read the finished frame back.
    pub capture: bool,
}

pub enum Cmd {
    Mesh(u64, PackedMesh),
    RemoveMesh(u64),
    Texture(u64, Texture),
    RemoveTexture(u64),
    DropWorld,
    LoadWorld(Box<SceneData>, HashSet<usize>),
    Frame(Box<Frame>),
}

#[derive(Default, Clone, Copy)]
pub struct Drawn {
    pub draws: u32,
    pub tris: u64,
    /// Left out as hidden behind the level's walls: (world chunks, meshes).
    pub hidden: (u32, u32),
}

/// The answer to a [`Cmd::Frame`].
pub struct Done {
    pub drawn: Drawn,
    /// Time spent drawing and presenting.
    pub busy: Duration,
    /// (width, height, RGBA rows bottom-up) when the frame asked for a capture.
    pub capture: Option<(u32, u32, Vec<u8>)>,
}

/// The window-system objects, made on the main thread and handed to whichever thread draws.
pub struct Surfaces {
    target: Made,
    pub size: (u32, u32),
    pub vsync: bool,
}

enum Made {
    Egl { display: Display, context: NotCurrentContext, surface: Surface<WindowSurface> },
    Foreign(Box<dyn ForeignGl>),
}

/// A GL ES 3 context and window surface made by someone else (SDL on a bare KMS display), drawn
/// through by the render thread.
pub trait ForeignGl: Send {
    /// Makes the context current on the calling thread.
    fn make_current(&self) -> Result<(), String>;
    fn proc_address(&self, name: &std::ffi::CStr) -> *const std::ffi::c_void;
    fn swap(&self);
    fn set_vsync(&self, on: bool);
}

impl Surfaces {
    /// Surfaces of a context made outside glutin.
    pub fn foreign(gl: Box<dyn ForeignGl>, size: (u32, u32), vsync: bool) -> Surfaces {
        Surfaces { target: Made::Foreign(gl), size, vsync }
    }
}

/// The current context, whoever made it.
enum Target {
    Egl { display: Display, context: PossiblyCurrentContext, surface: Surface<WindowSurface> },
    Foreign(Box<dyn ForeignGl>),
}

impl Target {
    fn proc_address(&self, name: &std::ffi::CStr) -> *const std::ffi::c_void {
        match self {
            Target::Egl { display, .. } => display.get_proc_address(name),
            Target::Foreign(gl) => gl.proc_address(name),
        }
    }
    fn resize(&self, size: (u32, u32)) {
        if let Target::Egl { context, surface, .. } = self {
            surface.resize(context, NonZeroU32::new(size.0.max(1)).unwrap(), NonZeroU32::new(size.1.max(1)).unwrap());
        }
    }
    fn swap(&self) {
        match self {
            Target::Egl { context, surface, .. } => {
                let _ = surface.swap_buffers(context);
            }
            Target::Foreign(gl) => gl.swap(),
        }
    }
}

/// Makes an OpenGL ES 3.0 context and window surface on a native window.
///
/// # Safety
/// The window must outlive the returned [`Surfaces`] and every [`Link`] made from them.
pub unsafe fn surfaces(window: &(impl HasWindowHandle + HasDisplayHandle), size: (u32, u32), vsync: bool) -> Result<Surfaces, String> {
    let raw_display = window.display_handle().map_err(|e| e.to_string())?.as_raw();
    let raw_window = window.window_handle().map_err(|e| e.to_string())?.as_raw();
    // SAFETY: the caller keeps the window alive for as long as the surfaces.
    let display = unsafe { Display::new(raw_display, DisplayApiPreference::Egl) }.map_err(|e| format!("EGL display: {e}"))?;
    // Multisampling is off unless `P2GLES_MSAA=N` (2, 4, ...) asks for a surface with at least N samples: the window's own
    // framebuffer is then antialiased with no change to the drawing code (the tile GPU resolves it on chip). A device without such a
    // configuration keeps the plain one.
    let samples: u8 = std::env::var("P2GLES_MSAA").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    let fewest = |configs: Vec<Config>| configs.into_iter().reduce(|a, b| if b.num_samples() < a.num_samples() { b } else { a });
    let template = |msaa: u8| {
        let b = ConfigTemplateBuilder::new().compatible_with_native_window(raw_window).with_api(Api::GLES3).with_depth_size(24).with_alpha_size(0);
        if msaa > 0 { b.with_multisampling(msaa) } else { b }.build()
    };
    let multisampled = if samples > 0 { unsafe { display.find_configs(template(samples)) }.ok().and_then(|c| fewest(c.collect())).filter(|c| c.num_samples() >= samples) } else { None };
    if samples > 0 {
        eprintln!("p2gles: P2GLES_MSAA={samples}: {}", multisampled.as_ref().map_or("no such EGL configuration, drawing without".to_string(), |c| format!("EGL configuration with {} samples", c.num_samples())));
    }
    let config = match multisampled {
        Some(c) => c,
        None => unsafe { display.find_configs(template(0)) }.map_err(|e| e.to_string())?.reduce(|a, b| if b.num_samples() < a.num_samples() { b } else { a }).ok_or("no EGL config")?,
    };
    let cattrs = ContextAttributesBuilder::new().with_context_api(ContextApi::Gles(Some(Version::new(3, 0)))).build(Some(raw_window));
    let context = unsafe { display.create_context(&config, &cattrs) }.map_err(|e| format!("GLES 3.0 context: {e}"))?;
    let sattrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(raw_window, NonZeroU32::new(size.0.max(1)).unwrap(), NonZeroU32::new(size.1.max(1)).unwrap());
    let surface = unsafe { display.create_window_surface(&config, &sattrs) }.map_err(|e| format!("surface: {e}"))?;
    Ok(Surfaces { target: Made::Egl { display, context, surface }, size, vsync })
}

/// A [`Link`] on its own render thread unless `P2GAME_GLES_THREAD=0` or there is a single core.
pub fn link_from_env(surfaces: Surfaces) -> Result<Link, String> {
    let wanted = std::env::var_os("P2GAME_GLES_THREAD").is_none_or(|v| v != "0");
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    if wanted && cores > 1 { Link::thread(surfaces) } else { Link::inline(surfaces) }
}

pub struct Backend {
    gl: glow::Context,
    target: Target,
    /// The current level's static world.
    renderer: Option<Renderer>,
    /// Everything else, and the cache of GPU meshes and textures.
    dynamic: Dynamic,
    /// Lower-resolution 3D (`P2GAME_GLES_SCALE`).
    scaled: Option<ScaledTarget>,
    size: (u32, u32),
    /// `P2GAME_GLES_PHASES=1`: glFinish after every phase and a per-phase report (diagnostic only).
    phases: Option<Phases>,
    /// `P2GAME_GLES_SKIP=world,dyn,skin,particles,hud`: leaves parts of the frame out (diagnostic only).
    skip: Vec<String>,
    /// `P2GAME_GLES_CENSUS=1`: what the dynamic meshes are made of (diagnostic only).
    census: Option<Census>,
    /// (meshes checked, wrongly culled) under `P2GLES_OCCLUDE_VERIFY`.
    verified: (u64, u64),
    /// Detail that follows the GL thread's frame time (see [`crate::adapt`]).
    adapt: crate::adapt::Controller,
}

/// Dynamic triangles by distance band and skinning, plus the heaviest meshes, over 5 s.
struct Census {
    since: Instant,
    frames: u32,
    /// [skinned][band] -> (draws, tris)
    bands: [[(u64, u64); 5]; 2],
    meshes: HashMap<u64, (u64, u64, bool)>,
    kinds: [u64; 4],
}

impl Census {
    fn new() -> Census {
        Census { since: Instant::now(), frames: 0, bands: [[(0, 0); 5]; 2], meshes: HashMap::new(), kinds: [0; 4] }
    }
    fn add(&mut self, rows: &[(u64, bool, f32, u64)]) {
        for &(mesh, skinned, dist, tris) in rows {
            // The world is in metres (52.5 Unreal units each): bands 0-5, 5-15, 15-30, 30-60, 60+.
            let b = [5.0, 15.0, 30.0, 60.0].iter().filter(|&&e| dist >= e).count();
            let c = &mut self.bands[skinned as usize][b];
            c.0 += 1;
            c.1 += tris;
            let e = self.meshes.entry(mesh).or_insert((0, 0, skinned));
            e.0 += 1;
            e.1 += tris;
        }
    }
    fn frame_done(&mut self) {
        self.frames += 1;
        if self.since.elapsed().as_secs() < 5 {
            return;
        }
        let f = self.frames.max(1) as f64;
        for (name, k) in [("rigid", 0), ("skinned", 1)] {
            let list: Vec<String> = self.bands[k].iter().zip(["<5m", "5-15m", "15-30m", "30-60m", ">60m"]).map(|(c, n)| format!("{n}: {:.1}d {:.1}kt", c.0 as f64 / f, c.1 as f64 / f / 1000.0)).collect();
            println!("gles-census {name}: {}", list.join("  "));
        }
        println!("gles-census draw kinds per frame: skinned {:.1}  blended rigid {:.1}  instanced runs {:.1}  single rigid {:.1}", self.kinds[0] as f64 / f, self.kinds[1] as f64 / f, self.kinds[2] as f64 / f, self.kinds[3] as f64 / f);
        let mut top: Vec<_> = self.meshes.iter().collect();
        top.sort_by_key(|(_, v)| std::cmp::Reverse(v.1));
        let list: Vec<String> = top.iter().take(8).map(|(k, v)| format!("{:x}{} {:.1}d {:.1}kt", **k & 0xffffff, if v.2 { "s" } else { "r" }, v.0 as f64 / f, v.1 as f64 / f / 1000.0)).collect();
        println!("gles-census top: {}", list.join("  "));
        *self = Census::new();
    }
}

/// Accumulated per-phase GPU+driver time (ms) and counts since the last report.
struct Phases {
    since: Instant,
    frames: u32,
    ms: [f64; 6],
    n: [(u64, u64); 6],
}

const PHASE_NAMES: [&str; 6] = ["world", "dyn meshes", "particles", "hud", "grade", "swap"];

impl Phases {
    fn new() -> Phases {
        Phases { since: Instant::now(), frames: 0, ms: [0.0; 6], n: [(0, 0); 6] }
    }
    fn add(&mut self, i: usize, ms: f64, draws: u64, tris: u64) {
        self.ms[i] += ms;
        self.n[i].0 += draws;
        self.n[i].1 += tris;
    }
    fn frame_done(&mut self) {
        self.frames += 1;
        if self.since.elapsed().as_secs() < 5 {
            return;
        }
        let f = self.frames.max(1) as f64;
        let list: Vec<String> = (0..6).map(|i| format!("{} {:.2} ms ({} d, {}k t)", PHASE_NAMES[i], self.ms[i] / f, self.n[i].0 as f64 / f, self.n[i].1 as f64 / f / 1000.0)).collect();
        println!("gles-phases: {}", list.join("  "));
        *self = Phases::new();
    }
}

fn load_gl(target: &Target) -> glow::Context {
    // SAFETY: the loader resolves symbols of the current context.
    unsafe { glow::Context::from_loader_function_cstr(|s| target.proc_address(s)) }
}

impl Backend {
    /// Makes the context current on the calling thread, where it stays.
    fn new(s: Surfaces) -> Result<Backend, String> {
        let target = match s.target {
            Made::Egl { display, context, surface } => {
                let context = context.make_current(&surface).map_err(|e| e.to_string())?;
                let swap = if s.vsync { SwapInterval::Wait(NonZeroU32::new(1).unwrap()) } else { SwapInterval::DontWait };
                if let Err(e) = surface.set_swap_interval(&context, swap) {
                    eprintln!("gles: swap interval: {e}");
                }
                Target::Egl { display, context, surface }
            }
            Made::Foreign(gl) => {
                gl.make_current()?;
                gl.set_vsync(s.vsync);
                Target::Foreign(gl)
            }
        };
        let gl = load_gl(&target);
        let dynamic = Dynamic::new(&gl);
        Ok(Backend { gl, target, renderer: None, dynamic, scaled: ScaledTarget::from_env(), size: s.size, skip: std::env::var("P2GAME_GLES_SKIP").unwrap_or_default().split(',').map(str::to_string).filter(|x| !x.is_empty()).collect(), census: std::env::var_os("P2GAME_GLES_CENSUS").map(|_| Census::new()), phases: std::env::var_os("P2GAME_GLES_PHASES").map(|_| Phases::new()), adapt: Default::default(), verified: (0, 0) })
    }

    fn execute(&mut self, cmd: Cmd) -> Option<Done> {
        match cmd {
            Cmd::Mesh(key, mesh) => self.dynamic.add_packed(&self.gl, key, &mesh),
            Cmd::RemoveMesh(key) => self.dynamic.remove_mesh(&self.gl, key),
            Cmd::Texture(key, t) => {
                let mips = t.mips.iter().map(Vec::as_slice).collect();
                self.dynamic.add_tex(&self.gl, key, &TexIn { width: t.width, height: t.height, format: t.format, mips, repeat: t.repeat });
            }
            Cmd::RemoveTexture(key) => self.dynamic.remove_tex(&self.gl, key),
            Cmd::DropWorld => self.drop_world(),
            Cmd::LoadWorld(data, skip_exports) => self.load_world(&data, skip_exports),
            Cmd::Frame(frame) => return Some(self.present(*frame)),
        }
        None
    }

    fn drop_world(&mut self) {
        if let Some(world) = self.renderer.take() {
            world.destroy();
        }
    }

    /// Bakes a level's static geometry into GL buffers (replaces the previous level's).
    fn load_world(&mut self, data: &SceneData, skip_exports: HashSet<usize>) {
        let dre = self.target.proc_address(c"glDrawRangeElements");
        if !dre.is_null() {
            let _ = crate::renderer::DRAW_RANGE_ELEMENTS.set(dre as usize);
        }
        self.drop_world();
        let t = Instant::now();
        let opts = Options { chunk: 48.0, fog: None, no_cull: false, skip_exports };
        // The renderer owns its own function table for the same context.
        let mut r = Renderer::new(load_gl(&self.target), data, &opts);
        // The bridge clears per camera.
        r.clear = false;
        self.renderer = Some(r);
        println!("gles: world baked in {:.2} s", t.elapsed().as_secs_f32());
    }

    fn present(&mut self, mut frame: Frame) -> Done {
        let start = Instant::now();
        if self.size != frame.size {
            self.target.resize(frame.size);
            self.size = frame.size;
        }
        if self.skip.iter().any(|x| x == "hud") {
            frame.hud.clear();
        }
        let mut drawn = self.draw_cameras(&mut frame.cameras);
        if let Some(c) = &mut self.census {
            c.frame_done();
        }
        // `render_canvas` adds to the counters of the last pass.
        let before = self.dynamic.draws;
        let t = Instant::now();
        self.dynamic.render_canvas(&self.gl, frame.hud_size, &frame.hud);
        drawn.draws += self.dynamic.draws - before;
        let hud_draws = (self.dynamic.draws - before) as u64;
        self.finish_phase(3, t, hud_draws, 0);
        let t = Instant::now();
        if let Some((offset, slope, inv_gamma)) = frame.grade {
            self.dynamic.render_grade(&self.gl, self.size, offset, slope, inv_gamma);
        }
        self.finish_phase(4, t, 0, 0);
        let capture = frame.capture.then(|| self.read_frame());
        let t = Instant::now();
        self.target.swap();
        if let Some(p) = &mut self.phases {
            p.add(5, t.elapsed().as_secs_f64() * 1000.0, 0, 0);
            p.frame_done();
        }
        let busy = start.elapsed();
        self.adapt.update(busy.as_secs_f32() * 1000.0);
        Done { drawn, busy, capture }
    }

    /// Draws every camera's pass in order, at the 3D resolution, leaving the window framebuffer
    /// bound with the whole window as viewport for the HUD.
    fn draw_cameras(&mut self, cameras: &mut [CameraFrame]) -> Drawn {
        let window = self.size;
        let size = match &mut self.scaled {
            Some(target) => target.begin(&self.gl, window),
            None => window,
        };
        let mut drawn = Drawn::default();
        unsafe {
            self.gl.viewport(0, 0, size.0 as i32, size.1 as i32);
        }
        for cam in cameras {
            if !self.skip.is_empty() {
                let has = |k: &str| self.skip.iter().any(|x| x == k);
                if has("dyn") {
                    cam.meshes.clear();
                }
                if has("skin") {
                    for d in cam.meshes.iter_mut() {
                        d.joints = None;
                    }
                }
                if has("particles") {
                    cam.particles.clear();
                }
                // First-person meshes (weapon, arms) or everything else.
                if has("overlay") {
                    cam.meshes.retain(|d| !d.overlay);
                }
                if has("worlddyn") {
                    cam.meshes.retain(|d| d.overlay);
                }
            }
            unsafe {
                self.gl.depth_mask(true);
                // Chunks wholly beyond the fog are not drawn: what shows there must be fog colour.
                let behind_world = cam.fog.filter(|&(_, end, _)| cam.world && end < FOG_HIDES_BELOW).map(|(_, _, color)| color);
                match cam.clear.map(|c| behind_world.unwrap_or(c)) {
                    Some([r, g, b]) => {
                        self.gl.clear_color(r, g, b, 1.0);
                        self.gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
                    }
                    None => self.gl.clear(glow::DEPTH_BUFFER_BIT),
                }
            }
            let skip_world = self.skip.iter().any(|x| x == "world");
            let mut behind_walls = Vec::new();
            if let Some(world) = self.renderer.as_mut().filter(|_| cam.world && !skip_world) {
                if let Some((start, end, color)) = cam.fog {
                    world.fog = (start, end);
                    world.fog_color = color;
                }
                let t = Instant::now();
                world.render(cam.view_proj, cam.pos, size);
                drawn.draws += world.stats.draws;
                drawn.tris += world.stats.tris;
                let (d, tr) = (world.stats.draws as u64, world.stats.tris);
                drawn.hidden.0 += world.stats.hidden;
                // Meshes behind the walls the world was just culled with (the first-person weapon
                // is drawn over everything).
                let dynamic = &self.dynamic;
                cam.meshes.retain(|m| {
                    let hidden = !m.overlay && dynamic.world_bounds(m).is_some_and(|(lo, hi)| world.hidden(lo, hi));
                    if hidden {
                        behind_walls.push(m.clone());
                    }
                    !hidden
                });
                drawn.hidden.1 += behind_walls.len() as u32;
                self.finish_phase(0, t, d, tr);
            }
            if let Some(c) = &mut self.census {
                let rows = self.dynamic.census(&cam.meshes, cam.pos);
                c.add(&rows);
            }
            let t = Instant::now();
            self.dynamic.render(&self.gl, cam.view_proj, cam.pos, &cam.env, &mut cam.meshes);
            if let Some(c) = &mut self.census {
                for k in 0..4 {
                    c.kinds[k] += self.dynamic.kinds[k] as u64;
                }
            }
            let (d1, t1) = (self.dynamic.draws as u64, self.dynamic.tris);
            self.finish_phase(1, t, d1, t1);
            if occlusion_verify() && !behind_walls.is_empty() {
                self.verified.0 += behind_walls.len() as u64;
                self.verified.1 += self.dynamic.verify_hidden(&self.gl, cam.view_proj, cam.pos, &cam.env, &behind_walls);
                let world = self.renderer.as_ref().map(|w| w.verified).unwrap_or_default();
                if self.verified.0 >> 12 != (self.verified.0 - behind_walls.len() as u64) >> 12 {
                    println!("occlude verify: meshes {:?}, world chunks {world:?} (checked, visible)", self.verified);
                }
            }
            let t = Instant::now();
            self.dynamic.render_particles(&self.gl, cam.view_proj, cam.pos, &cam.env, &mut cam.particles);
            let (d2, t2) = (self.dynamic.draws as u64, self.dynamic.tris);
            self.finish_phase(2, t, d2.saturating_sub(d1), t2.saturating_sub(t1));
            drawn.draws += self.dynamic.draws;
            drawn.tris += self.dynamic.tris;
        }
        if let Some(target) = &self.scaled {
            target.finish(&self.gl, window);
        }
        drawn
    }

    /// With `P2GAME_GLES_PHASES`: waits for the GPU and books the time since `t` to phase `i`.
    fn finish_phase(&mut self, i: usize, t: Instant, draws: u64, tris: u64) {
        if self.phases.is_some() {
            unsafe { self.gl.finish() };
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            self.phases.as_mut().unwrap().add(i, ms, draws, tris);
        }
    }

    fn read_frame(&self) -> (u32, u32, Vec<u8>) {
        let (w, h) = self.size;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        unsafe {
            self.gl.finish();
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(0, 0, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
        }
        (w, h, pixels)
    }
}

/// How the main thread reaches the backend.
pub enum Link {
    /// Commands run as they are sent; a frame's answer waits for [`Link::wait`].
    Inline { backend: Box<Backend>, done: Option<Done> },
    Thread { commands: Option<Sender<Cmd>>, done: Receiver<Done>, in_flight: bool, thread: Option<JoinHandle<()>> },
}

impl Link {
    pub fn inline(surfaces: Surfaces) -> Result<Link, String> {
        Ok(Link::Inline { backend: Box::new(Backend::new(surfaces)?), done: None })
    }

    pub fn thread(surfaces: Surfaces) -> Result<Link, String> {
        let (commands, queue) = channel::<Cmd>();
        let (done_tx, done) = channel();
        let (ready_tx, ready) = channel();
        let thread = std::thread::Builder::new()
            .name("p2gles-render".into())
            .spawn(move || {
                let mut backend = match Backend::new(surfaces) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                // Ends when the main thread drops its sender (or stops listening).
                for cmd in queue {
                    if let Some(answer) = backend.execute(cmd)
                        && done_tx.send(answer).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| format!("render thread: {e}"))?;
        ready.recv().map_err(|_| "render thread died while starting".to_string())??;
        Ok(Link::Thread { commands: Some(commands), done, in_flight: false, thread: Some(thread) })
    }

    pub fn threaded(&self) -> bool {
        matches!(self, Link::Thread { .. })
    }

    pub fn send(&mut self, cmd: Cmd) {
        match self {
            Link::Inline { backend, done } => {
                if let Some(answer) = backend.execute(cmd) {
                    *done = Some(answer);
                }
            }
            Link::Thread { commands, in_flight, .. } => {
                *in_flight |= matches!(cmd, Cmd::Frame(_));
                // A dead render thread has already printed its panic.
                commands.as_ref().and_then(|c| c.send(cmd).ok()).expect("the p2gles render thread stopped");
            }
        }
    }

    /// The answer to the last frame sent, waiting for it if it is still being drawn. Must be called
    /// before the next frame is sent.
    pub fn wait(&mut self) -> Option<Done> {
        match self {
            Link::Inline { done, .. } => done.take(),
            Link::Thread { done, in_flight, .. } => std::mem::take(in_flight).then(|| done.recv().expect("the p2gles render thread stopped")),
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // The thread must stop using the window's surface before the window goes away.
        if let Link::Thread { commands, thread, .. } = self {
            drop(commands.take());
            if let Some(t) = thread.take() {
                let _ = t.join();
            }
        }
    }
}

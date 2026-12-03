//! Windowed mode: the level rendered through p2view's scene builder, with every actor's render
//! entities driven by its VM state after each script tick.
//!
//! p2view builds each static mesh actor's transform from the map's saved properties. At load we
//! record, per actor, the VM placement (Location, Rotation, DrawScale * DrawScale3D) that transform
//! corresponds to. Each frame, if script changed the placement, the entity transform becomes
//! `placement(now) * placement(load)^-1 * transform(load)`, so p2view's own mesh conventions stay in
//! one place. `bHidden` maps to Bevy visibility.
//!
//! Controls: hold the right mouse button to look, WASD to move, Q/E down/up, Shift faster,
//! P pauses script ticking, F1 prints stats. `--screenshot FILE` captures after warm-up and exits.

use crate::{Args, open_map};
use bevy::image::{CompressedImageFormatSupport, CompressedImageFormats};
use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::math::{Affine3A, Mat3, Vec3};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::level::World as P2World;
use p2view::{outdoor, scene, spawn};
use std::collections::HashMap;
use std::path::PathBuf;
use uscript::vm::{ObjId, Value};

/// Unreal angle units to radians.
const ROT: f32 = std::f32::consts::TAU / 65536.0;

/// Actor placement in Bevy space (metres, Y up) from Unreal Location / Rotation / scale.
fn placement(loc: [f32; 3], rot: [i32; 3], scale: [f32; 3]) -> Affine3A {
    let (sp, cp) = (rot[0] as f32 * ROT).sin_cos();
    let (sy, cy) = (rot[1] as f32 * ROT).sin_cos();
    let (sr, cr) = (rot[2] as f32 * ROT).sin_cos();
    // Unreal rotation: roll about X, then pitch about Y, then yaw about Z; columns are the
    // actor's forward, right and up axes in world space.
    let fwd = Vec3::new(cp * cy, cp * sy, sp);
    let right = Vec3::new(sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp);
    let up = Vec3::new(-(cr * sp * cy + sr * sy), -(cr * sp * sy - sr * cy), cr * cp);
    let m = Mat3::from_cols(fwd * scale[0], right * scale[1], up * scale[2]);
    // Unreal (X, Y, Z) maps to Bevy (X, Z, Y); the swap is its own inverse.
    let swap = Mat3::from_cols(Vec3::X, Vec3::Z, Vec3::Y);
    Affine3A::from_mat3_translation(swap * m * swap, scene::to_bevy(loc))
}

#[derive(Clone, Copy, PartialEq)]
struct Pose {
    loc: [f32; 3],
    rot: [i32; 3],
    scale: [f32; 3],
    hidden: bool,
}

fn pose(vm: &uscript::vm::Vm, a: ObjId) -> Pose {
    pose_with(vm, a, &PoseSlots::of(vm, a))
}

/// Property slots read by [`pose`], resolved once per actor (an object's class never changes)
/// instead of hashing four property names per actor every frame.
#[derive(Clone, Copy)]
struct PoseSlots([Option<usize>; 6]);

impl PoseSlots {
    fn of(vm: &uscript::vm::Vm, a: ObjId) -> Self {
        let c = &vm.classes[vm.objects[a].class];
        PoseSlots(["DrawScale", "DrawScale3D", "Location", "Rotation", "bHidden", "AttachmentBone"].map(|n| c.slot(n)))
    }
}

fn pose_with(vm: &uscript::vm::Vm, a: ObjId, sl: &PoseSlots) -> Pose {
    let slots = &vm.objects[a].slots;
    let get = |i: usize| sl.0[i].and_then(|s| slots.get(s));
    let s = get(0).map(|v| v.as_float()).unwrap_or(1.0);
    let s3 = match get(1) {
        Some(Value::Vector(v)) => *v,
        _ => [1.0; 3],
    };
    Pose {
        loc: get(2).map(|v| v.as_vec()).unwrap_or_default(),
        rot: get(3).map(|v| v.as_rot()).unwrap_or_default(),
        scale: [s * s3[0], s * s3[1], s * s3[2]],
        hidden: {
            // `ai::render_hidden` with the actor's own step read through cached slots (this runs
            // for every level static mesh actor every frame): hidden if bHidden; only an actor on
            // a bone of its Base needs the Base-chain walk.
            let on_bone = matches!(get(5), Some(Value::Name(n)) if !n.is_empty() && !n.eq_ignore_ascii_case("None"));
            if get(4).is_some_and(|v| v.as_bool()) {
                true
            } else if on_bone {
                p2game::ai::render_hidden(vm, a)
            } else {
                false
            }
        },
    }
}

struct Driven {
    actor: ObjId,
    slots: PoseSlots,
    entities: Vec<(Entity, Option<Affine3A>)>,
    inv_initial: Affine3A,
    last: Option<Pose>,
}

/// The script world plus the actor-to-entity links. Holds `Rc`s, so it lives as a non-send resource.
pub(crate) struct Sim {
    pub(crate) game: Game,
    driven: Vec<Driven>,
    pub(crate) paused: bool,
    pub(crate) frames: u64,
    moved_total: u64,
    rigs: crate::rigs::RigTracker,
    /// Runtime-spawned static mesh actors (see `dynmesh`).
    dynmesh: crate::dynmesh::DynMeshTracker,
    /// Called with the new Game after every level change (for subsystems that register hooks).
    pub(crate) on_travel: Vec<Box<dyn FnMut(&mut Game)>>,
    /// Set after travel so the scene is rebuilt on the next frame.
    reload: bool,
    /// A save load replaced the level this frame: `travel` drops the old level's entities and rigs
    /// (their actor ids are stale) before anything else reads them.
    loaded_save: bool,
    /// Static mesh merge plan of the current level and its export -> actor map, applied once
    /// level-start script (PrepActorsByGroup) has run (see `merge_statics`).
    merge: Option<(p2view::spawn::MergePlan, HashMap<usize, ObjId>)>,
    /// Actors whose meshes were merged, and the script frame at which to verify they stayed put.
    merged: Vec<ObjId>,
    merged_check: u64,
}

impl Sim {
    /// Stops syncing entities whose geometry now lives in merged static buffers.
    pub(crate) fn stop_driving(&mut self, entities: &std::collections::HashSet<Entity>) {
        for d in self.driven.iter_mut() {
            d.entities.retain(|(e, _)| !entities.contains(e));
        }
        self.driven.retain(|d| !d.entities.is_empty());
    }

    pub(crate) fn rig_count(&self) -> usize {
        self.rigs.len()
    }

    pub(crate) fn rigs_failed(&self) -> usize {
        self.rigs.failed
    }

    /// Requests a level change (`Map?Options`), processed at the end of the frame.
    #[allow(dead_code)]
    pub(crate) fn request_travel(&self, url: &str) {
        *self.game.host.pending_travel.borrow_mut() = Some(url.to_string());
    }
}

/// Entities belonging to the current level (despawned on travel).
#[derive(Component)]
struct LevelEntity;

#[derive(Resource)]
struct WinArgs {
    map: String,
    unlit: bool,
    screenshot: Option<PathBuf>,
    /// Frame the N-th rigged NPC with the camera once rigs exist.
    view_npc: Option<usize>,
}

#[derive(Component)]
pub(crate) struct FlyCam {
    pub(crate) yaw: f32,
    pub(crate) pitch: f32,
}

#[derive(Resource, Default)]
struct Frames {
    /// Cumulative game phase counters seen by the slow-frame log (`Game::lap`).
    lap_prev: Vec<f64>,
    n: u32,
    start: Option<std::time::Instant>,
    last_report: f64,
    /// Rendered frames since the last report.
    wall_frames: u64,
    interactive: bool,
    smooth: u32,
    smooth_travel: u32,
    /// Travels requested by `--travel-after`.
    travels: u32,
    /// Frame times (ms) since the last report, for the percentile/hitch line.
    dts: Vec<f32>,
}

pub fn run(cfg: BootConfig, args: Args) {
    let _ = BOOT.set(std::time::Instant::now());
    crate::sampler::register_current("main");
    // The original's red WARNING disclaimer (System\Postal2Splash.bmp) while the engine boots.
    crate::splash::show(&cfg.system_dir);
    let a: Vec<String> = std::env::args().collect();
    let screenshot = a.iter().position(|x| x == "--screenshot").and_then(|i| a.get(i + 1)).map(PathBuf::from);
    let unlit = a.iter().any(|x| x == "--unlit");
    let view_npc = a.iter().position(|x| x == "--view-npc").map(|i| a.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0));
    let url = args.map.clone().unwrap_or_else(|| cfg.startup_map.clone());
    let (map, url_opts) = p2game::boot::split_url(&url);
    let mut options = format!("{url_opts}{}", args.options);
    // Scripted test runs (any automation env or --profile-secs/--screenshot) start on Monday
    // (`SetDay=1`, P2GameInfoSingle's 1-based ForceDayOnStartup) unless a day was given, so
    // benchmarks and screenshots see the same day every time. `P2GAME_TEST_DAY=N` picks another.
    let scripted = ["P2GAME_MUTE", "P2GAME_SHOTS", "P2GAME_EXIT", "P2GAME_EXIT_SECS", "P2GAME_EXEC", "P2GAME_REAL", "P2GAME_PILOT", "P2GAME_DEMO_GOTO"].iter().any(|v| std::env::var_os(v).is_some())
        || a.iter().any(|x| x == "--profile-secs" || x == "--screenshot");
    if scripted && args.map.is_some() && args.game_class.is_none() && p2game::boot::url_option(&options, "Game").is_none() {
        // A bare `--map` picks the map's default game (AWPGameInfo on suburbs-3: the weekend,
        // which has no Monday). Tests play the classic week.
        options.push_str("?Game=GameTypes.GameSinglePlayer");
    }
    if scripted && p2game::boot::url_option(&options, "SetDay").is_none() {
        let day = std::env::var("P2GAME_TEST_DAY").ok().and_then(|s| s.parse::<i32>().ok()).unwrap_or(1);
        options.push_str(&format!("?SetDay={day}"));
    }
    let game_class = args.game_class.clone().or_else(|| p2game::boot::url_option(&options, "Game"));

    // Script world first: if the map cannot boot there is nothing to show.
    let mut world = P2World::new(cfg).unwrap_or_else(|e| panic!("VM init failed: {e}"));
    let pkg = open_map(&world, &map).unwrap_or_else(|| panic!("map {map} not found"));
    p2game::physics::on_prefetch(build_scene_ahead);
    p2game::physics::prefetch(world.library(), pkg.clone());
    let level = world.load_level(pkg);
    println!("{map}: {} actors instantiated ({:.2} s since boot)", level.stats.actors, boot_secs());
    let mut game = Game::new(world, level, game_class.as_deref());
    println!("load: game set up ({:.2} s since boot)", boot_secs());
    game.begin_play(&options);
    game.drain_log(false);
    println!("begin play done: {} live actors, GameInfo {} ({:.2} s since boot)", game.live_actors(), game.game_class, boot_secs());
    // `P2GAME_SCRIPT_PROFILE=1`: time every script function, native and event; the frame report
    // prints the most expensive per frame.
    if std::env::var_os("P2GAME_SCRIPT_PROFILE").is_some() {
        game.world.vm.profile = true;
        game.world.vm.profile_script = true;
    }
    let mut sim = Sim { game, driven: Vec::new(), paused: false, frames: 0, moved_total: 0, rigs: Default::default(), dynmesh: Default::default(), on_travel: Vec::new(), reload: true, loaded_save: false, merge: None, merged: Vec::new(), merged_check: 0 };

    let mut app = App::new();
    let t_plugins = std::time::Instant::now();
    let mut plugins = DefaultPlugins.set(WindowPlugin {
        // Size, window mode and vsync from the saved video settings (settings.rs; env overrides
        // P2GAME_RES=WxH, P2GAME_FULLSCREEN=1, P2GAME_NOVSYNC=1, P2GAME_FPS_LIMIT=N).
        primary_window: Some(crate::settings::initial_window(&mut sim.game.world.vm, "Postal 2 Rust/Bevy".to_string())),
        ..default()
    });
    if std::env::var_os("P2GAME_SAMPLE").is_some() {
        // Profiling: sample Bevy's worker threads too (the render thread mostly waits on them).
        let hook = || -> std::sync::Arc<dyn Fn() + Send + Sync> { std::sync::Arc::new(|| crate::sampler::register_current("workers")) };
        let mut tp = bevy::app::TaskPoolOptions::default();
        tp.compute.on_thread_spawn = Some(hook());
        tp.async_compute.on_thread_spawn = Some(hook());
        tp.io.on_thread_spawn = Some(hook());
        plugins = plugins.set(bevy::app::TaskPoolPlugin { task_pool_options: tp });
    }
    if std::env::var_os("P2VIEW_NO_BINDLESS").is_some() {
        // A/B: per-material bind groups for every material (no texture binding arrays), as before
        // the baked materials went bindless.
        let wgpu = bevy::render::settings::WgpuSettings { disabled_features: Some(bevy::render::settings::WgpuFeatures::TEXTURE_BINDING_ARRAY), ..default() };
        plugins = plugins.set(bevy::render::RenderPlugin { render_creation: wgpu.into(), ..default() });
    }
    if crate::gles::enabled() {
        // p2gles draws the frame: Bevy's renderer is not created at all (no RenderApp).
        let wgpu = bevy::render::settings::WgpuSettings { backends: None, ..default() };
        plugins = plugins.set(bevy::render::RenderPlugin { render_creation: wgpu.into(), ..default() });
        app.add_plugins(crate::gles::GlesPlugin);
        // Plugins nothing in the game uses (the board build runs only with p2gles): their systems
        // still cost the main thread every frame. `P2GAME_BEVY_KEEP=1` keeps them.
        if std::env::var_os("P2GAME_BEVY_KEEP").is_none() {
            plugins = plugins
                .disable::<bevy::world_serialization::WorldSerializationPlugin>()
                .disable::<bevy::scene::ScenePlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::animation::AnimationPlugin>()
                .disable::<bevy::state::app::StatesPlugin>()
                .disable::<bevy::clipboard::ClipboardPlugin>();
            // Menus and the HUD are script canvas, not bevy_ui: no pointer picking needed.
            app.insert_resource(bevy::picking::PickingSettings { is_enabled: false, is_input_enabled: false, is_hover_enabled: false, is_window_picking_enabled: false, ..default() });
        }
    }
    app.add_plugins(plugins);
    if cfg!(feature = "arm-board") {
        app.add_systems(PostUpdate, msaa_off);
    }
    crate::settings::install(&mut sim);
    app.add_plugins(crate::settings::SettingsPlugin);
    app.add_plugins(crate::window_memory::WindowMemoryPlugin);
    println!("load: bevy plugins added in {:.2} s ({:.2} s since boot)", t_plugins.elapsed().as_secs_f32(), boot_secs());
    // HUD, menus, console and player input from script (ui.rs).
    crate::ui::install(&mut app, &mut sim, &args.root);
    crate::weapons::install(&mut sim);
    println!("load: ui/weapons installed ({:.2} s since boot)", boot_secs());
    // Particles, fluids and decals from script (fx_glue.rs): the VM side pushes a snapshot per frame.
    let fxq = p2fx::FxFrameQueue::default();
    p2game::fx_glue::set_frame_queue(fxq.0.clone());
    app.add_plugins((p2fx::FxPlugin, p2fx::FxVmPlugin)).insert_resource(fxq).insert_resource(p2fx::render_vm::FxFirstPersonLayer(Some(crate::weapons::FP_LAYER)));
    app.add_plugins(crate::ui::UiPlugin)
        .add_plugins(crate::debug::DebugOverlayPlugin)
        .add_plugins(crate::devmenu::DevMenuPlugin)
        .add_plugins(crate::cursor::CursorPlugin)
        .add_plugins(crate::cinema_view::CinemaViewPlugin)
        .add_plugins(crate::weapons::WeaponsPlugin)
        .add_plugins(crate::realinput::RealInputPlugin)
        .add_plugins(crate::pilot::PilotPlugin)
        .add_plugins(crate::tour::TourPlugin)
        .add_plugins(outdoor::OutdoorPlugin)
        .add_plugins(p2view::baked::BakedPlugin)
        .insert_resource(ClearColor(Color::srgb(0.55, 0.68, 0.85)))
        .insert_resource(GlobalAmbientLight { color: Color::WHITE, brightness: 900.0, ..default() })
        .insert_resource(WinArgs { map, unlit, screenshot, view_npc })
        .init_resource::<Frames>()
        .init_resource::<p2anim::rig::RigCache>()
        .init_resource::<LevelSnapshot>()
        .insert_non_send(sim)
        .add_systems(Startup, cluster_capacity)
        ;
    // GPU upload budget per frame (Bevy's render asset limiter); unset = no limit.
    if let Some(mb) = std::env::var("P2GAME_UPLOAD_MB").ok().and_then(|s| s.parse::<f64>().ok()).filter(|&m| m > 0.0) {
        app.insert_resource(bevy::render::render_asset::RenderAssetBytesPerFrame::new((mb * 1048576.0) as usize));
    }
    app
        .add_systems(
            Update,
            (
                update_start,
                (load_scene, crate::gles::classify_baked, tag_level_entities, tick_script, travel, merge_statics, crate::gles::bake_world, crate::ui::ui_frame, spawn_rigs, sync_transforms, dyn_meshes, frame_npc, fly_camera, crate::ui::follow_player, crate::cinema_view::apply_cinema_view, cam_override, pose_rigs, crate::ui::hide_own_body).chain(),
                (crate::zone_fog::zone_fog, crate::debug::update_overlay, report, capture, mesh_census, archetype_census, perf_hide, update_end).chain(),
            )
                .chain(),
        )
        ;
    if std::env::var_os("P2GAME_SAMPLE").is_some() {
        if let Some(render) = app.get_sub_app_mut(bevy::render::RenderApp) {
            render.add_systems(
                bevy::render::Render,
                (|_world: &mut World, mut done: Local<bool>| {
                    if !std::mem::replace(&mut *done, true) {
                        crate::sampler::register_current("render");
                    }
                })
                .in_set(bevy::render::RenderSystems::Cleanup),
            );
        }
    }
    if std::env::var_os("P2GAME_RENDER_PROBE").is_some() {
        render_probe(&mut app);
    }
    single_threaded_schedules(&mut app);
    app.run();
    crate::sampler::finish();
    crate::cursor::release_cursor();
    // Close the audio stream while the process is still whole (see `audio::shutdown_device`).
    p2game::audio::shutdown_device();
}

/// `P2GAME_RENDER_PROBE=1`: laps between the render sub-app's system sets; prints a breakdown for
/// every render frame over 50 ms (diagnostics for load/travel stalls).
fn render_probe(app: &mut App) {
    use bevy::render::{Render, RenderSystems as R};
    static LAPS: std::sync::Mutex<Vec<(&'static str, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());
    fn lap(name: &'static str) -> impl FnMut() {
        move || LAPS.lock().unwrap().push((name, std::time::Instant::now()))
    }
    let Some(render) = app.get_sub_app_mut(bevy::render::RenderApp) else { return };
    render.add_systems(bevy::render::ExtractSchedule, lap("extract"));
    render.add_systems(
        Render,
        (
            lap("start").before(R::PrepareAssets),
            lap("prepare_assets").after(R::PrepareAssets).before(R::PrepareMeshes),
            lap("prepare_meshes").after(R::PrepareMeshes).before(R::Specialize),
            lap("specialize").after(R::Specialize).before(R::Queue),
            lap("queue").after(R::Queue).before(R::PhaseSort),
            lap("phase_sort").after(R::PhaseSort).before(R::Prepare),
            lap("prepare").after(R::Prepare).before(R::Render),
            lap("render").after(R::Render).before(R::Cleanup),
            (|| {
                let mut l = LAPS.lock().unwrap();
                let now = std::time::Instant::now();
                if let Some(&(_, t0)) = l.first() {
                    let total = now.duration_since(t0).as_secs_f64() * 1e3;
                    if total > 50.0 {
                        let mut s = String::new();
                        for w in l.windows(2) {
                            s += &format!(" {} {:.1}", w[1].0, w[1].1.duration_since(w[0].1).as_secs_f64() * 1e3);
                        }
                        println!("RENDER PROBE {total:.1} ms:{s} cleanup-lap {:.1}", now.duration_since(l.last().unwrap().1).as_secs_f64() * 1e3);
                    }
                }
                l.clear();
            })
            .in_set(R::Cleanup),
        ),
    );
}

/// Process start of the windowed host, for load-time reports.
static BOOT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
/// Start of the last travel, until its first interactive frame is reported.
static TRAVEL_START: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn boot_secs() -> f32 {
    BOOT.get().map_or(0.0, |t| t.elapsed().as_secs_f32())
}

/// Process memory in MB: (working set, peak working set, private commit). Windows only.
pub(crate) fn process_memory_mb() -> Option<(f64, f64, f64)> {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            page_fault_count: u32,
            peak_working_set: usize,
            working_set: usize,
            quota_peak_paged_pool: usize,
            quota_paged_pool: usize,
            quota_peak_non_paged_pool: usize,
            quota_non_paged_pool: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
        }
        let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Default::default() };
        // SAFETY: plain Win32 call filling a correctly sized PROCESS_MEMORY_COUNTERS.
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) } != 0;
        let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
        ok.then(|| (mb(c.working_set), mb(c.peak_working_set), mb(c.pagefile_usage)))
    }
    #[cfg(not(windows))]
    None
}

/// The level's many point lights overflow Bevy's default GPU clustering buffers, which then grow
/// at runtime ("Resizing the view clustering Z slice list", lighting glitches for a few frames).
/// Start them large enough for POSTAL 2 maps.
/// MSAA off on every camera, for weak GPUs (Mali-G31) (Bevy's default is 4x per camera).
/// Part of the `arm-board` feature. `P2_MSAA=1` keeps Bevy's default.
fn msaa_off(mut commands: Commands, cams: Query<Entity, Added<Camera>>) {
    if std::env::var_os("P2_MSAA").is_some() {
        return;
    }
    for e in &cams {
        commands.entity(e).insert(bevy::render::view::Msaa::Off);
    }
}

fn cluster_capacity(settings: Option<ResMut<bevy::light::cluster::GlobalClusterSettings>>) {
    if let Some(gpu) = settings.and_then(|s| s.into_inner().gpu_clustering.as_mut()) {
        // Only the Z slice list overflowed. The index list is re-uploaded per view every frame
        // at its full capacity, so it stays at Bevy's default.
        gpu.initial_z_slice_list_capacity = gpu.initial_z_slice_list_capacity.max(4096);
    }
}

/// Entities that existed before the current level was spawned (everything newer belongs to it).
#[derive(Resource, Default)]
struct LevelSnapshot {
    before: Option<std::collections::HashSet<Entity>>,
}

/// Marks the entities spawned by the last level load (one frame later, once commands applied).
// Resources are entities in Bevy 0.19: ones created by a level load (GlobalAmbientLight from spawn_lights) must not be tagged, or the next travel despawns them and Bevy panics.
fn tag_level_entities(mut commands: Commands, mut snap: ResMut<LevelSnapshot>, all: Query<Entity, (Without<LevelEntity>, Without<bevy::ecs::resource::IsResource>)>) {
    let Some(before) = snap.before.take() else { return };
    for e in &all {
        if !before.contains(&e) {
            commands.entity(e).insert(LevelEntity);
        }
    }
}

/// Full-screen "Loading..." overlay shown while a travel loads the next level.
#[derive(Component)]
struct LoadingScreen;

/// Handles a travel request from script: despawns the level's entities, boots the new map and
/// schedules a scene rebuild.
#[allow(clippy::too_many_arguments)]
fn travel(
    mut commands: Commands,
    mut sim: NonSendMut<Sim>,
    level: Query<Entity, With<LevelEntity>>,
    vm_rigs: Query<(Entity, &crate::rigs::VmRig)>,
    mut windows: Query<&mut Window>,
    mut pending: Local<Option<(String, String, u8)>>,
    loading: Query<Entity, With<LoadingScreen>>,
) {
    // A save load (in tick_script) already replaced the level: drop the old level's render
    // entities and actor rigs the same way a travel does.
    if sim.loaded_save {
        sim.loaded_save = false;
        drop_level_entities(&mut commands, &level, &vm_rigs);
        sim.driven.clear();
        sim.merge = None;
        sim.rigs.clear();
        sim.reload = true;
        if let Ok(mut w) = windows.single_mut() {
            w.title = "Postal 2 Rust/Bevy".to_string();
        }
    }
    // The level load blocks for a second or more, so first put a loading screen up and let it
    // reach the display (two frames: queued, then presented), then load. `?load=N` save loads
    // are handled elsewhere and go straight through.
    if pending.is_none() {
        let Some((map, opts)) = sim.game.take_travel() else { return };
        let is_level = !map.split('#').next().unwrap_or("").is_empty();
        if is_level {
            // The original keeps the last game frame on screen while LoadMap blocks and draws its
            // level-loading progress bar over it: a thin red bar centred near the bottom
            // (measured at 1600x900: x 568..1032, y 766..772, rgb 181,12,16; `orig_tr_00.png`).
            commands.spawn((
                LoadingScreen,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Percent(35.5),
                    width: Val::Percent(29.0),
                    top: Val::Percent(85.1),
                    height: Val::Percent(0.78),
                    ..default()
                },
                BackgroundColor(Color::srgb_u8(181, 12, 16)),
                GlobalZIndex(i32::MAX - 1),
            ));
        }
        *pending = Some((map, opts, if is_level { 0 } else { 2 }));
    }
    let Some((_, _, waited)) = pending.as_mut() else { return };
    if *waited < 2 {
        *waited += 1;
        return;
    }
    let Some((map, opts, _)) = pending.take() else { return };
    for e in &loading {
        commands.entity(e).despawn();
    }
    println!("travel: {map}{opts}");
    let sim = &mut *sim;
    // `?load=N` (no map): the Load Game menu asks for a save slot, not a level.
    if map.split('#').next().unwrap_or("").is_empty() {
        match p2game::boot::url_option(&opts, "load").and_then(|s| s.trim_end_matches('#').parse::<i32>().ok()) {
            Some(n) => p2game::save::request_load(n),
            None => eprintln!("travel with no map and no ?load: ignored ({opts})"),
        }
        return;
    }
    let t_travel = std::time::Instant::now();
    *TRAVEL_START.lock().unwrap_or_else(|p| p.into_inner()) = Some(t_travel);
    if !sim.game.travel(&map, &opts) {
        eprintln!("travel to {map} failed: map not found");
        return;
    }
    println!("load: travel boot {:.2} s", t_travel.elapsed().as_secs_f32());
    sim.game.drain_log(false);
    drop_level_entities(&mut commands, &level, &vm_rigs);
    sim.driven.clear();
    sim.merge = None;
    sim.rigs.clear();
    sim.reload = true;
    for f in sim.on_travel.iter_mut() {
        f(&mut sim.game);
    }
    println!("load: travel hooks done {:.2} s", t_travel.elapsed().as_secs_f32());
    if let Ok(mut w) = windows.single_mut() {
        w.title = "Postal 2 Rust/Bevy".to_string();
    }
}

/// Despawns the current level's render entities and the actor rigs spawned during it.
fn drop_level_entities(commands: &mut Commands, level: &Query<Entity, With<LevelEntity>>, vm_rigs: &Query<(Entity, &crate::rigs::VmRig)>) {
    for e in level {
        commands.entity(e).despawn();
    }
    // Actor rigs spawned after the level's first frame are not LevelEntity; they hold actor ids of
    // the old level (the object table was truncated, so those ids are now out of range or point at
    // new objects). Drop them with their joints and mesh sections.
    for (e, r) in vm_rigs {
        if level.contains(e) {
            continue;
        }
        for &x in r.joints.iter().chain(&r.sections) {
            if !level.contains(x) {
                if let Ok(mut ec) = commands.get_entity(x) {
                    ec.despawn();
                }
            }
        }
        commands.entity(e).despawn();
    }
}

type SceneAhead = (std::sync::Arc<upkg::Package>, std::thread::JoinHandle<upkg::Result<scene::SceneData>>);

thread_local! {
    /// The scene of the map being loaded, building on a worker (see [`build_scene_ahead`]).
    static SCENE_AHEAD: std::cell::RefCell<Option<SceneAhead>> = const { std::cell::RefCell::new(None) };
}

/// Starts building `map`'s scene on a worker thread while its level (or a save of it) is still being
/// instantiated: the scene depends on the map alone. [`load_scene`] picks it up. With p2gles only
/// (the texture format is known there without asking Bevy's renderer).
fn build_scene_ahead(lib: &std::sync::Arc<upkg::library::Library>, map: &std::sync::Arc<upkg::Package>) {
    if !crate::gles::enabled() {
        return;
    }
    let (lib, map, key) = (lib.clone(), map.clone(), map.clone());
    let worker = std::thread::Builder::new().name("scene-build".into()).stack_size(8 << 20).spawn(move || {
        lib.insert(map.clone());
        scene::build_scene(&lib, &map, &scene::Options { gpu_bc: true, projectors: false })
    });
    if let Ok(worker) = worker {
        SCENE_AHEAD.with(|s| *s.borrow_mut() = Some((key, worker)));
    }
}

/// The scene built ahead, if it is `map`'s. Waits for the worker; a worker that panicked leaves the
/// caller to build (and report) it.
fn take_scene_ahead(map: &std::sync::Arc<upkg::Package>) -> Option<upkg::Result<scene::SceneData>> {
    let (of, worker) = SCENE_AHEAD.with(|s| s.borrow_mut().take())?;
    if !std::sync::Arc::ptr_eq(&of, map) {
        return None;
    }
    worker.join().ok()
}

/// Map export index -> VM actor for the level's actors. After a save load the actors came from the
/// save package: pair them with the map's exports by object name (saved actors keep their names).
fn level_actor_pairs(sim: &Sim, map: &std::sync::Arc<upkg::Package>) -> Vec<(usize, ObjId)> {
    if std::sync::Arc::ptr_eq(map, &sim.game.level.map) {
        return sim.game.level.actors.clone();
    }
    let lm = &sim.game.level.map;
    let by_name: HashMap<String, ObjId> = sim.game.level.actors.iter().map(|&(e, o)| (lm.name(lm.exports[e].name).to_ascii_lowercase(), o)).collect();
    map.exports.iter().enumerate().filter_map(|(i, x)| by_name.get(&map.name(x.name).to_ascii_lowercase()).map(|&o| (i, o))).collect()
}

fn load_scene(
    mut commands: Commands,
    args: Res<WinArgs>,
    mut sim: NonSendMut<Sim>,
    mut snap: ResMut<LevelSnapshot>,
    existing: Query<Entity>,
    bc: Option<Res<CompressedImageFormatSupport>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut gles: Option<NonSendMut<crate::gles::Gles>>,
) {
    if !sim.reload {
        return;
    }
    if gles.is_none() && crate::gles::enabled() {
        return; // wait for the GL context (created in PreUpdate once the window exists)
    }
    sim.reload = false;
    // Before any skin or prop texture is read (the dynamic-mesh baker runs ahead on its own thread): p2gles takes DXT as it is.
    p2anim::rig::set_bc_passthrough(crate::gles::enabled() && std::env::var_os("P2GAME_DYN_BC_OFF").is_none());
    // The same for the HUD's textures (the direct route only; the Bevy canvas plugin wants RGBA8).
    p2canvas::batch::set_bc_passthrough(crate::gles::hud::direct() && std::env::var_os("P2GAME_HUD_BC_OFF").is_none());
    snap.before = Some(existing.iter().collect());
    let gpu_bc = bc.as_ref().is_some_and(|s| s.0.contains(CompressedImageFormats::BC));
    println!("render: gpu_bc {gpu_bc}");
    let lib = sim.game.host.lib.clone();
    // After a save load the level package is the save (its actors), but the geometry, terrain and
    // lightmaps are the original map's: the host's map package (the save loader picks it from the
    // save's level URL, as it does for the nav graph).
    let map = sim.game.host.map.borrow().clone().unwrap_or_else(|| sim.game.level.map.clone());
    let from_save = !std::sync::Arc::ptr_eq(&map, &sim.game.level.map);
    lib.insert(map.clone());
    let t0 = std::time::Instant::now();
    // Pickup lighting first, and their vertex-light bake on a worker while the scene builds (see
    // DynMeshTracker::start_bake_ahead; the first frame waits for it, nothing visible changes).
    let level_actors: Vec<(usize, ObjId)> = level_actor_pairs(&sim, &map);
    {
        let sim = &mut *sim;
        sim.dynmesh.set_lighting(crate::dynmesh::ActorLighting::new(&map, &level_actors));
        sim.dynmesh.start_bake_ahead(&lib, &sim.game.world.vm, &map, &level_actors, sim.game.player_controller);
    }
    let use_gles = crate::gles::enabled();
    // p2gles uploads DXT as is (no BC support query: its GL extension check decides).
    let built = use_gles.then(|| take_scene_ahead(&map)).flatten();
    let mut data = built.unwrap_or_else(|| scene::build_scene(&lib, &map, &scene::Options { gpu_bc: gpu_bc || use_gles, projectors: false })).unwrap_or_else(|e| panic!("scene: {e}"));
    let t_build = t0.elapsed().as_secs_f32();
    if let Some(g) = gles.as_mut() {
        g.drop_world();
    }
    // With p2gles the statics are baked: nothing to merge.
    let merge = std::env::var_os("P2GAME_NO_MERGE").is_none() && !use_gles;
    // The p2gles bake runs later (`bake_world`) and needs the terrain, which spawning takes away.
    let terrain = use_gles.then(|| data.terrain.clone());
    let gl_before: Option<std::collections::HashSet<Entity>> = use_gles.then(|| snap.before.clone().unwrap_or_default().into_iter().collect());
    let mut spawned = spawn::spawn_scene_with(&mut commands, &mut data, spawn::SpawnOptions { unlit: args.unlit, baked: true, merge }, &mut images, &mut meshes, &mut materials);
    println!("load: scene built in {t_build:.2} s, spawned in {:.2} s ({:.2} s since boot)", t0.elapsed().as_secs_f32() - t_build, boot_secs());

    // Link render entities to VM actors by map export index. spawn_scene_with spawns one entity per
    // instance in instance order, so an actor's instances and entities pair up in order.
    // After a save load the actors came from the save package: pair them with the map's exports
    // by object name (saved actors keep their map names). (`level_actors` is computed above.)
    let by_export: HashMap<usize, ObjId> = level_actors.iter().map(|&(e, o)| (e, o)).collect();
    let mut inst_by_export: HashMap<usize, Vec<Mat4>> = HashMap::new();
    for i in &data.instances {
        inst_by_export.entry(i.export).or_default().push(i.transform);
    }
    let mut driven = Vec::new();
    let link = |export: usize, ents: &[Entity], driven: &mut Vec<Driven>| {
        let Some(&actor) = by_export.get(&export) else { return };
        let vm = &sim.game.world.vm;
        let p = pose(vm, actor);
        let initial = placement(p.loc, p.rot, p.scale);
        let mats = inst_by_export.get(&export).cloned().unwrap_or_default();
        // Dynamic meshes spawn at their map placement. On load, use it as the reference for
        // the first sync so the saved transform lines up with the collider.
        let map_initial = mats.first().filter(|m| {
            from_save && m.determinant() != 0.0 && !vm.get_prop(actor, "bStatic").is_some_and(Value::as_bool)
        });
        let inv_initial = map_initial.map_or(initial, |m| Affine3A::from_mat4(*m)).inverse();
        let last = map_initial.is_none().then_some(p);
        // Static mesh instances carry their transform; for other entities (movers) the spawned
        // Transform is captured on the first sync.
        let mut it = mats.into_iter();
        let tfs = ents.iter().map(|&e| (e, it.next().map(Affine3A::from_mat4))).collect();
        driven.push(Driven { actor, slots: PoseSlots::of(vm, actor), entities: tfs, inv_initial, last });
    };
    for (export, ents) in &spawned.actors {
        link(*export, ents, &mut driven);
    }
    let static_groups = driven.len();
    // After a save load, map actors without a saved counterpart were destroyed before the save
    // (PrepActorsByGroup removed other days' and holidays' meshes: vote signs on Monday, holiday
    // decorations). p2view draws the original map, so drop their entities (despawn: zone culling
    // rewrites Visibility every frame).
    let mut gone = 0;
    if from_save {
        for (export, ents) in &spawned.actors {
            if !by_export.contains_key(export) {
                gone += 1;
                if std::env::var_os("P2GAME_SAVE_GONE_TRACE").is_some() {
                    println!("save gone: {}", map.name(map.exports[*export].name));
                }
                for &e in ents {
                    commands.entity(e).despawn();
                }
            }
        }
    }
    for (m, ents) in &spawned.movers {
        link(m.export, ents, &mut driven);
    }
    println!(
        "render: {} actor entity groups linked to VM actors ({static_groups} static mesh actors, {} movers; {} static mesh instances; {gone} map actors absent from the save hidden)",
        driven.len(),
        driven.len() - static_groups,
        data.instances.len()
    );
    // Actors already hidden at load (bHidden) start hidden: sync only reacts to changes.
    for d in driven.iter().filter(|d| d.last.is_some_and(|p| p.hidden)) {
        for (e, _) in &d.entities {
            commands.entity(*e).insert((Visibility::Hidden, p2view::zones::ActorHidden));
        }
    }
    sim.driven = driven;
    // Movers are driven every frame, so they never merge.
    let mover_exports: std::collections::HashSet<usize> = spawned.movers.iter().map(|(m, _)| m.export).collect();
    sim.merge = spawned.merge.take().map(|mut p| {
        p.candidates.retain(|c| !mover_exports.contains(&c.export) && by_export.contains_key(&c.export));
        (p, by_export.clone())
    });
    let mut rendered: std::collections::HashSet<ObjId> = spawned.actors.keys().chain(spawned.movers.iter().map(|(m, _)| &m.export)).filter_map(|e| by_export.get(e).copied()).collect();
    // Every actor the map saved a StaticMesh for is drawn by p2view (main world, sky zone or
    // terrain decoration); only class-default static meshes are left to dynmesh.
    for (e, o) in &level_actors {
        if upkg::begin_object(&map, *e).ok().is_some_and(|(_, p)| p.object("StaticMesh").is_some()) {
            rendered.insert(*o);
        }
    }
    let mut dm = std::mem::take(&mut sim.dynmesh);
    dm.level_loaded(&sim.game.world.vm, &rendered, sim.game.player_controller);
    println!("render: {} level actors with class-default static meshes drawn at runtime", dm.level_extra_count());
    if std::env::var_os("P2GAME_DYN_TRACE").is_some() {
        for (e, o) in &level_actors {
            let vm = &sim.game.world.vm;
            if map.name(map.exports[*e].name).to_ascii_lowercase().contains("shovel") {
                println!("DYN {} draw {:?} mesh {:?} hidden {:?} rendered {} loc {:?} rot {:?} scale {:?} phys {:?}", map.name(map.exports[*e].name), vm.get_prop(*o, "DrawType"), vm.get_prop(*o, "StaticMesh"), vm.get_prop(*o, "bHidden"), rendered.contains(o), vm.actor_loc(*o), vm.actor_rot(*o), vm.get_prop(*o, "DrawScale"), vm.get_prop(*o, "Physics"));
            }
        }
    }
    sim.dynmesh = dm;

    let (fog_color, fog_falloff) = spawned.fog.unwrap_or((Color::srgb(0.55, 0.68, 0.85), FogFalloff::Linear { start: 250.0, end: 1400.0 }));
    let (pos, dir) = if data.spawn_found { data.spawn } else { (Vec3::new(0.0, 10.0, 0.0), Vec3::X) };
    let yaw = (-dir.z).atan2(dir.x);
    commands.spawn((
        Camera3d::default(),
        Projection::Perspective(PerspectiveProjection { fov: 75f32.to_radians(), far: 1500.0, ..default() }),
        DistanceFog { color: fog_color, falloff: fog_falloff, ..default() },
        Transform::from_translation(pos + Vec3::Y * 1.2).with_rotation(cam_rot(yaw, 0.0)),
        FlyCam { yaw, pitch: 0.0 },
    ));
    if let (Some(terrain), Some(before)) = (terrain, gl_before) {
        data.terrain = terrain;
        let movers = spawned.movers.iter().map(|(m, _)| m.export).collect();
        crate::gles::queue_bake(&mut commands, crate::gles::LevelBake { data, before, actors: std::mem::take(&mut spawned.actors), by_export, movers });
    }
}

fn tick_script(time: Res<Time>, keys: Res<ButtonInput<KeyCode>>, ui: Res<crate::ui::UiInput>, mut sim: NonSendMut<Sim>) {
    // Debug pause (P), only for free-camera viewing: with a player, P is a game key (and typing
    // "packnheat" in the console must not freeze the world).
    if keys.just_pressed(KeyCode::KeyP) && !ui.captured && sim.game.player_controller.is_none() {
        sim.paused = !sim.paused;
        println!("script ticking {}", if sim.paused { "paused" } else { "resumed" });
    }
    if sim.paused {
        return;
    }
    // The engine sends TravelPostAccept at login, before the level's first tick; our window
    // front end sends it from its first frame. Hold the world until then, so level-start script
    // (AW intro cinematics unpossessing the player) runs after the day-start setup (#54).
    if !p2game::frontend::travel_accepted(sim.game.level_serial, sim.game.player_controller) {
        return;
    }
    // Clamp long frames (asset upload stalls) the way the engine caps its tick delta.
    let dt = time.delta_secs().clamp(0.0, 0.2);
    let t_tick = std::time::Instant::now();
    sim.game.tick(dt);
    if let Some(lim) = std::env::var("P2GAME_SPIKES").ok().and_then(|s| s.parse::<f64>().ok()) {
        let ms = t_tick.elapsed().as_secs_f64() * 1000.0;
        if ms > lim {
            println!("SPIKE world tick {ms:.1} ms");
        }
    }
    sim.game.drain_log(false);
    // `P2GAME_AUTOLOAD=N`: loads save slot N at script frame 40 (measure the view of a player's save on the board without the menu).
    if sim.frames == 40 {
        if let Some(n) = std::env::var("P2GAME_AUTOLOAD").ok().and_then(|s| s.trim().parse::<i32>().ok()) {
            p2game::save::request_load(n);
        }
    }
    // SaveGame / LoadGame console commands (a load replaces the level: rebuild the scene).
    let t_save = std::time::Instant::now();
    for l in p2game::save::process_requests(&mut sim.game) {
        println!("{l} ({:.0} ms)", t_save.elapsed().as_secs_f64() * 1000.0);
        if l.starts_with("LoadGame") && !l.contains("failed") {
            sim.loaded_save = true;
        }
    }
    sim.frames += 1;
}

/// Merges the level's static mesh actors that script can no longer change into shared meshes
/// (thousands of separate draws made town render-thread bound). Runs once per level, after
/// level-start script: P2GameInfoSingle's startup state runs PrepActorsByGroup, which may still
/// destroy grouped static meshes (other days, holidays). Merged actors must be bStatic (script
/// cannot move or destroy them later), visible and alive; their entities stop being driven.
/// `P2GAME_NO_MERGE` turns this off.
fn merge_statics(mut commands: Commands, mut sim: NonSendMut<Sim>, mut meshes: ResMut<Assets<Mesh>>, materials: Res<Assets<StandardMaterial>>) {
    // Script frame 2: the GameInfo's startup state code (PrepActorsByGroup) runs on the first tick.
    if sim.merge.is_none() || sim.frames < 2 {
        return;
    }
    let _t = SysTimer::new("merge");
    let sim = &mut *sim;
    let Some((plan, by_export)) = sim.merge.take() else { return };
    let vm = &sim.game.world.vm;
    let pb = |o: ObjId, n: &str| vm.get_prop(o, n).is_some_and(|v| v.as_bool());
    let keep = |e: usize| by_export.get(&e).is_some_and(|&o| !vm.objects[o].deleted && pb(o, "bStatic") && !pb(o, "bHidden"));
    let t0 = std::time::Instant::now();
    let candidates = plan.candidates.len();
    let merged_actors: std::collections::HashSet<ObjId> = plan.candidates.iter().filter(|c| keep(c.export)).filter_map(|c| by_export.get(&c.export).copied()).collect();
    let (gone, spawned) = plan.apply(keep, &mut commands, &mut meshes, &materials);
    // Merged meshes belong to the level (despawned on travel).
    for &e in &spawned {
        commands.entity(e).insert(LevelEntity);
    }
    let gone: std::collections::HashSet<Entity> = gone.into_iter().collect();
    for d in sim.driven.iter_mut() {
        d.entities.retain(|(e, _)| !gone.contains(e));
    }
    sim.driven.retain(|d| !d.entities.is_empty());
    sim.merged = by_export.values().copied().filter(|&o| merged_actors.contains(&o)).collect();
    sim.merged_check = sim.frames + 300;
    println!("render: merged {} of {candidates} candidate static mesh sections into {} meshes in {:.0} ms ({} driven actor groups left)", gone.len(), spawned.len(), t0.elapsed().as_secs_f64() * 1000.0, sim.driven.len());
}

/// `P2GAME_HIDE=skinned,level,other`: perf attribution, hides those mesh categories every frame
/// (skinned = animated rigs, level = map geometry spawned at load, other = everything else:
/// runtime static meshes, effects, attachments).
fn perf_hide(mut q: Query<(&mut Visibility, Has<bevy::mesh::skinning::SkinnedMesh>, Has<LevelEntity>), With<Mesh3d>>, mut what: Local<Option<(bool, bool, bool)>>) {
    let (s, l, o) = *what.get_or_insert_with(|| {
        let v = std::env::var("P2GAME_HIDE").unwrap_or_default();
        (v.contains("skinned"), v.contains("level"), v.contains("other"))
    });
    if !(s || l || o) {
        return;
    }
    for (mut vis, sk, lv) in &mut q {
        let hide = if sk { s } else if lv { l } else { o };
        if hide && *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
    }
}

/// `P2GAME_MESH_CENSUS=1`: every 5 s, the largest archetypes (what Bevy's per-frame transform and
/// visibility systems iterate) with their component names.
fn archetype_census(world: &World, time: Res<Time>, mut last: Local<f32>) {
    if std::env::var_os("P2GAME_MESH_CENSUS").is_none() || time.elapsed_secs() - *last < 5.0 {
        return;
    }
    *last = time.elapsed_secs();
    // Release builds have no component names: match the ids of the types that matter here.
    macro_rules! known {
        ($($t:ty),* $(,)?) => { [$((world.component_id::<$t>(), stringify!($t))),*] };
    }
    use bevy::camera::visibility::*;
    let known = known!(Transform, GlobalTransform, bevy::transform::components::TransformTreeChanged, ChildOf, Children, Visibility, InheritedVisibility, ViewVisibility, VisibilityClass, Mesh3d, Mesh2d, bevy::camera::primitives::Aabb, NoFrustumCulling, RenderLayers, VisibilityRange, bevy::mesh::skinning::SkinnedMesh, Name, LevelEntity, crate::rigs::VmRig, p2view::zones::ZoneTag, Node, Camera, bevy::light::PointLight, bevy::light::SpotLight);
    let short = |ids: &[bevy::ecs::component::ComponentId]| {
        let mut names: Vec<String> = known.iter().filter(|(id, _)| id.is_some_and(|id| ids.contains(&id))).map(|(_, n)| n.rsplit("::").next().unwrap_or(n).to_string()).collect();
        let other = ids.len() - names.len();
        if other > 0 {
            names.push(format!("+{other}"));
        }
        names
    };
    let mut list: Vec<_> = world.archetypes().iter().filter(|a| !a.is_empty()).map(|a| (a.len(), short(a.components()))).collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.0));
    let total: u32 = list.iter().map(|a| a.0).sum();
    println!("archetype census: {total} entities in {} archetypes", list.len());
    for (n, names) in list.iter().take(20) {
        println!("archetype census: {n:6} [{}]", names.join(", "));
    }
}

/// `P2GAME_MESH_CENSUS=1`: every 5 s, counts the mesh entities visible to some camera, by kind.
#[allow(clippy::type_complexity)]
fn mesh_census(
    time: Res<Time>,
    mut last: Local<f32>,
    q: Query<(&ViewVisibility, Has<p2view::zones::ZoneTag>, Has<bevy::mesh::skinning::SkinnedMesh>, Has<bevy::camera::visibility::VisibilityRange>, Has<LevelEntity>, Option<&bevy::camera::visibility::RenderLayers>), With<Mesh3d>>,
    mats: Query<(&ViewVisibility, &Mesh3d, Option<&MeshMaterial3d<StandardMaterial>>, Option<&MeshMaterial3d<p2view::baked::BakedMaterial>>, Has<bevy::mesh::skinning::SkinnedMesh>)>,
    aabbs: Query<(&ViewVisibility, Has<bevy::camera::primitives::Aabb>, Has<bevy::camera::visibility::NoFrustumCulling>), With<Mesh3d>>,
    cams: Query<(&Camera, Option<&bevy::camera::visibility::RenderLayers>, &Projection)>,
) {
    if std::env::var_os("P2GAME_MESH_CENSUS").is_none() || time.elapsed_secs() - *last < 5.0 {
        return;
    }
    *last = time.elapsed_secs();
    let (mut no_aabb, mut no_aabb_vis, mut nfc) = (0, 0, 0);
    for (v, a, n) in &aabbs {
        no_aabb += (!a) as u32;
        no_aabb_vis += (!a && v.get()) as u32;
        nfc += n as u32;
    }
    println!("mesh census: without Aabb {no_aabb} (visible {no_aabb_vis}), NoFrustumCulling {nfc}");
    for (c, l, p) in &cams {
        let far = if let Projection::Perspective(p) = p { p.far } else { 0.0 };
        println!("mesh census: camera order {} active {} layers {:?} far {far}", c.order, c.is_active, l);
    }
    let (mut total, mut vis, mut skinned, mut ranged, mut zoned, mut level, mut layered, mut other) = (0, 0, 0, 0, 0, 0, 0, 0);
    for (v, z, s, r, l, layers) in &q {
        total += 1;
        if !v.get() {
            continue;
        }
        vis += 1;
        if s {
            skinned += 1;
        } else if r {
            ranged += 1;
        } else if layers.is_some() {
            layered += 1;
        } else if z {
            zoned += 1;
        } else if l {
            level += 1;
        } else {
            other += 1;
        }
    }
    println!("mesh census: {total} mesh entities, {vis} visible: skinned {skinned} ranged(deco/cull) {ranged} layered(sky/fp) {layered} zoned {zoned} level {level} other {other}");
    // Distinct materials / (mesh, material) pairs among visible meshes: what batching can merge.
    let (mut sm, mut bm, mut pairs, mut skin_m) = (std::collections::HashSet::new(), std::collections::HashSet::new(), std::collections::HashSet::new(), std::collections::HashSet::new());
    for (v, m, s, b, sk) in &mats {
        if !v.get() {
            continue;
        }
        let key = s.map(|x| format!("s{:?}", x.0.id())).or_else(|| b.map(|x| format!("b{:?}", x.0.id()))).unwrap_or_default();
        if let Some(x) = s {
            sm.insert(x.0.id());
        }
        if let Some(x) = b {
            bm.insert(x.0.id());
        }
        if sk {
            skin_m.insert(key.clone());
        }
        pairs.insert((m.0.id(), key));
    }
    println!("mesh census: visible materials: standard {} baked {} (skinned {}); distinct mesh+material pairs {}", sm.len(), bm.len(), skin_m.len(), pairs.len());
}

fn sync_transforms(mut commands: Commands, mut sim: NonSendMut<Sim>, mut q: Query<(&mut Transform, &mut Visibility)>) {
    let _t = SysTimer::new("sync");
    let sim = &mut *sim;
    // Merged actors are no longer driven: report any that script changed after all (should be none).
    if sim.merged_check != 0 && sim.frames >= sim.merged_check {
        sim.merged_check = 0;
        let vm = &sim.game.world.vm;
        let bad: Vec<String> = sim.merged.iter().filter(|&&o| vm.objects[o].deleted || vm.get_prop(o, "bHidden").is_some_and(|v| v.as_bool())).map(|&o| vm.object_name(o)).collect();
        println!("render: merge check: {} of {} merged actors later destroyed or hidden {:?}", bad.len(), sim.merged.len(), &bad[..bad.len().min(10)]);
    }
    let vm = &sim.game.world.vm;
    let mut moved = 0;
    // Destroyed actors (PrepActorsByGroup: other days' vote signs, inactive holidays' kissing
    // booth and leprechaun props; anything script destroys later) lose their entities for good.
    // Hiding them was not enough: zone culling rewrites Visibility whenever the camera changes
    // zone and brought them back.
    sim.driven.retain(|d| {
        if !vm.objects[d.actor].deleted {
            return true;
        }
        for (e, _) in &d.entities {
            if let Ok(mut ec) = commands.get_entity(*e) {
                ec.despawn();
            }
        }
        false
    });
    for d in sim.driven.iter_mut() {
        let now = pose_with(vm, d.actor, &d.slots);
        if Some(now) == d.last {
            continue;
        }
        let delta = placement(now.loc, now.rot, now.scale) * d.inv_initial;
        let hide_changed = d.last.is_none_or(|p| now.hidden != p.hidden);
        for (e, base) in d.entities.iter_mut() {
            if let Ok((mut tf, mut vis)) = q.get_mut(*e) {
                let b = *base.get_or_insert_with(|| Affine3A::from_mat4(tf.to_matrix()));
                *tf = Transform::from_matrix(Mat4::from(delta * b));
                if hide_changed {
                    // The marker keeps zone culling from showing a script-hidden actor again.
                    if now.hidden {
                        *vis = Visibility::Hidden;
                        commands.entity(*e).insert(p2view::zones::ActorHidden);
                    } else {
                        *vis = Visibility::Inherited;
                        commands.entity(*e).remove::<p2view::zones::ActorHidden>();
                    }
                }
            }
        }
        d.last = Some(now);
        moved += 1;
    }
    sim.moved_total += moved;
}

/// Renders static mesh actors that script spawned at runtime (see `dynmesh`).
fn dyn_meshes(
    mut commands: Commands,
    mut sim: NonSendMut<Sim>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut q: Query<(&mut Transform, &mut Visibility)>,
) {
    let _t = SysTimer::new("dyn_meshes");
    let sim = &mut *sim;
    let lib = sim.game.host.lib.clone();
    crate::dynmesh::update(&mut commands, &lib, &sim.game.world.vm, sim.game.player_controller, &mut sim.dynmesh, &mut meshes, &mut materials, &mut images, &mut q);
}

/// Creates rigs for skeletal actors that appeared since the last frame (map pawns at load,
/// then anything script spawns).
#[allow(clippy::too_many_arguments)]
fn spawn_rigs(
    mut commands: Commands,
    mut sim: NonSendMut<Sim>,
    mut cache: ResMut<p2anim::rig::RigCache>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    existing: Query<&crate::rigs::VmRig>,
) {
    let _t = SysTimer::new("spawn_rigs");
    let sim = &mut *sim;
    let mut assets = crate::rigs::rig_assets(&mut meshes, &mut materials, &mut images, &mut bindposes);
    let host = sim.game.host.clone();
    let n = crate::rigs::spawn_new_rigs(&mut commands, &host, &sim.game.world.vm, &existing, &mut sim.rigs, &mut cache, &mut assets);
    if n > 0 && sim.frames < 3 {
        println!("rigs: {n} skeletal actors spawned ({} total, {} failed) in {:.0} ms", sim.rigs.len(), sim.rigs.failed, _t.1.elapsed().as_secs_f64() * 1000.0);
    }
}

/// `--view-npc N`: once rigs exist, puts the free camera in front of an NPC, looking at it.
fn frame_npc(args: Res<WinArgs>, sim: NonSend<Sim>, mut done: Local<bool>, mut cam: Query<(&mut Transform, &mut FlyCam)>) {
    let Some(n) = args.view_npc else { return };
    if *done || sim.rigs.is_empty() {
        return;
    }
    let Some((loc, rot)) = crate::rigs::pick_npc(&sim.game.world.vm, &sim.rigs, n) else { return };
    let Ok((mut tf, mut fc)) = cam.single_mut() else { return };
    *done = true;
    let yaw = rot[1] as f32 * std::f32::consts::TAU / 65536.0;
    // 160 units in front of the pawn along its facing, at eye height, looking back at it.
    let eye = [loc[0] + yaw.cos() * 160.0, loc[1] + yaw.sin() * 160.0, loc[2] + 20.0];
    let target = p2view::scene::to_bevy(loc);
    tf.translation = p2view::scene::to_bevy(eye);
    let d = (target - tf.translation).normalize_or_zero();
    fc.yaw = (-d.z).atan2(d.x);
    fc.pitch = d.y.asin();
    tf.rotation = cam_rot(fc.yaw, fc.pitch);
    println!("camera framing NPC #{n} at ({:.0},{:.0},{:.0})", loc[0], loc[1], loc[2]);
}

#[allow(clippy::type_complexity)]
fn pose_rigs(
    sim: NonSend<Sim>,
    rigs: Query<&crate::rigs::VmRig>,
    mut tfs: ParamSet<(Query<&mut Transform, Without<crate::rigs::VmRig>>, Query<(&Transform, &Projection, &Camera, Option<&bevy::camera::visibility::RenderLayers>, Option<&DistanceFog>), With<Camera3d>>)>,
    mut vis: Query<&mut Visibility, Without<crate::rigs::VmRig>>,
    mut poses: Query<&mut crate::rigs::JointPose>,
    mut meshes: Query<&mut Mesh3d, Without<crate::rigs::VmRig>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    let _t = SysTimer::new("pose_rigs");
    // Bevy copies the window's shape into the projections after Update: on a level's first frame
    // (or just after a resize) theirs can still be narrower than what gets drawn.
    let window_aspect = windows.single().map_or(0.0, |w| w.width() / w.height().max(1.0));
    // p2gles draws only what the cameras see, so only that needs posing (this runs after the
    // cameras have moved). `P2GAME_NO_POSE_CULL=1` poses everything.
    let culling = crate::gles::enabled() && std::env::var_os("P2GAME_NO_POSE_CULL").is_none();
    let views: Option<Vec<crate::gles::View>> = culling.then(|| {
        tfs.p1()
            .iter()
            // Rigs live on the default layer.
            .filter(|(_, _, camera, layers, _)| camera.is_active && layers.is_none_or(|l| l.intersects(&bevy::camera::visibility::RenderLayers::layer(0))))
            .filter_map(|(transform, projection, _, _, fog)| {
                let Projection::Perspective(p) = projection else { return None };
                let p = PerspectiveProjection { aspect_ratio: p.aspect_ratio.max(window_aspect), ..p.clone() };
                // Camera entities are roots: their Transform is already this frame's placement.
                Some(crate::gles::View::new(crate::gles::projection(&p, transform.to_matrix()), transform.translation, crate::gles::fog_end(fog)))
            })
            .collect()
    });
    crate::rigs::pose_rigs(&sim.game.host, &sim.game.world.vm, views.as_deref().filter(|v| !v.is_empty()), &rigs, &mut tfs.p0(), &mut poses, &mut vis, &mut meshes);
}

thread_local! {
    /// Milliseconds spent per p2game Bevy system since the last report.
    static SYS_TIMES: std::cell::RefCell<Vec<(&'static str, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The same per system since the previous frame's slow-frame check (`hitch:` lines).
    static SYS_LAP: std::cell::RefCell<Vec<(&'static str, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// `P2GAME_SCRIPT_PROFILE`: the script functions, natives and events that cost the most per frame
/// since the last report, then starts over.
fn script_profile_report(vm: &mut uscript::vm::Vm, frames: f64) {
    if !vm.profile_script {
        return;
    }
    let mut funcs: Vec<_> = vm.profile_funcs.values().map(|(fi, n, total, own)| (format!("{}.{}", fi.owner, fi.name), *n, *total, *own)).collect();
    funcs.sort_by(|a, b| b.3.total_cmp(&a.3));
    println!("script profile (ms per frame): own / total / calls per frame, by own time");
    for (name, n, total, own) in funcs.iter().take(30) {
        println!("  {:7.3} {:7.3} {:8.1}  {name}", own * 1000.0 / frames, total * 1000.0 / frames, *n as f64 / frames);
    }
    funcs.sort_by(|a, b| b.2.total_cmp(&a.2));
    println!("script profile: by total time");
    for (name, n, total, own) in funcs.iter().take(25) {
        println!("  {:7.3} {:7.3} {:8.1}  {name}", own * 1000.0 / frames, total * 1000.0 / frames, *n as f64 / frames);
    }
    for (title, m) in [("natives", &vm.profile_natives), ("events", &vm.profile_events)] {
        let mut v: Vec<_> = m.iter().collect();
        v.sort_by(|a, b| b.1 .1.total_cmp(&a.1 .1));
        println!("script profile: {title} (ms per frame, calls per frame)");
        for (k, (n, t)) in v.iter().take(20) {
            println!("  {:7.3} {:8.1}  {k}", t * 1000.0 / frames, *n as f64 / frames);
        }
    }
    vm.profile_funcs.clear();
    vm.profile_natives.clear();
    vm.profile_events.clear();
}

/// Runs main schedules on Bevy's single-threaded executor: `P2GAME_SINGLE_THREADED=First,PreUpdate,...`,
/// `all` or `none`; with p2gles the default is `all`. On the board's four small cores the
/// multi-threaded executor spent more on handing tiny systems to worker threads, and the main
/// thread more on waiting for them, than the parallelism gained (suburbs-3: 34.6 -> 32.2 ms per
/// frame). Work that is worth spreading (character poses) uses the compute pool itself.
fn single_threaded_schedules(app: &mut App) {
    use bevy::ecs::schedule::{InternedScheduleLabel, ScheduleLabel, SingleThreadedExecutor};
    let default = if crate::gles::enabled() { "all" } else { "none" };
    let list = std::env::var("P2GAME_SINGLE_THREADED").unwrap_or_else(|_| default.into());
    if list == "none" {
        return;
    }
    let labels: [(&str, InternedScheduleLabel); 12] = [
        ("First", First.intern()),
        ("PreUpdate", PreUpdate.intern()),
        ("RunFixedMainLoop", RunFixedMainLoop.intern()),
        ("FixedFirst", FixedFirst.intern()),
        ("FixedPreUpdate", FixedPreUpdate.intern()),
        ("FixedUpdate", FixedUpdate.intern()),
        ("FixedPostUpdate", FixedPostUpdate.intern()),
        ("FixedLast", FixedLast.intern()),
        ("Update", Update.intern()),
        ("SpawnScene", SpawnScene.intern()),
        ("PostUpdate", PostUpdate.intern()),
        ("Last", Last.intern()),
    ];
    let mut set = Vec::new();
    for (name, label) in labels {
        if list == "all" || list.split(',').any(|x| x.eq_ignore_ascii_case(name)) {
            app.edit_schedule(label, |s| {
                s.set_executor(SingleThreadedExecutor::new());
            });
            set.push(name);
        }
    }
    println!("schedules on the single-threaded executor: {}", set.join(", "));
}

thread_local! {
    /// Where the wall-clock frame split last left off (see [`wall_lap`]).
    static WALL_MARK: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// Books the wall time since the previous lap under `name` and starts a new one. Splits the part
/// of the frame no system timer covers: Bevy's own schedules and the waits for their systems.
pub(crate) fn wall_lap(name: &'static str) {
    let now = std::time::Instant::now();
    if let Some(last) = WALL_MARK.with(|m| m.replace(Some(now))) {
        add_sys_time(name, (now - last).as_secs_f64() * 1000.0);
    }
}

/// From the end of the last frame's draw to the start of the main `Update` chain (winit, `First`,
/// `PreUpdate`). `NonSend` keeps it on the main thread, where the marks and timers live.
/// CPU time used by the calling thread, in milliseconds (Linux; 0 elsewhere).
fn thread_cpu_ms() -> f64 {
    #[cfg(target_os = "linux")]
    {
        #[repr(C)]
        struct Timespec {
            sec: std::ffi::c_long,
            nsec: std::ffi::c_long,
        }
        unsafe extern "C" {
            fn clock_gettime(clk: i32, tp: *mut Timespec) -> i32;
        }
        let mut ts = Timespec { sec: 0, nsec: 0 };
        // CLOCK_THREAD_CPUTIME_ID
        if unsafe { clock_gettime(3, &mut ts) } == 0 {
            return ts.sec as f64 * 1000.0 + ts.nsec as f64 * 1e-6;
        }
    }
    0.0
}

fn update_start(_main: NonSend<Sim>) {
    wall_lap("wall:pre_update");
}

/// End of the `Update` chains. Their time is already split by the game and system timers, so
/// only the mark moves; the next lap (`PostUpdate`) ends when the frame starts drawing.
fn update_end(_main: NonSend<Sim>) {
    WALL_MARK.with(|m| m.set(Some(std::time::Instant::now())));
}

fn add_sys_time(name: &'static str, ms: f64) {
    SYS_LAP.with(|t| {
        let mut t = t.borrow_mut();
        match t.iter_mut().find(|e| e.0 == name) {
            Some(e) => e.1 += ms,
            None => t.push((name, ms)),
        }
    });
    SYS_TIMES.with(|t| {
        let mut t = t.borrow_mut();
        match t.iter_mut().find(|e| e.0 == name) {
            Some(e) => e.1 += ms,
            None => t.push((name, ms)),
        }
    });
}

/// Adds the lifetime of the guard to the named system's total (profile report).
pub(crate) struct SysTimer(&'static str, std::time::Instant);

impl SysTimer {
    pub(crate) fn new(name: &'static str) -> Self {
        SysTimer(name, std::time::Instant::now())
    }
}

impl Drop for SysTimer {
    fn drop(&mut self) {
        let ms = self.1.elapsed().as_secs_f64() * 1000.0;
        // `P2GAME_SPIKES=ms`: log single system runs over that many ms (warmup hitches).
        thread_local!(static SPIKE: Option<f64> = std::env::var("P2GAME_SPIKES").ok().and_then(|s| s.parse().ok()));
        if SPIKE.with(|s| s.is_some_and(|lim| ms > lim)) {
            println!("SPIKE {} {ms:.1} ms", self.0);
        }
        add_sys_time(self.0, ms);
    }
}

pub(crate) fn cam_rot(yaw: f32, pitch: f32) -> Quat {
    Quat::from_rotation_y(yaw - std::f32::consts::FRAC_PI_2) * Quat::from_rotation_x(pitch)
}

/// `P2GAME_CAM_AT="F:x,y,z,yaw,pitch;..."` (Unreal units, yaw/pitch in Unreal angle units): from
/// script frame F on, the 3D camera is pinned there. Visual A/B tests take screenshots from the
/// same viewpoints regardless of where the player walked.
fn cam_override(sim: NonSend<Sim>, mut cams: Query<&mut Transform, (With<Camera3d>, Without<outdoor::SkyCamera>)>, mut steps: Local<Option<Vec<(u64, [f32; 5])>>>, mut log_every: Local<Option<Option<u64>>>) {
    let steps = steps.get_or_insert_with(|| {
        std::env::var("P2GAME_CAM_AT")
            .unwrap_or_default()
            .split(';')
            .filter_map(|s| {
                let (f, v) = s.split_once(':')?;
                let v: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
                let f: u64 = f.trim().parse().ok()?;
                (v.len() == 5).then(|| (f, [v[0], v[1], v[2], v[3], v[4]]))
            })
            .collect()
    });
    // `P2GAME_CAM_LOG=N`: every N script frames print the camera pose in `P2GAME_CAM_AT` format
    // (to pick viewpoints for benchmarks).
    if let Some(n) = *log_every.get_or_insert_with(|| std::env::var("P2GAME_CAM_LOG").ok().and_then(|s| s.parse::<u64>().ok()).filter(|&n| n > 0)) {
        if sim.frames % n == 0 {
            if let Some(tf) = cams.iter().next() {
                let (p, f) = (tf.translation * scene::UU_PER_M, tf.forward());
                println!("CAM@{}: {:.0},{:.0},{:.0},{:.0},{:.0}", sim.frames, p.x, p.z, p.y, f.z.atan2(f.x).rem_euclid(std::f32::consts::TAU) / ROT, f.y.asin() / ROT);
            }
        }
    }
    let Some((_, v)) = steps.iter().rev().find(|(f, _)| sim.frames >= *f) else { return };
    let pos = scene::to_bevy([v[0], v[1], v[2]]);
    let (yaw, pitch) = (v[3] * ROT, v[4] * ROT);
    // Unreal yaw turns +X toward +Y; Bevy space maps Unreal (x, y, z) to (x, z, y).
    let dir = Vec3::new(yaw.cos() * pitch.cos(), pitch.sin(), yaw.sin() * pitch.cos());
    for mut tf in &mut cams {
        *tf = Transform::from_translation(pos).looking_to(dir, Vec3::Y);
    }
}

fn fly_camera(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    mut q: Query<(&mut Transform, &mut FlyCam)>,
    ui: Res<crate::ui::UiInput>,
) {
    // Menus own the mouse/keys, and in game the camera follows the player (ui::follow_player).
    if ui.captured || ui.game_look {
        return;
    }
    let Ok((mut tf, mut cam)) = q.single_mut() else { return };
    if buttons.pressed(MouseButton::Right) {
        cam.yaw -= motion.delta.x * 0.003;
        cam.pitch = (cam.pitch - motion.delta.y * 0.003).clamp(-1.54, 1.54);
        tf.rotation = cam_rot(cam.yaw, cam.pitch);
    }
    let (fwd, right) = (*tf.forward(), *tf.right());
    let mut v = Vec3::ZERO;
    for (k, d) in [(KeyCode::KeyW, fwd), (KeyCode::KeyS, -fwd), (KeyCode::KeyD, right), (KeyCode::KeyA, -right), (KeyCode::KeyE, Vec3::Y), (KeyCode::KeyQ, -Vec3::Y)] {
        if keys.pressed(k) {
            v += d;
        }
    }
    let speed = if keys.pressed(KeyCode::ShiftLeft) { 40.0 } else { 8.0 };
    tf.translation += v.normalize_or_zero() * speed * time.delta_secs();
}

#[allow(clippy::too_many_arguments)]
fn report(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut fr: ResMut<Frames>,
    mut sim: NonSendMut<Sim>,
    meshes: Res<Assets<Mesh>>,
    images: Res<Assets<Image>>,
    materials: Res<Assets<StandardMaterial>>,
    entities: Query<Entity>,
    unowned: Query<(Entity, Option<&Name>, Has<Mesh3d>, Has<Node>, Has<ChildOf>), Without<LevelEntity>>,
    rq: (Query<&Camera>, Query<&ViewVisibility, With<Mesh3d>>, Query<(), Or<(With<PointLight>, With<SpotLight>)>>),
) {
    let (cams, mesh_q, lights_q) = rq;
    let std_mats = &materials;
    // Wall-clock time: Bevy's virtual clock clamps each frame to 250 ms (Time<Virtual>::max_delta),
    // so slow frames all reported as exactly "250.0 ms (4 fps)".
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let now = T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f64();
    fr.wall_frames += 1;
    if fr.interactive {
        fr.dts.push(time.delta_secs() * 1000.0);
    }
    // Slow frames name what the game was busy with (`P2GAME_HITCH_MS`, default 80, 0 = off): when the phases do
    // not add up to the frame, the rest was rendering, asset upload or the GL thread.
    {
        let lap = sim.game.lap(&mut fr.lap_prev);
        static HITCH: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        let limit = *HITCH.get_or_init(|| std::env::var("P2GAME_HITCH_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(80.0));
        let dt = time.delta_secs() * 1000.0;
        // Wall clock between this check and the previous one, and the thread's CPU time over the same span: a long frame
        // whose CPU time is short was waiting (or descheduled), one whose wall time is short is only Bevy's `Time` lying.
        thread_local!(static PREV: std::cell::Cell<Option<(std::time::Instant, f64)>> = const { std::cell::Cell::new(None) });
        let now_t = std::time::Instant::now();
        let cpu_now = thread_cpu_ms();
        let (wall_ms, cpu_ms) = PREV.with(|p| p.replace(Some((now_t, cpu_now)))).map_or((0.0, 0.0), |(t, c)| ((now_t - t).as_secs_f64() * 1000.0, cpu_now - c));
        // Triggered by the wall clock between two checks, not by Bevy's `time.delta`: the delta spans First to First, while the
        // phase and system counters below span check to check (half a frame apart), so a slow frame's cost showed up one
        // frame late and the line read "slow frame, normal phases".
        if fr.interactive && limit > 0.0 && wall_ms > limit as f64 {
            let sum: f64 = lap.iter().map(|p| p.1).sum();
            let list = lap.iter().filter(|p| p.1 >= 0.5).map(|(n, ms)| format!("{n} {ms:.1}")).collect::<Vec<_>>().join("  ");
            let sys = SYS_LAP.with(|t| std::mem::take(&mut *t.borrow_mut()));
            let sys_list = sys.iter().filter(|p| p.1 >= 3.0).map(|(n, ms)| format!("{n} {ms:.0}")).collect::<Vec<_>>().join("  ");
            println!("hitch: frame {} wall {wall_ms:.0} ms (thread cpu {cpu_ms:.0}, bevy dt {dt:.0}), game phases {sum:.1} ms [{list}]  systems [{sys_list}]", sim.frames);
        } else {
            SYS_LAP.with(|t| t.borrow_mut().clear());
        }
    }
    // Load time: the first of 10 consecutive frames under 50 ms after the scene exists counts as
    // the first interactive frame (GPU uploads and pipeline compiles stall the frames before it).
    if !fr.interactive && sim.frames > 0 {
        if std::env::var_os("P2GAME_BOOT_TIMING").is_some() {
            println!("load: frame {} took {:.1} ms ({:.2} s since boot)", sim.frames, time.delta_secs() * 1000.0, boot_secs());
        }
        if time.delta_secs() < 0.05 {
            fr.smooth += 1;
        } else {
            fr.smooth = 0;
        }
        if fr.smooth == 10 {
            fr.interactive = true;
            crate::splash::close();
            println!("load: first interactive frame {:.2} s after boot (script frame {})", boot_secs(), sim.frames);
        }
    }
    {
        let mut ts = TRAVEL_START.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = *ts {
            if std::env::var_os("P2GAME_BOOT_TIMING").is_some() {
                println!("load: travel frame {} took {:.1} ms ({:.2} s since travel)", sim.frames, time.delta_secs() * 1000.0, t.elapsed().as_secs_f32());
            }
            if time.delta_secs() < 0.05 {
                fr.smooth_travel += 1;
            } else {
                fr.smooth_travel = 0;
            }
            if fr.smooth_travel == 10 {
                println!("load: travel to first interactive frame {:.2} s", t.elapsed().as_secs_f32());
                *ts = None;
                fr.smooth_travel = 0;
            }
        }
    }
    if keys.just_pressed(KeyCode::F1) || now - fr.last_report > 5.0 {
        let span = now - fr.last_report;
        fr.last_report = now;
        if let Some((ws, peak, commit)) = process_memory_mb() {
            let tex_mb = images.iter().map(|(_, i)| i.data.as_ref().map_or(0, |d| d.len())).sum::<usize>() as f64 / 1048576.0;
            println!(
                "memory: working set {ws:.0} MB (peak {peak:.0}), commit {commit:.0} MB; assets: {} meshes, {} images ({tex_mb:.0} MB CPU-side), {} materials; {} entities",
                meshes.len(),
                images.len(),
                materials.len(),
                entities.iter().len()
            );
            if std::env::var_os("P2GAME_MEM_DETAIL").is_some() {
                let (mut mesh, mut node, mut child, mut other) = (0, 0, 0, 0);
                for (_, _, m, n, c) in &unowned {
                    if m {
                        mesh += 1;
                    } else if n {
                        node += 1;
                    } else if c {
                        child += 1;
                    } else {
                        other += 1;
                    }
                }
                println!("memory: non-level entities: {mesh} meshes, {node} ui nodes, {child} other children, {other} other roots");
            }
            if std::env::var_os("P2GAME_SPIKES").is_some() {
                let blend = std_mats.iter().filter(|(_, m)| matches!(m.alpha_mode, AlphaMode::Blend | AlphaMode::Add | AlphaMode::Multiply | AlphaMode::Premultiplied)).count();
                println!("render: cameras {} active {}, Mesh3d {} (visible {}), std materials {} (blended {}), point/spot lights {}", cams.iter().len(), cams.iter().filter(|c| c.is_active).count(), mesh_q.iter().len(), mesh_q.iter().filter(|v| v.get()).count(), std_mats.len(), blend, lights_q.iter().len());
            }
        }
        let vm = &sim.game.world.vm;
        println!(
            "script frame {}  live actors {}  transforms synced {}  missing-native calls {}  script errors {}  nav stuck {} deflect {}",
            sim.frames,
            sim.game.live_actors(),
            sim.moved_total,
            vm.missing_natives.values().sum::<u64>(),
            vm.script_errors.values().sum::<u64>(),
            p2game::physics::NAV_STUCK.with(|c| c.get()),
            p2game::physics::NAV_DEFLECT.with(|c| c.get())
        );
        // Frame time split: game phases (script, anim, each frame hook) vs the whole frame.
        let frame_ms = span * 1000.0 / fr.wall_frames.max(1) as f64;
        fr.wall_frames = 0;
        let phases = sim.game.take_frame_times();
        let game_ms: f64 = phases.iter().map(|p| p.1).sum();
        let list = phases.iter().map(|(n, ms)| format!("{n} {ms:.2}")).collect::<Vec<_>>().join("  ");
        let frames = (span * 1000.0 / frame_ms.max(0.001)).max(1.0);
        let sys = SYS_TIMES.with(|t| std::mem::take(&mut *t.borrow_mut()));
        let sys_ms: f64 = sys.iter().map(|s| s.1).sum::<f64>() / frames;
        let sys_list = sys.iter().map(|(n, ms)| format!("{n} {:.2}", ms / frames)).collect::<Vec<_>>().join("  ");
        println!(
            "frame {frame_ms:.1} ms ({:.0} fps): game {game_ms:.2} ms [{list}]  systems {sys_ms:.2} ms [{sys_list}]  render+other {:.1} ms",
            1000.0 / frame_ms.max(0.001),
            frame_ms - game_ms - sys_ms
        );
        script_profile_report(&mut sim.game.world.vm, frames);
        // Frame-time distribution since the last report (smoothness / hitches).
        if !fr.dts.is_empty() {
            let mut d = std::mem::take(&mut fr.dts);
            d.sort_by(f32::total_cmp);
            let pct = |p: f32| d[((d.len() - 1) as f32 * p).round() as usize];
            let over = |ms: f32| d.iter().filter(|&&x| x > ms).count();
            println!("frametimes: n {} p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms, over 25 ms {} over 33 ms {} over 50 ms {}", d.len(), pct(0.5), pct(0.95), pct(0.99), d[d.len() - 1], over(25.0), over(33.3), over(50.0));
        }
    }
}

fn capture(mut commands: Commands, args: Res<WinArgs>, mut fr: ResMut<Frames>, mut exit: MessageWriter<AppExit>, time: Res<Time>, sim: NonSend<Sim>, mut travelled: Local<bool>) {
    // `--travel-after SECS URL[,URL2,...]`: requests a level change every SECS seconds, through
    // the list in order (load/travel stress and leak test).
    if !*travelled {
        let a: Vec<String> = std::env::args().collect();
        *travelled = true;
        if let Some(i) = a.iter().position(|x| x == "--travel-after") {
            if let (Some(secs), Some(urls)) = (a.get(i + 1).and_then(|s| s.parse::<f32>().ok()), a.get(i + 2)) {
                let urls: Vec<&str> = urls.split(',').filter(|s| !s.is_empty()).collect();
                let k = fr.travels as usize;
                if k < urls.len() {
                    *travelled = false;
                    if time.elapsed_secs() > secs * (k + 1) as f32 {
                        fr.travels += 1;
                        sim.request_travel(urls[k]);
                    }
                }
            }
        }
    }
    // `--profile-secs N`: run N seconds (frame-time reports every 5 s), then quit.
    if let Some(secs) = std::env::args().skip_while(|a| a != "--profile-secs").nth(1).and_then(|s| s.parse::<f32>().ok()) {
        if time.elapsed_secs() > secs {
            exit.write(AppExit::Success);
        }
    }
    let Some(path) = &args.screenshot else { return };
    fr.n += 1;
    let started = *fr.start.get_or_insert_with(std::time::Instant::now);
    const WARMUP: u32 = 90;
    if fr.n == WARMUP && started.elapsed().as_secs_f32() < 5.0 {
        fr.n -= 1;
        return;
    }
    if fr.n == WARMUP {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(path.clone()));
    }
    if fr.n > WARMUP + 15 && (path.exists() || fr.n > WARMUP + 600) {
        println!("screenshot {} ({})", path.display(), args.map);
        exit.write(AppExit::Success);
    }
}

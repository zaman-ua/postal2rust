//! The video settings ([`crate::draw::video`]) on the Bevy window, plus the grade pass over its
//! frames.

use crate::draw::video::{clamp_to_panel, grade, locked_res, modes_unknown, saved, set_modes, take_dirty, video, with_video, FrameLimiter, Mode, Video};
use bevy::asset::{AssetPath, embedded_asset, embedded_path};
use bevy::core_pipeline::fullscreen_material::{FullscreenMaterial, FullscreenMaterialPlugin};
use bevy::core_pipeline::{Core2d, Core2dSystems};
use bevy::ecs::schedule::{IntoScheduleConfigs, ScheduleConfigs, ScheduleLabel};
use bevy::ecs::system::BoxedSystem;
use bevy::prelude::*;
use bevy::render::extract_component::ExtractComponent;
use bevy::render::render_resource::ShaderType;
use bevy::shader::ShaderRef;
use bevy::window::{MonitorSelection, PresentMode, PrimaryWindow, VideoModeSelection, WindowMode};
use uscript::vm::Vm;

/// The primary window as the saved settings describe it.
pub(crate) fn initial_window(vm: &mut Vm, title: String) -> Window {
    let mut v = saved(vm);
    let mut w = Window { title, resolution: (v.width, v.height).into(), present_mode: present(v.vsync), ..default() };
    // No window exists yet, so `MonitorSelection::Current` has nothing to resolve against and
    // winit panics ("Unable to get monitor"): open on the primary monitor.
    w.mode = match v.mode {
        Mode::Windowed => WindowMode::Windowed,
        Mode::Borderless => WindowMode::BorderlessFullscreen(MonitorSelection::Primary),
        // The exact video mode is picked in `apply` once the monitors are known.
        Mode::Fullscreen => WindowMode::Fullscreen(MonitorSelection::Primary, VideoModeSelection::Current),
    };
    // Where the user last left the window (position and size), for every windowed launch.
    crate::window_memory::apply_saved(&mut w);
    if let (WindowMode::Windowed, Some((_, _, sw, sh))) = (w.mode, crate::window_memory::saved()) {
        if std::env::var_os("P2GAME_RES").is_none() && locked_res().is_none() {
            (v.width, v.height) = (sw, sh);
        }
    }
    with_video(|s| *s = v);
    w
}

fn present(vsync: bool) -> PresentMode {
    if vsync { PresentMode::AutoVsync } else { PresentMode::AutoNoVsync }
}

pub(crate) fn install(sim: &mut crate::window::Sim) {
    crate::draw::video::install(&mut sim.game);
}

/// Display grade over the finished frame (drawn by the canvas camera, after the HUD).
#[derive(Component, ExtractComponent, Clone, Copy, ShaderType, Default)]
pub(crate) struct Grade {
    pub(crate) offset: f32,
    pub(crate) slope: f32,
    pub(crate) inv_gamma: f32,
    _pad: f32,
}

impl FullscreenMaterial for Grade {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Path(AssetPath::from_path_buf(embedded_path!("settings.wgsl")).with_source("embedded"))
    }
    fn schedule() -> impl ScheduleLabel + Clone {
        Core2d
    }
    fn schedule_configs(system: ScheduleConfigs<BoxedSystem>) -> ScheduleConfigs<BoxedSystem> {
        system.in_set(Core2dSystems::PostProcess)
    }
}

impl Grade {
    fn of(v: &Video) -> Option<Grade> {
        grade(v).map(|(offset, slope, inv_gamma)| Grade { offset, slope, inv_gamma, _pad: 0.0 })
    }
}

pub(crate) struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "settings.wgsl");
        app.add_plugins(FullscreenMaterialPlugin::<Grade>::default()).add_systems(Update, apply).add_systems(Last, frame_limit);
    }
}

fn apply(
    mut commands: Commands,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    monitors: Query<&bevy::window::Monitor>,
    canvas: Query<Entity, With<p2canvas::CanvasCamera>>,
    mut first: Local<bool>,
    _main_thread: bevy::ecs::system::NonSendMarker,
) {
    if modes_unknown() {
        set_modes(monitors.iter().flat_map(|m| m.video_modes.iter()).map(|m| (m.physical_size.x, m.physical_size.y, m.refresh_rate_millihertz)));
    }
    let dirty = take_dirty().is_some();
    if !dirty && *first {
        return;
    }
    *first = true;
    let mut v = video();
    if let Ok(e) = canvas.single() {
        match Grade::of(&v) {
            Some(g) => {
                commands.entity(e).insert(g);
            }
            None => {
                commands.entity(e).remove::<Grade>();
            }
        }
    }
    let Ok(mut win) = windows.single_mut() else { return };
    clamp_to_panel(&mut v, monitors.iter().map(|m| (m.physical_width, m.physical_height)).max());
    println!("video: apply {}x{} {:?} vsync {} grade {} (window {}x{} scale {})", v.width, v.height, v.mode, v.vsync, Grade::of(&v).is_some(), win.physical_width(), win.physical_height(), win.scale_factor());
    let mode = match v.mode {
        Mode::Windowed => WindowMode::Windowed,
        Mode::Borderless => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
        Mode::Fullscreen => {
            let pick = monitors.iter().flat_map(|m| m.video_modes.iter()).filter(|m| m.physical_size == UVec2::new(v.width, v.height) && m.bit_depth >= 24).max_by_key(|m| m.refresh_rate_millihertz).cloned();
            WindowMode::Fullscreen(MonitorSelection::Current, pick.map_or(VideoModeSelection::Current, VideoModeSelection::Specific))
        }
    };
    if win.mode != mode {
        win.mode = mode;
    }
    if v.mode == Mode::Windowed && (win.physical_width() != v.width || win.physical_height() != v.height) {
        // Ask the OS window to resize; winit's Resized event then updates `Window.resolution`
        // together with the surface. Setting the resolution directly resized the depth texture a
        // frame before the swapchain (wgpu "attachments have differing sizes").
        let (w, h) = (v.width, v.height);
        bevy::winit::WINIT_WINDOWS.with_borrow(|ww| {
            for (_, window) in ww.windows.iter() {
                let _ = window.request_inner_size(winit::dpi::PhysicalSize::new(w, h));
            }
        });
    }
    let p = present(v.vsync);
    if win.present_mode != p {
        win.present_mode = p;
    }
}

fn frame_limit(mut limiter: Local<FrameLimiter>) {
    limiter.wait();
}

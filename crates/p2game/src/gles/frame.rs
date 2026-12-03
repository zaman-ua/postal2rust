//! The per-frame system: collect from the ECS and hand the frame to the backend.

use super::backend::{CameraFrame, Cmd, Done, Frame};
use super::bake::PendingBake;
use super::collect::{Cameras, Hud, Pass, SceneMeshes};
use super::Gles;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::window::PrimaryWindow;
use std::time::Instant;

impl Gles {
    /// Takes in the answer to a drawn frame.
    fn finished(&mut self, done: Done, commands: &mut Commands) {
        self.stats.drawn(&done);
        let Some((width, height, pixels)) = done.capture else { return };
        let flipped = crate::draw::stats::top_down(&pixels, width);
        let image = Image::new(
            bevy::render::render_resource::Extent3d { width, height, depth_or_array_layers: 1 },
            bevy::render::render_resource::TextureDimension::D2,
            flipped,
            bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::default(),
        );
        for entity in self.capturing.drain(..) {
            commands.trigger(ScreenshotCaptured { entity, image: image.clone() });
            commands.entity(entity).try_despawn();
        }
    }
}

/// Books the draw itself when `draw_frame` returns, however it returns.
struct DrawLap;

impl Drop for DrawLap {
    fn drop(&mut self) {
        crate::window::wall_lap("wall:draw_frame");
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_frame(
    gles: Option<NonSendMut<Gles>>,
    window: Query<&Window, With<PrimaryWindow>>,
    cameras: Cameras,
    scene: SceneMeshes,
    mut hud: Hud,
    meshes: Res<Assets<Mesh>>,
    images: Res<Assets<Image>>,
    grade: Query<&crate::settings::Grade>,
    screenshots: Query<Entity, With<Screenshot>>,
    pending: Option<NonSend<Option<PendingBake>>>,
    mut commands: Commands,
) {
    let Some(mut gles) = gles else { return };
    let gles = &mut *gles;
    let Some(window) = window.iter().next() else { return };
    crate::window::wall_lap("wall:post_update");
    let _lap = DrawLap;
    let start = Instant::now();
    let cams = cameras.active();
    if cams.is_empty() {
        return;
    }
    let mut passes: Vec<Pass> = cams.iter().map(|_| Pass::default()).collect();
    scene.collect_meshes(&cams, gles, &meshes, &images, &mut passes, window.physical_height() as f32);
    scene.collect_particles(&cams, gles, &meshes, &images, &mut passes);
    let canvas = if super::hud_direct() { gles.hud.draws(&mut gles.link, &mut hud.canvas.0, &hud.assets.db) } else { hud.collect(gles, &meshes, &images) };
    let lighting = cameras.lighting();
    let collected = start.elapsed();

    // The previous frame, if the render thread is still on it.
    if let Some(done) = gles.link.wait() {
        gles.finished(done, &mut commands);
    }
    let waited = start.elapsed() - collected;

    // A level just loaded: its characters and props are in the ECS, its buildings and ground only
    // after the bake, a few script frames later. Keep the previous picture on screen until the world
    // is there instead of showing people standing in the void (their textures upload meanwhile).
    if pending.is_some_and(|p| p.is_some()) && gles.held < super::HOLD_FRAMES {
        gles.held += 1;
        return;
    }
    gles.held = 0;

    // Screenshot requests (Bevy's own capture needs its renderer): read the finished frame. A
    // request stays an entity until its picture arrives, so one capture runs at a time.
    let capture = gles.capturing.is_empty() && {
        gles.capturing.extend(screenshots.iter());
        !gles.capturing.is_empty()
    };
    let cameras = cams
        .into_iter()
        .zip(passes)
        .map(|(cam, pass)| CameraFrame {
            view_proj: cam.view_proj,
            pos: cam.pos,
            clear: cam.clear.map(|color| {
                let s = Srgba::from(color);
                [s.red, s.green, s.blue]
            }),
            fog: cam.fog,
            world: cam.draws_world(),
            env: lighting.env(cam.fog),
            meshes: pass.meshes,
            particles: pass.particles,
        })
        .collect();
    gles.link.send(Cmd::Frame(Box::new(Frame {
        size: (window.physical_width().max(1), window.physical_height().max(1)),
        cameras,
        hud: canvas,
        hud_size: hud.size(),
        // Brightness / contrast / gamma from the options menu (a component of the canvas camera).
        grade: grade.iter().next().map(|g| (g.offset, g.slope, g.inv_gamma)),
        capture,
    })));
    // Inline, the frame is already drawn.
    if !gles.link.threaded()
        && let Some(done) = gles.link.wait()
    {
        gles.finished(done, &mut commands);
    }
    gles.stats.record(collected, waited, gles.link.threaded());
}

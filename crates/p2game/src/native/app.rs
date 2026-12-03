//! The window and its frame loop.

use super::characters::Characters;
use super::fx::Effects;
use super::input::Input;
use super::props::PropScene;
use super::store::Store;
use super::world::Level;
use crate::draw::characters::OwnBody;
use crate::draw::camera::{cinema_rotation, facing, look_rotation, looking_along, min_screen_radius, CameraScript, player_fov, DEFAULT_FOV_DEG};
use crate::draw::fog::ZoneFog;
use crate::draw::hud::DirectHud;
use crate::draw::stats::{top_down, FrameStats};
use crate::session;
use crate::Args;
use glam::{Mat4, Quat, Vec3};
use p2canvas::canvas::Canvas;
use p2canvas::natives;
use p2game::boot::Game;
use p2game::frontend::{draw_scene_titles, player_camera, FrameInput, Frontend};
use p2gles::bridge::{self, CameraFrame, Cmd, Done, Frame, Link, View};
use p2gles::dynamic::Env;
use p2scene::scene::to_bevy;
use std::path::PathBuf;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::window::{CursorGrabMode, Fullscreen, Window, WindowId};

/// The fog colour a level starts with.
const CLEAR: [f32; 3] = [0.55, 0.68, 0.85];
/// Longest the picture is held while a level waits for its bake.
const HOLD_FRAMES: u32 = 8;
const NEAR: f32 = 0.1;
const FAR: f32 = 1500.0;

struct Camera {
    eye: Vec3,
    rotation: Quat,
    fov: f32,
    fog: (f32, f32, [f32; 3]),
}

impl Default for Camera {
    fn default() -> Self {
        Camera { eye: Vec3::new(0.0, 10.0, 0.0), rotation: Quat::IDENTITY, fov: DEFAULT_FOV_DEG.to_radians(), fog: (250.0, 1400.0, CLEAR) }
    }
}

/// What exists once the window does. The GL link comes first: it must go before the window.
struct Screen {
    link: Link,
    window: Window,
    front: Frontend,
}

pub(super) struct App {
    game: Game,
    root: PathBuf,
    started: Instant,
    screen: Option<Screen>,
    input: Input,
    level: Level,
    store: Store,
    characters: Characters,
    props: PropScene,
    effects: Effects,
    reload: bool,
    held: u32,
    /// Ticked frames of the world, across levels.
    world_frames: u64,
    frames: u64,
    last: Instant,
    camera: Camera,
    zone_fog: ZoneFog,
    canvas: Canvas,
    hud: DirectHud,
    stats: FrameStats,
    grabbed: bool,
    /// `--screenshot FILE`: capture after `--frames` frames, then quit.
    shot: Option<(PathBuf, u64)>,
    script: CameraScript,
    /// `--view-npc N`: a moment into the level (after a `P2GAME_AUTOLOAD`), the camera goes in front
    /// of an NPC (with `--fly` it stays there).
    view_npc: Option<usize>,
}

impl App {
    pub(super) fn new(game: Game, args: &Args, started: Instant) -> App {
        let argv: Vec<String> = std::env::args().collect();
        let shot = argv.iter().position(|a| a == "--screenshot").and_then(|i| argv.get(i + 1)).map(|p| (PathBuf::from(p), args.frames as u64));
        let view_npc = argv.iter().position(|a| a == "--view-npc").map(|i| argv.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0));
        // p2gles takes DXT textures as they are.
        p2canvas::batch::set_bc_passthrough(std::env::var_os("P2GAME_HUD_BC_OFF").is_none());
        p2anim::model::set_bc_passthrough(std::env::var_os("P2GAME_DYN_BC_OFF").is_none());
        App {
            game,
            root: args.root.clone(),
            started,
            screen: None,
            input: Input::default(),
            level: Level::default(),
            store: Store::default(),
            characters: Characters::default(),
            props: PropScene::default(),
            effects: {
                let effects = Effects::default();
                p2game::fx_glue::set_frame_queue(effects.queue.clone());
                effects
            },
            reload: true,
            held: 0,
            world_frames: 0,
            frames: 0,
            last: Instant::now(),
            camera: Camera::default(),
            zone_fog: ZoneFog::default(),
            canvas: Canvas::default(),
            hud: DirectHud::default(),
            stats: FrameStats::default(),
            grabbed: false,
            shot,
            view_npc,
            script: CameraScript::from_env(),
        }
    }

    /// Tears the screen down (GL before the window) after the event loop.
    pub(super) fn close(&mut self) {
        self.screen = None;
    }

    fn open(&mut self, events: &ActiveEventLoop) -> Result<Screen, String> {
        let size = std::env::var("P2GAME_RES").ok().and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
        });
        let (w, h): (u32, u32) = size.unwrap_or((800, 480));
        let mut attributes = Window::default_attributes().with_title("Postal 2 Rust").with_inner_size(PhysicalSize::new(w, h));
        if std::env::var("P2GAME_FULLSCREEN").is_ok_and(|v| v != "0") {
            attributes = attributes.with_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        let window = events.create_window(attributes).map_err(|e| format!("window: {e}"))?;
        let size = window.inner_size();
        let vsync = std::env::var_os("P2GAME_NOVSYNC").is_none();
        // SAFETY: the window lives in the same `Screen` as the link and is dropped after it.
        let surfaces = unsafe { bridge::surfaces(&window, (size.width, size.height), vsync) }?;
        let link = bridge::link_from_env(surfaces)?;
        println!("gles: rendering on {} ({}x{})", if link.threaded() { "its own thread" } else { "the main thread" }, size.width, size.height);
        let drive_player = !std::env::args().any(|a| a == "--fly");
        let front = Frontend::install(&mut self.game, &self.root, size.width as i32, size.height as i32, drive_player);
        Ok(Screen { link, window, front })
    }

    /// One frame: input, the world, the front end, the camera, then the picture.
    fn frame(&mut self, events: &ActiveEventLoop) {
        let Some(screen) = self.screen.as_mut() else { return };
        let now = Instant::now();
        let dt = session::clamp_dt((now - self.last).as_secs_f32());
        self.last = now;
        let size = screen.window.inner_size();
        let (w, h) = (size.width.max(1), size.height.max(1));
        if std::mem::take(&mut self.reload) {
            self.effects.clear(&mut self.store, &mut screen.link);
            let (eye, direction) = self.level.load(&mut self.game, &mut self.props, &mut self.store, &mut screen.link, self.world_frames);
            self.camera = Camera { eye: eye + Vec3::Y * 1.2, rotation: Quat::from_rotation_y(-(-direction.z).atan2(direction.x) - std::f32::consts::FRAC_PI_2), ..Camera::default() };
            self.zone_fog = ZoneFog::default();
            self.characters.tracker.clear();
        }
        match session::step(&mut self.game, dt, self.world_frames) {
            session::Step::Held => {}
            session::Step::Ticked { loaded_save } => {
                self.world_frames += 1;
                self.reload |= loaded_save;
            }
        }
        if let Some((map, options)) = self.game.take_travel() {
            self.reload |= session::travel(&mut self.game, &map, &options);
        }
        // A replaced level is rebuilt next frame; nothing of this one is valid for it.
        if self.reload {
            return;
        }
        self.level.bake(&self.game, &mut self.store, &mut screen.link, self.world_frames);

        // Script: input, PlayerTick, HUD and menus.
        let input = self.input.take();
        self.canvas.begin_frame(w as i32, h as i32, self.started.elapsed().as_secs_f32());
        let out = screen.front.frame(&mut self.game, FrameInput { events: &input.events, typed: &input.typed, mouse: self.input.cursor, width: w as i32, height: h as i32, dt });
        if let Some((x, y)) = out.mouse_warp {
            let _ = screen.window.set_cursor_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        if out.game_look != self.grabbed {
            self.grabbed = out.game_look;
            let window = &screen.window;
            if self.grabbed {
                if window.set_cursor_grab(CursorGrabMode::Locked).is_err() {
                    let _ = window.set_cursor_grab(CursorGrabMode::Confined);
                }
            } else {
                let _ = window.set_cursor_grab(CursorGrabMode::None);
            }
            window.set_cursor_visible(false);
        }
        draw_scene_titles(w as i32, h as i32);

        // Camera: a running cutscene's, else the player's.
        let aspect = w as f32 / h as f32;
        if let Some(view) = p2game::cinema::cinema().and_then(|c| c.view.borrow().clone()) {
            let l = view.location;
            self.camera.eye = to_bevy([l.x, l.y, l.z]);
            self.camera.rotation = cinema_rotation(view.rotation);
            self.camera.fov = view.fov.unwrap_or(DEFAULT_FOV_DEG).clamp(1.0, 170.0).to_radians();
        } else {
            if let Some(pc) = self.game.player_controller
                && let Some((eye, rotation)) = player_camera(&mut self.game.world.vm, pc, out.game_look, out.player_view)
            {
                self.camera.eye = to_bevy(eye);
                self.camera.rotation = look_rotation(rotation);
            }
            self.camera.fov = player_fov(&self.game, aspect).unwrap_or(DEFAULT_FOV_DEG.to_radians());
        }
        if let Some((c, start, end)) = self.zone_fog.update(&self.game, self.camera.eye) {
            self.camera.fog = (start, end, c.map(|v| v as f32 / 255.0));
        }

        if let Some(n) = self.view_npc.filter(|_| self.world_frames > 60)
            && let Some((location, rotation)) = self.characters.tracker.pick_npc(&self.game.world.vm, n)
        {
            self.view_npc = None;
            (self.camera.eye, self.camera.rotation) = facing(location, rotation);
        }

        if let Some((eye, target)) = self.effects.receive() {
            (self.camera.eye, self.camera.rotation) = (eye, looking_along(target - eye));
        }
        self.script.log(self.world_frames, self.camera.eye, self.camera.rotation * Vec3::NEG_Z);
        if let Some((position, direction)) = self.script.at(self.world_frames) {
            (self.camera.eye, self.camera.rotation) = (position, looking_along(direction));
        }

        // The picture.
        let collect = Instant::now();
        let fog_end = self.camera.fog.1;
        // Geometry past the end of the fog is not worth drawing (the sky shows beyond it).
        let far = if std::env::var_os("P2_NO_FOG_CULL").is_some() { FAR } else { (fog_end * 1.05).max(NEAR * 4.0) };
        let transform = Mat4::from_rotation_translation(self.camera.rotation, self.camera.eye);
        let view_proj = View::perspective(self.camera.fov, aspect, NEAR, far, transform);
        let view = View::new(view_proj, self.camera.eye, Some(fog_end));
        let time = self.started.elapsed().as_secs_f32() % 3600.0;
        let min_radius = min_screen_radius(h as f32);
        let mut meshes = Vec::new();
        let mut particles = Vec::new();
        {
            let host = self.game.host.clone();
            let player = self.game.player_controller;
            let vm = &self.game.world.vm;
            // The scene's geometry is of no use before the world is baked.
            if !self.level.waiting() {
                self.level.scenery.follow(vm);
                self.level.scenery.draws(&view, time, min_radius, &mut meshes);
                self.props.sync(&host.lib, vm, player, &mut self.store, &mut screen.link);
                self.props.draws(&view, min_radius, &mut meshes);
            }
            self.characters.sync(&host, vm, &mut self.store, &mut screen.link);
            let own = OwnBody::hidden(vm, player, out.player_view);
            self.characters.draws(&host, vm, &view, own.as_ref(), &mut meshes);
            self.effects.draws(self.camera.eye, self.camera.rotation, &mut self.store, &mut screen.link, &mut particles);
        }
        let sky = self.level.scenery.sky(self.camera.rotation, self.camera.fov, aspect, time);
        let (db, items) = natives::with_context(|ctx| (ctx.db.clone(), std::mem::take(&mut ctx.canvas.items)));
        self.canvas.items = items;
        let hud = self.hud.draws(&mut screen.link, &mut self.canvas, &db);
        let collected = collect.elapsed();
        if let Some(done) = screen.link.wait() {
            finished(&mut self.stats, &mut self.shot, done, events);
        }
        let waited = collect.elapsed() - collected;
        // A level just loaded: keep the previous picture until its world is there.
        if self.level.waiting() && self.held < HOLD_FRAMES {
            self.held += 1;
            return;
        }
        self.held = 0;
        self.frames += 1;
        let camera = &self.camera;
        let (fog_start, fog_end, fog_color) = camera.fog;
        let light = self.level.lighting;
        let env = Env { fog_start, fog_end, fog_color, ambient: light.ambient, sun_dir: light.sun_direction, sun_color: light.sun_color };
        let mut cameras = Vec::new();
        if let Some((pos, view_proj, meshes)) = sky {
            let env = Env { fog_start: 1.0e8, fog_end: 2.0e8, fog_color: [0.0; 3], ..env };
            cameras.push(CameraFrame { view_proj, pos, clear: Some(fog_color), fog: None, world: false, env, meshes, particles: Vec::new() });
        }
        // The sky zone shows wherever the world does not cover it.
        let clear = (!self.level.scenery.has_sky()).then_some(fog_color);
        cameras.push(CameraFrame { view_proj, pos: camera.eye, clear, fog: Some(camera.fog), world: true, env, meshes, particles });
        screen.link.send(Cmd::Frame(Box::new(Frame {
            size: (w, h),
            cameras,
            hud,
            hud_size: (self.canvas.size_x.max(1) as u32, self.canvas.size_y.max(1) as u32),
            grade: None,
            capture: self.shot.as_ref().is_some_and(|(_, at)| *at == self.frames),
        })));
        // Inline, the frame is already drawn.
        if !screen.link.threaded()
            && let Some(done) = screen.link.wait()
        {
            finished(&mut self.stats, &mut self.shot, done, events);
        }
        self.stats.record(collected, waited, screen.link.threaded());
    }
}

/// Takes in the answer to a drawn frame; a captured one is the screenshot asked for.
fn finished(stats: &mut FrameStats, shot: &mut Option<(PathBuf, u64)>, done: Done, events: &ActiveEventLoop) {
    stats.drawn(&done);
    let Some((width, height, pixels)) = done.capture else { return };
    let Some((path, _)) = shot.take() else { return };
    match crate::draw::stats::save_png(&path, width, height, &top_down(&pixels, width)) {
        Ok(()) => println!("screenshot -> {}", path.display()),
        Err(e) => eprintln!("screenshot {}: {e}", path.display()),
    }
    events.exit();
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.screen.is_some() {
            return;
        }
        match self.open(events) {
            Ok(screen) => {
                self.screen = Some(screen);
                self.last = Instant::now();
            }
            Err(e) => super::fail(&format!("cannot open the OpenGL ES 3.0 window: {e}")),
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        self.input.window(&event);
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => self.frame(events),
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        self.input.device(&event);
    }

    fn about_to_wait(&mut self, _: &ActiveEventLoop) {
        if let Some(screen) = &self.screen {
            screen.window.request_redraw();
        }
    }
}

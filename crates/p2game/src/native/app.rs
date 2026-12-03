//! The window and its frame loop.

use super::input::Input;
use super::world::Level;
use crate::draw::camera::{cinema_rotation, look_rotation, player_fov, DEFAULT_FOV_DEG};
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

/// Sky colour behind the world where nothing is drawn.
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
}

impl App {
    pub(super) fn new(game: Game, args: &Args, started: Instant) -> App {
        let argv: Vec<String> = std::env::args().collect();
        let shot = argv.iter().position(|a| a == "--screenshot").and_then(|i| argv.get(i + 1)).map(|p| (PathBuf::from(p), args.frames as u64));
        // p2gles takes DXT textures as they are.
        p2canvas::batch::set_bc_passthrough(std::env::var_os("P2GAME_HUD_BC_OFF").is_none());
        App {
            game,
            root: args.root.clone(),
            started,
            screen: None,
            input: Input::default(),
            level: Level::default(),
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
            let (eye, direction) = self.level.load(&mut self.game, &mut screen.link, self.world_frames);
            self.camera = Camera { eye: eye + Vec3::Y * 1.2, rotation: Quat::from_rotation_y(-(-direction.z).atan2(direction.x) - std::f32::consts::FRAC_PI_2), ..Camera::default() };
            self.zone_fog = ZoneFog::default();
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
        self.level.bake(&self.game, &mut screen.link, self.world_frames);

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

        // The picture.
        let collect = Instant::now();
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
        let transform = Mat4::from_rotation_translation(camera.rotation, camera.eye);
        let view_proj = View::perspective(camera.fov, aspect, NEAR, FAR, transform);
        let (fog_start, fog_end, fog_color) = camera.fog;
        let env = Env { fog_start, fog_end, fog_color, ambient: [0.3; 3], sun_dir: Vec3::new(0.3, -1.0, 0.2).normalize(), sun_color: [0.2; 3] };
        screen.link.send(Cmd::Frame(Box::new(Frame {
            size: (w, h),
            cameras: vec![CameraFrame { view_proj, pos: camera.eye, clear: Some(CLEAR), fog: Some(camera.fog), world: true, env, meshes: Vec::new(), particles: Vec::new() }],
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

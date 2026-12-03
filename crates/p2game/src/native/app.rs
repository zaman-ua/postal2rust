//! The window and its frame loop.

use super::characters::Characters;
use super::fx::Effects;
use super::input::Input;
use super::props::PropScene;
use super::store::Store;
use super::world::Level;
use crate::draw::characters::OwnBody;
use crate::draw::camera::{cinema_rotation, facing, look_rotation, looking, looking_along, min_screen_radius, CameraScript, player_fov, DEFAULT_FOV_DEG};
use crate::draw::firstperson::{self, camera_pose, canvas_requests, horizontal_fov, key_direction, vertical_fov, Requests};
use crate::draw::fog::ZoneFog;
use crate::draw::hud::DirectHud;
use crate::draw::pilot::{Pilot, PilotInput};
use crate::draw::report::{add_sys_time, FrameReport};
use crate::draw::stats::{top_down, FrameStats};
use crate::draw::testhooks::{automated_input, TestHooks, TimedRun};
use crate::draw::video::{self, FrameLimiter};
use crate::session;
use crate::smoke::WindowedSmoke;
use crate::Args;
use glam::{Mat4, Quat, Vec3};
use p2canvas::canvas::Canvas;
use p2canvas::natives;
use p2game::boot::Game;
use p2game::frontend::{draw_scene_titles, player_camera, FrameInput, Frontend};
use p2gles::bridge::{self, CameraFrame, Cmd, Done, Frame, Link, Surfaces, View};
use p2gles::dynamic::Env;
use p2scene::scene::to_render;
use std::path::PathBuf;
use std::time::Instant;

/// What the frame loop needs of the window system (winit on X11, SDL on a bare KMS display).
pub(super) trait Shell {
    /// Drawable size in pixels.
    fn size(&self) -> (u32, u32);
    /// Gives the window the video settings now wanted.
    fn apply_video(&self);
    fn warp_cursor(&self, x: f32, y: f32);
    /// Locks and hides the cursor for first-person look, or lets it go.
    fn grab(&self, on: bool);
    fn focused(&self) -> bool;
    fn exit(&self);
    fn exiting(&self) -> bool;
}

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

/// Pictures wanted of the frames to come.
#[derive(Default)]
struct Shots {
    /// `--screenshot FILE`: capture after `--frames` frames, then quit.
    screenshot: Option<(PathBuf, u64)>,
    /// Asked for by the test hooks, not yet on a frame.
    queued: Vec<PathBuf>,
    /// On a frame being drawn: the files, and whether to quit once they are written.
    capturing: Option<(Vec<PathBuf>, bool)>,
}

impl Shots {
    /// True if frame `frame` is to be read back.
    fn capture(&mut self, frame: u64) -> bool {
        if self.capturing.is_some() {
            return false;
        }
        let last = self.screenshot.as_ref().is_some_and(|(_, at)| *at == frame);
        let mut files = std::mem::take(&mut self.queued);
        if last {
            files.extend(self.screenshot.take().map(|(path, _)| path));
        }
        self.capturing = (!files.is_empty()).then_some((files, last));
        self.capturing.is_some()
    }
}

/// What exists once the window does. Dropped before the window (the GL link must go first).
struct Screen {
    link: Link,
    front: Frontend,
}

pub(super) struct App {
    game: Game,
    root: PathBuf,
    started: Instant,
    screen: Option<Screen>,
    pub(super) input: Input,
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
    report: FrameReport,
    /// Start of the last travel, until its first interactive frame is reported.
    travel_start: Option<Instant>,
    /// Transforms taken over from script so far.
    moved: u64,
    grabbed: bool,
    /// The game looked around with the mouse last frame (first person, no menu).
    look: bool,
    shots: Shots,
    hooks: TestHooks,
    timed: TimedRun,
    smoke: Option<WindowedSmoke>,
    /// What the process is to exit with.
    pub(super) status: i32,
    /// A scripted run: the user's mouse is never grabbed.
    automated: bool,
    /// `P2GAME_PILOT`, and the input it made this frame.
    pilot: Option<Pilot>,
    piloted: Vec<PilotInput>,
    script: CameraScript,
    limiter: FrameLimiter,
    /// The video settings have been given to the window once.
    video_applied: bool,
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
        let pilot = Pilot::from_env();
        App {
            game,
            root: args.root.clone(),
            started,
            screen: None,
            input: Input::new(pilot.is_some()),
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
            report: FrameReport::default(),
            travel_start: None,
            moved: 0,
            grabbed: false,
            look: false,
            shots: Shots { screenshot: shot, ..Shots::default() },
            hooks: TestHooks::default(),
            timed: TimedRun::from_args(),
            smoke: WindowedSmoke::from_args(),
            status: 0,
            automated: automated_input(),
            pilot,
            piloted: Vec::new(),
            view_npc,
            script: CameraScript::from_env(),
            limiter: FrameLimiter::default(),
            video_applied: false,
        }
    }

    /// Tears the screen down (GL before the window) after the event loop.
    pub(super) fn close(&mut self) {
        self.screen = None;
    }

    pub(super) fn is_open(&self) -> bool {
        self.screen.is_some()
    }

    /// Starts drawing on a window's GL surfaces. The window must outlive [`App::close`].
    pub(super) fn open(&mut self, surfaces: Surfaces) -> Result<(), String> {
        let (width, height) = surfaces.size;
        let link = bridge::link_from_env(surfaces)?;
        println!("gles: rendering on {} ({width}x{height})", if link.threaded() { "its own thread" } else { "the main thread" });
        let drive_player = !std::env::args().any(|a| a == "--fly");
        let front = Frontend::install(&mut self.game, &self.root, width as i32, height as i32, drive_player);
        self.screen = Some(Screen { link, front });
        self.last = Instant::now();
        Ok(())
    }

    /// Whether first-person look has the mouse (the last frame's answer).
    pub(super) fn game_look(&self) -> bool {
        self.grabbed || self.look
    }

    /// One frame: input, the world, the front end, the camera, then the picture.
    pub(super) fn frame(&mut self, shell: &dyn Shell) {
        let Some(screen) = self.screen.as_mut() else { return };
        let now = Instant::now();
        let elapsed = (now - self.last).as_secs_f32();
        let dt = session::clamp_dt(elapsed);
        self.report.frame(elapsed);
        self.report.hitch(&self.game, elapsed, self.world_frames);
        self.report.loading(elapsed, self.world_frames, self.started.elapsed().as_secs_f32());
        self.report.travelling(&mut self.travel_start, elapsed, self.world_frames);
        if let Some(span) = self.report.due(false) {
            self.report.print(&mut self.game, span, self.world_frames, self.moved);
        }
        self.last = now;
        // The menus change the settings through script.
        if video::take_dirty().is_some() || !self.video_applied {
            self.video_applied = true;
            shell.apply_video();
        }
        let (w, h) = shell.size();
        let (w, h) = (w.max(1), h.max(1));
        if std::mem::take(&mut self.reload) {
            self.effects.clear(&mut self.store, &mut screen.link);
            let (eye, direction) = self.level.load(&mut self.game, &mut self.props, &mut self.store, &mut screen.link, self.world_frames);
            self.camera = Camera { eye: eye + Vec3::Y * 1.2, rotation: Quat::from_rotation_y(-(-direction.z).atan2(direction.x) - std::f32::consts::FRAC_PI_2), ..Camera::default() };
            self.zone_fog = ZoneFog::default();
            self.characters.clear();
            natives::with_context(|ctx| ctx.actor_draws.clear());
        }
        // The pilot looks at what the last frame left and plays this one.
        if let Some(pilot) = &mut self.pilot {
            self.shots.queued.extend(pilot.take_shots().into_iter().map(PathBuf::from));
            pilot.run(&mut self.game, &mut self.piloted);
            for input in self.piloted.drain(..) {
                self.input.pilot(input);
            }
        }
        match session::step(&mut self.game, dt, self.world_frames) {
            session::Step::Held => {}
            session::Step::Ticked { loaded_save } => {
                self.world_frames += 1;
                self.reload |= loaded_save;
            }
        }
        if let Some((map, options)) = self.game.take_travel() {
            let begun = Instant::now();
            if session::names_level(&map) {
                self.travel_start = Some(begun);
            }
            self.reload |= session::travel(&mut self.game, &map, &options);
        }
        // A replaced level is rebuilt next frame; nothing of this one is valid for it.
        if self.reload {
            return;
        }
        self.level.bake(&self.game, &mut self.store, &mut screen.link, self.world_frames);

        // Scheduled test commands, then script: input, PlayerTick, HUD and menus.
        p2game::viewport::set_size(w, h);
        let hooked = self.hooks.run(&mut self.game);
        self.shots.queued.extend(hooked.shots);
        let timed_out = self.timed.run(&self.game, self.started.elapsed().as_secs_f32());
        // `quit` / `exit` from the menus or the console.
        let quit = p2game::host::quit_requested();
        if quit && !shell.exiting() {
            println!("quit: exit requested by script, closing");
        }
        if hooked.exit || timed_out || quit {
            shell.exit();
        }
        let ui = Instant::now();
        let mut input = self.input.take();
        let mut cursor = self.input.cursor;
        if let Some(smoke) = &mut self.smoke {
            let (events, mouse) = smoke.input(&mut self.game, &screen.front, dt);
            (input.events, cursor) = (events, Some(mouse));
        }
        self.canvas.begin_frame(w as i32, h as i32, self.started.elapsed().as_secs_f32());
        let out = screen.front.frame(&mut self.game, FrameInput { events: &input.events, typed: &input.typed, mouse: cursor, width: w as i32, height: h as i32, dt });
        if let Some((x, y)) = out.mouse_warp {
            shell.warp_cursor(x, y);
        }
        if let Some(smoke) = &mut self.smoke {
            let wanted = smoke.after(&mut self.game, &screen.front, out.menu_up);
            self.shots.queued.extend(wanted.shots);
            if let Some(passed) = wanted.passed {
                self.status = i32::from(!passed);
                shell.exit();
            }
        }
        // While the focused window's game owns the mouse (first-person look) the cursor is locked
        // and hidden; menus, the console and losing focus release it.
        self.look = out.game_look && !out.captured;
        let grab = !self.automated && shell.focused() && self.look;
        if grab != self.grabbed {
            self.grabbed = grab;
            shell.grab(grab);
        }
        draw_scene_titles(w as i32, h as i32);
        add_sys_time("ui_frame", ui.elapsed().as_secs_f64() * 1000.0);

        // Camera: a running cutscene's, else the player's.
        let aspect = w as f32 / h as f32;
        if let Some(view) = p2game::cinema::cinema().and_then(|c| c.view.borrow().clone()) {
            let l = view.location;
            self.camera.eye = to_render([l.x, l.y, l.z]);
            self.camera.rotation = cinema_rotation(view.rotation);
            self.camera.fov = view.fov.unwrap_or(DEFAULT_FOV_DEG).clamp(1.0, 170.0).to_radians();
        } else {
            if let Some(pc) = self.game.player_controller
                && let Some((eye, rotation)) = player_camera(&mut self.game.world.vm, pc, out.game_look, out.player_view)
            {
                self.camera.eye = to_render(eye);
                self.camera.rotation = look_rotation(rotation);
            }
            self.camera.fov = player_fov(&self.game, aspect).unwrap_or(DEFAULT_FOV_DEG.to_radians());
        }
        if let Some(n) = self.view_npc.filter(|_| self.world_frames > 60)
            && let Some((location, rotation)) = self.characters.tracker.pick_npc(&self.game.world.vm, n)
        {
            self.view_npc = None;
            (self.camera.eye, self.camera.rotation) = facing(location, rotation);
        }

        self.script.log(self.world_frames, self.camera.eye, self.camera.rotation * Vec3::NEG_Z);
        if let Some((position, direction)) = self.script.at(self.world_frames) {
            (self.camera.eye, self.camera.rotation) = (position, looking_along(direction));
        }
        // The fog is that of the zone the camera is in.
        if let Some((c, start, end)) = self.zone_fog.update(&self.game, self.camera.eye) {
            self.camera.fog = (start, end, c.map(|v| v as f32 / 255.0));
        }
        if let Some((eye, target)) = self.effects.receive() {
            (self.camera.eye, self.camera.rotation) = (eye, looking_along(target - eye));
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
        // What the HUD script asked Canvas.DrawActor for: the view model and its camera.
        let host = self.game.host.clone();
        let draws = natives::with_context(|ctx| std::mem::take(&mut ctx.actor_draws));
        let Requests { view_model, statics } = firstperson::requests(&host, &mut self.game.world.vm, draws, false);
        let canvas_camera = natives::with_context(|ctx| ctx.camera);
        let (held_eye, forward, up) = camera_pose(&canvas_camera);
        let held_rotation = looking(forward, up);
        let overlay = |fov: f32| View::perspective(vertical_fov(fov, aspect), aspect, firstperson::NEAR, firstperson::FAR, Mat4::from_rotation_translation(held_rotation, held_eye));
        let mut held_meshes = Vec::new();
        let mut held_particles = Vec::new();
        let mut canvas_meshes = Vec::new();
        let view_model_shown = !view_model.is_empty() && std::env::var_os("P2GAME_NO_FP").is_none();
        if view_model_shown {
            self.characters.view_model(&host, &mut self.game.world.vm, &view_model, held_eye, &mut self.store, &mut screen.link, &mut held_meshes);
        }
        let held_view_proj = overlay(horizontal_fov(view_model.iter().map(|w| w.1), canvas_camera.fov));
        let canvas_wanted = canvas_requests(&self.game.world.vm, &statics);
        let canvas_view_proj = overlay(horizontal_fov(canvas_wanted.iter().map(|w| w.1), canvas_camera.fov));
        self.props.canvas_draws(&host.lib, &self.game.world.vm, &canvas_wanted, held_eye, &mut self.store, &mut screen.link, &mut canvas_meshes);
        {
            let player = self.game.player_controller;
            let vm = &self.game.world.vm;
            // The scene's geometry is of no use before the world is baked.
            if !self.level.waiting() {
                self.moved += self.level.scenery.follow(vm);
                self.level.scenery.draws(&view, time, min_radius, &mut meshes);
                self.props.sync(&host.lib, vm, player, &mut self.store, &mut screen.link);
                self.props.draws(&view, min_radius, &mut meshes);
            }
            self.characters.sync(&host, vm, &mut self.store, &mut screen.link);
            let own = OwnBody::hidden(vm, player, out.player_view);
            self.characters.draws(&host, vm, &view, own.as_ref(), &mut meshes);
            self.effects.draws(self.camera.eye, self.camera.rotation, (held_eye, held_rotation), &mut self.store, &mut screen.link, &mut particles, &mut held_particles);
        }
        let sky = self.level.scenery.sky(self.camera.rotation, self.camera.fov, aspect, time);
        let (db, items) = natives::with_context(|ctx| (ctx.db.clone(), std::mem::take(&mut ctx.canvas.items)));
        self.canvas.items = items;
        let hud = self.hud.draws(&mut screen.link, &mut self.canvas, &db);
        let collected = collect.elapsed();
        add_sys_time("collect", collected.as_secs_f64() * 1000.0);
        if let Some(done) = screen.link.wait() {
            finished(&mut self.stats, &mut self.shots, done, shell);
        }
        let waited = collect.elapsed() - collected;
        add_sys_time("gl_wait", waited.as_secs_f64() * 1000.0);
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
        let (sun_dir, sun_color) = light.directional(key_direction(canvas_camera.location, forward, up, light.sun_direction()));
        let env = Env { fog_start, fog_end, fog_color, ambient: light.ambient, sun_dir, sun_color };
        let unfogged = Env { fog_start: 1.0e8, fog_end: 2.0e8, fog_color: [0.0; 3], ..env };
        let mut cameras = Vec::new();
        if let Some((pos, view_proj, meshes)) = sky {
            cameras.push(CameraFrame { view_proj, pos, clear: Some(fog_color), fog: None, world: false, env: unfogged, meshes, particles: Vec::new() });
        }
        // The sky zone shows wherever the world does not cover it.
        let clear = (!self.level.scenery.has_sky()).then_some(fog_color);
        cameras.push(CameraFrame { view_proj, pos: camera.eye, clear, fog: Some(camera.fog), world: true, env, meshes, particles });
        // Over the world with fresh depth: the view model, then what the canvas draws in 3D.
        let over = |view_proj, meshes, particles| CameraFrame { view_proj, pos: held_eye, clear: None, fog: None, world: false, env: unfogged, meshes, particles };
        if view_model_shown {
            cameras.push(over(held_view_proj, held_meshes, held_particles));
        }
        if !canvas_meshes.is_empty() {
            cameras.push(over(canvas_view_proj, canvas_meshes, Vec::new()));
        }
        screen.link.send(Cmd::Frame(Box::new(Frame {
            size: (w, h),
            cameras,
            hud,
            hud_size: (self.canvas.size_x.max(1) as u32, self.canvas.size_y.max(1) as u32),
            grade: video::grade(&video::video()),
            capture: self.shots.capture(self.frames),
        })));
        // Inline, the frame is already drawn.
        if !screen.link.threaded()
            && let Some(done) = screen.link.wait()
        {
            finished(&mut self.stats, &mut self.shots, done, shell);
        }
        self.stats.record(collected, waited, screen.link.threaded());
        self.limiter.wait();
    }
}

/// Takes in the answer to a drawn frame, writing the pictures asked of it.
fn finished(stats: &mut FrameStats, shots: &mut Shots, done: Done, shell: &dyn Shell) {
    stats.drawn(&done);
    let Some((width, height, pixels)) = done.capture else { return };
    let Some((files, quit)) = shots.capturing.take() else { return };
    let pixels = top_down(&pixels, width);
    for path in files {
        match crate::draw::stats::save_png(&path, width, height, &pixels) {
            Ok(()) => println!("screenshot -> {}", path.display()),
            Err(e) => eprintln!("screenshot {}: {e}", path.display()),
        }
    }
    if quit {
        shell.exit();
    }
}

//! The frame reports in the log, which the benchmark scripts read: `hitch:` lines for slow frames,
//! the load times, and every 5 s the `script frame`, `frame` and `frametimes` lines. Shared by the
//! window frontends.

use p2game::boot::Game;
use std::time::Instant;

thread_local! {
    /// Milliseconds spent per part of the frontend's frame since the last report.
    static SYS_TIMES: std::cell::RefCell<Vec<(&'static str, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The same per part since the previous frame's slow-frame check (`hitch:` lines).
    static SYS_LAP: std::cell::RefCell<Vec<(&'static str, f64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(crate) fn add_sys_time(name: &'static str, ms: f64) {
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

/// What the reports remember between frames.
pub(crate) struct FrameReport {
    /// Cumulative game phase counters seen by the slow-frame log (`Game::lap`).
    lap_prev: Vec<f64>,
    /// Wall clock and thread CPU time at the previous slow-frame check.
    checked: Option<(Instant, f64)>,
    started: Instant,
    last_report: f64,
    /// Rendered frames since the last report.
    wall_frames: u64,
    interactive: bool,
    smooth: u32,
    smooth_travel: u32,
    /// Frame times (ms) since the last report, for the percentile/hitch line.
    dts: Vec<f32>,
}

impl Default for FrameReport {
    fn default() -> Self {
        FrameReport { lap_prev: Vec::new(), checked: None, started: Instant::now(), last_report: 0.0, wall_frames: 0, interactive: false, smooth: 0, smooth_travel: 0, dts: Vec::new() }
    }
}

impl FrameReport {
    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Counts a rendered frame that took `dt` seconds.
    pub(crate) fn frame(&mut self, dt: f32) {
        self.wall_frames += 1;
        if self.interactive {
            self.dts.push(dt * 1000.0);
        }
    }

    /// Slow frames name what the game was busy with (`P2GAME_HITCH_MS`, default 80, 0 = off): when
    /// the phases do not add up to the frame, the rest was rendering, asset upload or the GL thread.
    pub(crate) fn hitch(&mut self, game: &Game, dt: f32, script_frame: u64) {
        let lap = game.lap(&mut self.lap_prev);
        static HITCH: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        let limit = *HITCH.get_or_init(|| std::env::var("P2GAME_HITCH_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(80.0));
        let dt = dt * 1000.0;
        // Wall clock between this check and the previous one, and the thread's CPU time over the same span: a long frame
        // whose CPU time is short was waiting (or descheduled), one whose wall time is short only has a lying `dt`.
        let now = Instant::now();
        let cpu = thread_cpu_ms();
        let (wall_ms, cpu_ms) = self.checked.replace((now, cpu)).map_or((0.0, 0.0), |(t, c)| ((now - t).as_secs_f64() * 1000.0, cpu - c));
        // Triggered by the wall clock between two checks, not by the engine's frame delta: the phase and part counters
        // below span check to check, which a delta measured elsewhere in the frame does not.
        if self.interactive && limit > 0.0 && wall_ms > limit as f64 {
            let sum: f64 = lap.iter().map(|p| p.1).sum();
            let list = lap.iter().filter(|p| p.1 >= 0.5).map(|(n, ms)| format!("{n} {ms:.1}")).collect::<Vec<_>>().join("  ");
            let sys = SYS_LAP.with(|t| std::mem::take(&mut *t.borrow_mut()));
            let sys_list = sys.iter().filter(|p| p.1 >= 3.0).map(|(n, ms)| format!("{n} {ms:.0}")).collect::<Vec<_>>().join("  ");
            println!("hitch: frame {script_frame} wall {wall_ms:.0} ms (thread cpu {cpu_ms:.0}, frame dt {dt:.0}), game phases {sum:.1} ms [{list}]  systems [{sys_list}]");
        } else {
            SYS_LAP.with(|t| t.borrow_mut().clear());
        }
    }

    /// Load time: the first of 10 consecutive frames under 50 ms after the scene exists counts as
    /// the first interactive frame (GPU uploads and pipeline compiles stall the frames before it).
    /// True on the frame that is found to be it.
    pub(crate) fn loading(&mut self, dt: f32, script_frame: u64, since_boot: f32) -> bool {
        if self.interactive || script_frame == 0 {
            return false;
        }
        if std::env::var_os("P2GAME_BOOT_TIMING").is_some() {
            println!("load: frame {script_frame} took {:.1} ms ({since_boot:.2} s since boot)", dt * 1000.0);
        }
        self.smooth = if dt < 0.05 { self.smooth + 1 } else { 0 };
        if self.smooth != 10 {
            return false;
        }
        self.interactive = true;
        println!("load: first interactive frame {since_boot:.2} s after boot (script frame {script_frame})");
        true
    }

    /// Reports how long the travel begun at `travel` took, once frames are smooth again.
    pub(crate) fn travelling(&mut self, travel: &mut Option<Instant>, dt: f32, script_frame: u64) {
        let Some(t) = *travel else { return };
        if std::env::var_os("P2GAME_BOOT_TIMING").is_some() {
            println!("load: travel frame {script_frame} took {:.1} ms ({:.2} s since travel)", dt * 1000.0, t.elapsed().as_secs_f32());
        }
        self.smooth_travel = if dt < 0.05 { self.smooth_travel + 1 } else { 0 };
        if self.smooth_travel == 10 {
            println!("load: travel to first interactive frame {:.2} s", t.elapsed().as_secs_f32());
            *travel = None;
            self.smooth_travel = 0;
        }
    }

    /// Every 5 s (or when `now`): the seconds since the last report.
    pub(crate) fn due(&mut self, now: bool) -> Option<f64> {
        let at = self.now();
        if !now && at - self.last_report <= 5.0 {
            return None;
        }
        let span = at - self.last_report;
        self.last_report = at;
        Some(span)
    }

    /// The `script frame`, `frame` and `frametimes` lines of the `span` seconds gone by; `moved`:
    /// transforms the frontend took over from script so far.
    pub(crate) fn print(&mut self, game: &mut Game, span: f64, script_frame: u64, moved: u64) {
        let vm = &game.world.vm;
        println!(
            "script frame {script_frame}  live actors {}  transforms synced {moved}  missing-native calls {}  script errors {}  nav stuck {} deflect {}",
            game.live_actors(),
            vm.missing_natives.values().sum::<u64>(),
            vm.script_errors.values().sum::<u64>(),
            p2game::physics::NAV_STUCK.with(|c| c.get()),
            p2game::physics::NAV_DEFLECT.with(|c| c.get())
        );
        // Frame time split: game phases (script, anim, each frame hook) vs the whole frame.
        let frame_ms = span * 1000.0 / self.wall_frames.max(1) as f64;
        self.wall_frames = 0;
        let phases = game.take_frame_times();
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
        script_profile_report(&mut game.world.vm, frames);
        // Frame-time distribution since the last report (smoothness / hitches).
        if !self.dts.is_empty() {
            let mut d = std::mem::take(&mut self.dts);
            d.sort_by(f32::total_cmp);
            let pct = |p: f32| d[((d.len() - 1) as f32 * p).round() as usize];
            let over = |ms: f32| d.iter().filter(|&&x| x > ms).count();
            println!("frametimes: n {} p50 {:.1} p95 {:.1} p99 {:.1} max {:.1} ms, over 25 ms {} over 33 ms {} over 50 ms {}", d.len(), pct(0.5), pct(0.95), pct(0.99), d[d.len() - 1], over(25.0), over(33.3), over(50.0));
        }
    }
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

/// CPU time of this thread, ms (Linux; elsewhere 0).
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

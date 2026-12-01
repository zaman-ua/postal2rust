//! Benchmark: boot a map with every placed actor and time `tick_world`.
//!
//! `cargo run --release -p p2game --no-default-features --example tick_bench -- [map] [frames] [--profile] [--sizes]`
//! (default suburbs-3, 300 frames). Reports load and begin-play time, per-frame times (mean, p50,
//! p95, max; the first frames include one-off work such as class loading), and VM throughput.
//! Times are thread CPU time, so other processes on the machine do not inflate them; wall time is
//! printed too. A calibration loop (a native call on an empty VM) shows the machine's state.

use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::game_root;
use p2game::level::World;
use std::sync::Arc;
use std::time::Instant;

/// The Windows system heap slows down sharply after the interpreter's many short-lived mixed-size
/// allocations (10x and more on the calibration loop); mimalloc does not.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// CPU time used by this thread, in seconds.
#[cfg(windows)]
fn thread_cpu() -> f64 {
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct FileTime {
        lo: u32,
        hi: u32,
    }
    unsafe extern "system" {
        fn GetCurrentThread() -> isize;
        fn GetThreadTimes(h: isize, c: *mut FileTime, e: *mut FileTime, k: *mut FileTime, u: *mut FileTime) -> i32;
    }
    let (mut c, mut e, mut k, mut u) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
    unsafe { GetThreadTimes(GetCurrentThread(), &mut c, &mut e, &mut k, &mut u) };
    let t = |f: FileTime| ((f.hi as u64) << 32 | f.lo as u64) as f64 * 1e-7;
    t(k) + t(u)
}

/// CPU time used by this thread, in seconds (`CLOCK_THREAD_CPUTIME_ID`).
#[cfg(target_os = "linux")]
fn thread_cpu() -> f64 {
    #[repr(C)]
    struct Timespec {
        sec: std::ffi::c_long,
        nsec: std::ffi::c_long,
    }
    unsafe extern "C" {
        fn clock_gettime(clk: i32, tp: *mut Timespec) -> i32;
    }
    const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
    let mut ts = Timespec { sec: 0, nsec: 0 };
    let r = unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(r, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID) failed");
    ts.sec as f64 + ts.nsec as f64 * 1e-9
}

/// No per-thread CPU clock wired up here: fall back to wall time since the first call.
#[cfg(not(any(windows, target_os = "linux")))]
fn thread_cpu() -> f64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// One measured frame (a separate symbol: `valgrind --toggle-collect=tick_bench::bench_tick`).
#[inline(never)]
fn bench_tick(game: &mut Game) {
    game.tick(1.0 / 30.0);
}

/// Nanoseconds per native call on an empty VM (CPU time).
fn calibrate(system: &std::path::Path) -> f64 {
    let mut cv = uscript::vm::Vm::new(system).expect("vm");
    let object = cv.find_class("Core", "Object").unwrap();
    let t = thread_cpu();
    for i in 0..200_000 {
        cv.call(object, None, "Less_IntInt", vec![uscript::vm::Value::Int(i), uscript::vm::Value::Int(5)]).unwrap();
    }
    (thread_cpu() - t) * 1e9 / 200_000.0
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let map = a.first().filter(|s| !s.starts_with("--")).cloned().unwrap_or_else(|| "suburbs-3".into());
    let frames: usize = a.get(1).and_then(|s| s.parse().ok()).unwrap_or(300);
    let root = game_root(None);
    let calib0 = calibrate(&root.join("System"));
    let cfg = BootConfig::load(&root.join("System")).expect("ini");
    let c0 = thread_cpu();
    // Physics as in the game (main.rs): without it pawns never move and AI keeps re-planning
    // routes (FindRandomDest dominated the old numbers).
    if std::env::var_os("P2_BENCH_NO_PHYSICS").is_none() {
        p2game::host::register_level_hook(p2game::physics::level_hook);
    }
    let mut world = World::new(cfg).expect("vm");
    let path = world.files.path(&map).cloned().expect("map not found");
    let pkg = Arc::new(upkg::Package::open(&path).expect("open map"));
    let level = world.load_level(pkg);
    let actors = level.actors.len();
    let t_load = thread_cpu() - c0;
    // `P2_BENCH_URL="?Game=GameTypes.GameSinglePlayer?SetDay=1"`: the options the windowed game's
    // scripted runs use (classic week, Monday) instead of the map's default game.
    let url = std::env::var("P2_BENCH_URL").unwrap_or_default();
    let game_class = p2game::boot::url_option(&url, "Game");
    let mut game = Game::new(world, level, game_class.as_deref());
    let c1 = thread_cpu();
    game.begin_play(&url);
    game.drain_log(false);
    let t_begin = thread_cpu() - c1;
    // `P2_BENCH_LOAD=N` (with `P2_USER_DIR` holding `Save/SaveN.usa`): load that save before the warm-up, so the
    // bench runs the state a player actually reached (travel included).
    if let Some(n) = std::env::var("P2_BENCH_LOAD").ok().and_then(|s| s.parse::<i32>().ok()) {
        p2game::save::request_load(n);
        for l in p2game::save::process_requests(&mut game) {
            println!("load: {l}");
        }
        game.drain_log(false);
        if let Some((map, opts)) = game.take_travel() {
            println!("load: travel {map}{opts}");
            game.travel(&map, &opts);
            game.drain_log(false);
        }
    }
    let vm = &mut game.world.vm;
    if a.iter().any(|x| x == "--sizes") {
        let cells: usize = vm.objects.iter().map(|o| o.slots.len()).sum();
        println!("vm: {} objects ({cells} slot cells), {} classes", vm.objects.len(), vm.classes.len());
    }
    vm.profile = a.iter().any(|x| x == "--profile");
    // `P2_BENCH_WARMUP=N`: N untimed frames first (the opening frames re-plan every AI route
    // and look up every function once; steady play is what the board runs).
    let warmup: usize = std::env::var("P2_BENCH_WARMUP").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    for _ in 0..warmup {
        game.tick(1.0 / 30.0);
        game.world.vm.log.clear();
    }
    let vm = &mut game.world.vm;
    let (s0, k0, n0) = (vm.steps_total, vm.calls_total, vm.native_calls_total);
    let mut ms = Vec::with_capacity(frames);
    let wall = Instant::now();
    let cpu = thread_cpu();
    for _ in 0..frames {
        // Thread CPU time has ~15.6 ms resolution on Windows, so single frames use wall time;
        // the CPU total below is the load-independent figure.
        let f = Instant::now();
        bench_tick(&mut game);
        ms.push(f.elapsed().as_secs_f64() * 1000.0);
        game.world.vm.log.clear();
    }
    let total = thread_cpu() - cpu;
    let wall = wall.elapsed().as_secs_f64();
    let calib = calibrate(&game.world.vm.system_dir);
    let vm = &game.world.vm;
    let (steps, calls, natives) = (vm.steps_total - s0, vm.calls_total - k0, vm.native_calls_total - n0);
    let warm: Vec<f64> = ms.iter().skip(frames.min(10)).copied().collect();
    let mut sorted = if warm.is_empty() { ms.clone() } else { warm.clone() };
    sorted.sort_by(|x, y| x.partial_cmp(y).unwrap());
    let pct = |p: f64| sorted[((sorted.len() as f64 - 1.0) * p) as usize];
    println!("map {map}: {actors} actors, load {t_load:.2}s CPU, begin-play {t_begin:.2}s CPU, {} live actors", game.live_actors());
    println!(
        "tick: {frames} frames, {total:.2}s CPU = {:.2} ms/frame ({wall:.2}s wall); wall per frame: first {:.2} ms; frames 10+: mean {:.3} ms  p50 {:.3}  p95 {:.3}  max {:.3}",
        total * 1000.0 / frames as f64,
        ms[0],
        sorted.iter().sum::<f64>() / sorted.len() as f64,
        pct(0.5),
        pct(0.95),
        sorted[sorted.len() - 1]
    );
    println!(
        "per frame: {:.0} statements, {:.0} calls ({:.0} native); throughput {:.2} M statements/s, {:.2} M calls/s",
        steps as f64 / frames as f64,
        calls as f64 / frames as f64,
        natives as f64 / frames as f64,
        steps as f64 / total / 1e6,
        calls as f64 / total / 1e6
    );
    println!("calibration: {calib0:.1} ns per native call on an empty VM before, {calib:.1} after");
    // Game state after the run (live actors: class, location, velocity, state): equal between
    // two builds means an optimisation did not change what the game did.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |x: u64| h = (h ^ x).wrapping_mul(0x0100_0000_01b3);
    for &o in &vm.actors {
        if vm.objects[o].deleted {
            continue;
        }
        mix(o as u64);
        mix(vm.objects[o].class as u64);
        for c in vm.actor_loc(o) {
            mix(c.to_bits() as u64);
        }
        if let Some(v) = vm.get_prop(o, "Velocity") {
            for c in v.as_vec() {
                mix(c.to_bits() as u64);
            }
        }
        for b in vm.state_name(o).bytes() {
            mix(b as u64);
        }
    }
    println!("state hash {h:016x} ({} live actors)", game.live_actors());
    let mut errs: Vec<_> = vm.script_errors.iter().collect();
    errs.sort_by(|a, b| b.1.cmp(a.1));
    println!("script errors: {} distinct", errs.len());
    for (e, n) in errs.iter().take(5) {
        println!("  {n:>7}  {e}");
    }
    if vm.profile {
        for (title, m) in [("events", &vm.profile_events), ("natives", &vm.profile_natives)] {
            let mut v: Vec<_> = m.iter().collect();
            v.sort_by(|a, b| b.1.1.partial_cmp(&a.1.1).unwrap());
            println!("top {title} by inclusive wall time:");
            for (k, (n, s)) in v.iter().take(15) {
                println!("  {:>9.1} ms {n:>8} calls  {k}", s * 1000.0);
            }
        }
    }
}

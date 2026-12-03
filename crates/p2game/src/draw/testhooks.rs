//! Test hooks of the window frontends, driven from the environment by script frame:
//! `P2GAME_EXEC="60:PackNHeat;80:SwitchWeapon 2"` runs commands, `P2GAME_PROBE=frame` prints the
//! weapon/inventory state at that frame (and every 60 after), `P2GAME_SHOTS="200:out/a.png"` takes
//! screenshots and `P2GAME_EXIT=frame` quits.

use p2game::boot::Game;
use p2game::frontend::exec_command;
use uscript::vm::{ObjId, Value, Vm};

thread_local! {
    /// Pawns spawned by P2GAME_EXEC commands, reported every 10 frames (TRACK lines).
    static TRACKED: std::cell::RefCell<Vec<ObjId>> = const { std::cell::RefCell::new(Vec::new()) };
    /// First actor index after the tracked spawn: every 60 frames the visible actors spawned since
    /// are listed (TRACKNEW lines: dropped weapons, gibs, effects).
    static TRACK_FROM: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Scripted/automated runs drive input themselves; never grab the user's real mouse there
/// (`P2GAME_GRAB=1` forces the lock on for tests of the lock itself).
pub(crate) fn automated_input() -> bool {
    if std::env::var_os("P2GAME_GRAB").is_some() {
        return false;
    }
    ["P2GAME_NO_GRAB", "P2GAME_EXEC", "P2GAME_PILOT", "P2GAME_REAL", "P2GAME_HOLD", "P2GAME_SHOTS", "P2GAME_EXIT", "P2GAME_DEMO_GOTO", "P2GAME_DEMO_LOOK"].iter().any(|v| std::env::var_os(v).is_some())
}

/// The timed options of a run: `--travel-after SECS URL[,URL2,...]` requests a level change every
/// SECS seconds, through the list in order (load/travel stress and leak test); `--profile-secs N`
/// ends the run after N seconds (the frame reports come every 5 s).
pub(crate) struct TimedRun {
    every: f32,
    travels: Vec<String>,
    /// Travels requested so far.
    travelled: usize,
    length: Option<f32>,
}

impl TimedRun {
    pub(crate) fn from_args() -> TimedRun {
        let args: Vec<String> = std::env::args().collect();
        let after = |name: &str, n: usize| args.iter().position(|a| a == name).and_then(|i| args.get(i + n));
        let every = after("--travel-after", 1).and_then(|s| s.parse::<f32>().ok());
        let travels = match (every, after("--travel-after", 2)) {
            (Some(_), Some(urls)) => urls.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect(),
            _ => Vec::new(),
        };
        TimedRun { every: every.unwrap_or(0.0), travels, travelled: 0, length: after("--profile-secs", 1).and_then(|s| s.parse().ok()) }
    }

    /// Call once per frame with the seconds the window has been running: requests the travel that
    /// is due and returns true when the run is over.
    pub(crate) fn run(&mut self, game: &Game, elapsed: f32) -> bool {
        if let Some(url) = self.travels.get(self.travelled)
            && elapsed > self.every * (self.travelled + 1) as f32
        {
            *game.host.pending_travel.borrow_mut() = Some(url.clone());
            self.travelled += 1;
        }
        self.length.is_some_and(|l| elapsed > l)
    }
}

/// What the hooks ask of the window this frame.
#[derive(Default)]
pub(crate) struct Wanted {
    pub shots: Vec<std::path::PathBuf>,
    pub exit: bool,
}

#[derive(Default)]
pub(crate) struct TestHooks {
    frame: u32,
    last: String,
    seen_log: usize,
}

impl TestHooks {
    /// Call once per frame, before the interface script runs.
    pub(crate) fn run(&mut self, game: &mut Game) -> Wanted {
        let mut wanted = Wanted::default();
        self.frame += 1;
        let f = self.frame;
    if let Ok(spec) = std::env::var("P2GAME_SHOTS") {
        for item in spec.split(';') {
            if let Some((n, path)) = item.split_once(':') {
                if n.trim().parse::<u32>().ok() == Some(f) {
                    let vm = &game.world.vm;
                    let t = vm.level.and_then(|l| vm.get_prop(l, "TimeSeconds")).map(|t| t.as_float()).unwrap_or(0.0);
                    println!("SHOT {path} at frame {f} t={t:.2}");
                    wanted.shots.push(path.trim().into());
                }
            }
        }
    }
    // Scripted runs always end: at or after frame P2GAME_EXIT, and after P2GAME_EXIT_SECS of wall
    // time (default 120 s whenever P2GAME_SHOTS or P2GAME_EXIT is set) so a run whose frame count
    // stalls (loading, a paused map screen) never leaves the window open.
    let exit_frame = std::env::var("P2GAME_EXIT").ok().and_then(|s| s.trim().parse::<u32>().ok());
    let automated = exit_frame.is_some() || std::env::var_os("P2GAME_SHOTS").is_some();
    let limit = std::env::var("P2GAME_EXIT_SECS").ok().and_then(|s| s.trim().parse::<f32>().ok()).or(automated.then_some(120.0));
    static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let started = *STARTED.get_or_init(std::time::Instant::now);
    let over_time = limit.is_some_and(|l| started.elapsed().as_secs_f32() > l);
    if exit_frame.is_some_and(|e| f >= e) || over_time {
        if over_time {
            println!("EXIT: wall-time limit {:.0} s reached at frame {f}", limit.unwrap_or(0.0));
        }
        wanted.exit = true;
    }
    let Some(pc) = game.player_controller else { return wanted };
    let anim_host = game.host.clone();
    let vm = &mut game.world.vm;
    // Pawns spawned by EXEC commands: position, state and physics every 10 frames.
    TRACKED.with(|t| {
        if f % 10 == 0 {
            for &a in t.borrow().iter() {
                let c = vm.get_prop(a, "Controller").and_then(|c| c.as_obj());
                println!("TRACK@{f} t={:.2} {} deleted {} at {:?} phys {:?} health {:?} ctrl {:?}", vm.level.and_then(|l| vm.get_prop(l, "TimeSeconds")).map(|t| t.as_float()).unwrap_or(0.0), vm.object_name(a), vm.objects[a].deleted, vm.actor_loc(a), vm.get_prop(a, "Physics"), vm.get_prop(a, "Health"), c.map(|c| vm.state_name(c)));
            }
        }
        let from = TRACK_FROM.with(|t| t.get());
        if f % 60 == 0 && from != usize::MAX {
            for &a in vm.actors.iter().skip(from) {
                let hidden = vm.get_prop(a, "bHidden").is_some_and(|v| v.as_bool());
                if vm.objects[a].deleted || (hidden && std::env::var_os("P2GAME_TRACK_HIDDEN").is_none()) {
                    continue;
                }
                let dt = vm.get_prop(a, "DrawType").map(|v| v.as_int()).unwrap_or(0);
                if dt == 0 {
                    continue;
                }
                let mesh = vm.get_prop(a, "StaticMesh").or_else(|| vm.get_prop(a, "Mesh")).and_then(|v| v.as_resource().map(|s| s.to_string()));
                println!("TRACKNEW@{f} {} DrawType {dt} hidden {hidden} mesh {mesh:?} at {:?} rot {:?} phys {:?} base {:?} owner {:?}", vm.object_name(a), vm.actor_loc(a), vm.actor_rot(a), vm.get_prop(a, "Physics"), vm.get_prop(a, "Base").and_then(|v| v.as_obj()).map(|o| vm.object_name(o)), vm.get_prop(a, "Owner").and_then(|v| v.as_obj()).map(|o| vm.object_name(o)));
            }
        }
    });
    if std::env::var("P2GAME_FP_TRACE").is_ok() {
        // Report pawn health changes (and the controller state), with recent log lines.
        let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj());
        let h = pawn.and_then(|p| vm.get_prop(p, "Health")).map(|v| v.as_int());
        let st = vm.state_name(pc);
        let weap = pawn.and_then(|p| vm.get_prop(p, "Weapon")).and_then(|v| v.as_obj());
        let pend = pawn.and_then(|p| vm.get_prop(p, "PendingWeapon")).and_then(|v| v.as_obj());
        let wkey = weap.map(|w| format!("{} {} latent {:?}", vm.object_name(w), vm.state_name(w), vm.objects[w].exec.latent.as_ref().map(|l| l.name.clone())));
        let key = format!("{h:?} {st} | {wkey:?} pending {:?}", pend.map(|p| vm.object_name(p)));
        if self.last != key {
            let lt = pawn.and_then(|p| vm.get_prop(p, "LastDamageType")).cloned();
            let loc = pawn.and_then(|p| vm.get_prop(p, "Location")).map(|v| v.as_vec());
            println!("HEALTH@{f} {key} lastdamage {lt:?} loc {loc:?} pawn {:?}", pawn.map(|p| vm.object_name(p)));
            self.last = key;
        }
        // Every new log line (minus Accessed None noise) with its frame.
        let n = vm.log.len();
        let skip = if self.seen_log <= n { self.seen_log } else { 0 };
        for l in vm.log.iter().skip(skip).filter(|l| !l.contains("Accessed None")) {
            println!("   .{f} {l}");
        }
        self.seen_log = n;
    }
    if std::env::var_os("P2GAME_ANIM_TRACE").is_some() {
        let host = &anim_host;
        // Player weapon / pawn channel-0 anim: logs each sequence start and end with wall time,
        // so durations can be compared with frames / rate from the ukx.
        let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj());
        let weap = pawn.and_then(|p| vm.get_prop(p, "Weapon")).and_then(|v| v.as_obj());
        let now = vm.level.and_then(|l| vm.get_prop(l, "TimeSeconds")).map(|t| t.as_float()).unwrap_or(0.0);
        thread_local! { static ANIM_LAST: std::cell::RefCell<std::collections::HashMap<&'static str, (String, f32)>> = Default::default(); }
        for (tag, a) in [("weap", weap), ("pawn", pawn)] {
            let Some(a) = a else { continue };
            let ch = uscript::host::Host::anim_channel(&**host, vm, a, 0);
            let key = ch.as_ref().map(|c| format!("{} {}", c.sequence, c.playing)).unwrap_or_default();
            ANIM_LAST.with(|m| {
                let mut m = m.borrow_mut();
                let e = m.entry(tag).or_insert((String::new(), 0.0));
                if e.0 != key {
                    if let Some(c) = &ch {
                        println!("ANIM {tag} {} {:.3} {} -> {} rate {:.3}/s frame {:.2} (prev lasted {:.3}s)", vm.object_name(a), now, e.0, key, c.rate, c.frame, now - e.1);
                    }
                    *e = (key, now);
                }
            });
        }
    }
    if let Ok(spec) = std::env::var("P2GAME_EXEC") {
        for item in spec.split(';') {
            let Some((n, cmd)) = item.split_once(':') else { continue };
            if n.trim().parse::<u32>().ok() == Some(f) {
                // `@menu Choice`: print the on-screen centre of the open shell menu's control
                // `Choice` (for P2GAME_REAL cursor/click steps).
                if let Some(choice) = cmd.trim().strip_prefix("@menu ") {
                    let root = vm.get_prop(pc, "Player").and_then(|v| v.as_obj()).and_then(|p| vm.get_prop(p, "InteractionMaster")).and_then(|v| v.as_obj()).and_then(|m| vm.get_prop(m, "BaseMenu")).and_then(|v| v.as_obj());
                    let menu = root.and_then(|r| vm.get_prop(r, "MyMenu")).and_then(|v| v.as_obj());
                    let c = {
                        let ch = choice.trim();
                        let (name, idx) = match ch.split_once('[') {
                            Some((n, i)) => (n, i.trim_end_matches(']').parse::<usize>().ok()),
                            None => (ch, None),
                        };
                        let v = menu.and_then(|m| vm.get_prop(m, name)).cloned();
                        match (v, idx) {
                            (Some(Value::Array(a)), Some(i)) => a.get(i).and_then(|v| v.as_obj()),
                            (Some(v), None) => v.as_obj(),
                            _ => None,
                        }
                    };
                    if let (Some(root), Some(c)) = (root, c) {
                        let g = |o: ObjId, n: &str| vm.get_prop(o, n).map(|v| v.as_float()).unwrap_or(0.0);
                        let (mut x, mut y) = (g(c, "WinWidth") / 2.0, g(c, "WinHeight") / 2.0);
                        let mut p = Some(c);
                        while let Some(o) = p.filter(|&o| o != root) {
                            x += g(o, "WinLeft");
                            y += g(o, "WinTop");
                            p = vm.get_prop(o, "ParentWindow").and_then(|v| v.as_obj());
                        }
                        let s = Some(g(root, "GUIScale")).filter(|s| *s > 0.0).unwrap_or(1.0);
                        println!("MENU@{f} {} {choice} at {:.0},{:.0}", menu.map(|m| vm.object_name(m)).unwrap_or_default(), x * s, y * s);
                    } else {
                        println!("MENU@{f} no {choice} (menu {:?})", menu.map(|m| vm.object_name(m)));
                    }
                    continue;
                }
                // `?Actor Prop,Prop..`: print props of the actor (name/tag/class; `pc` = player
                // controller, `pawn` = its pawn), following object values one level by name.
                if let Some(rest) = cmd.trim().strip_prefix('?') {
                    // `?inv`: the player pawn's inventory chain (class group/offset).
                    if rest.trim() == "inv" {
                        let mut it = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj()).and_then(|p| vm.get_prop(p, "Inventory")).and_then(|v| v.as_obj());
                        let mut out = Vec::new();
                        while let Some(i) = it.filter(|_| out.len() < 200) {
                            let g = |n: &str| vm.get_prop(i, n).map(|v| v.as_int()).unwrap_or(-1);
                            out.push(format!("{}({},{})", vm.classes[vm.objects[i].class].name, g("InventoryGroup"), g("GroupOffset")));
                            it = vm.get_prop(i, "Inventory").and_then(|v| v.as_obj());
                        }
                        println!("PROBE@{f} inv: {}", out.join(" "));
                        continue;
                    }
                    // `?near X,Y,Z R`: actors (non-hidden or with collision) within R of a point.
                    if let Some(a) = rest.strip_prefix("near ") {
                        let (p, r) = a.split_once(' ').unwrap_or((a, "200"));
                        let v: Vec<f32> = p.split(',').filter_map(|s| s.trim().parse().ok()).collect();
                        let r: f32 = r.trim().parse().unwrap_or(200.0);
                        if v.len() == 3 {
                            for &x in vm.actors.iter().filter(|&&x| !vm.objects[x].deleted) {
                                let l = vm.actor_loc(x);
                                let d = ((l[0] - v[0]).powi(2) + (l[1] - v[1]).powi(2) + (l[2] - v[2]).powi(2)).sqrt();
                                if d <= r {
                                    let n = |p: &str| vm.get_prop(x, p).map(|v| format!("{v:?}")).unwrap_or_default();
                                    println!("PROBE@{f} near: {} ({}) [{}] at {l:?} d {d:.0} tag {} attach {} base {} collide {}", vm.object_name(x), vm.classes[vm.objects[x].class].name, vm.state_name(x), n("Tag"), n("AttachTag"), n("Base"), n("bCollideActors"));
                                }
                            }
                        }
                        continue;
                    }
                    let (who, props) = rest.split_once(' ').unwrap_or((rest, ""));
                    let target = match who {
                        "pc" => Some(pc),
                        "pawn" => vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj()),
                        k => p2game::demo::find_actor(vm, k).or_else(|| (0..vm.objects.len()).find(|&o| !vm.objects[o].deleted && vm.object_name(o).eq_ignore_ascii_case(k))),
                    };
                    if let Some(o) = target {
                        let vals: Vec<String> = props
                            .split(',')
                            .filter(|p| !p.is_empty())
                            .map(|p| {
                                let v = vm.get_prop(o, p.trim()).cloned();
                                let s = match v.as_ref().and_then(|v| v.as_obj()) {
                                    Some(x) => format!("{} [{}] at {:?}", vm.object_name(x), vm.state_name(x), vm.actor_loc(x)),
                                    None => format!("{v:?}"),
                                };
                                format!("{p}={s}")
                            })
                            .collect();
                        println!("PROBE@{f} {} [{}] at {:?}: {}", vm.object_name(o), vm.state_name(o), vm.actor_loc(o), vals.join("  "));
                    } else {
                        println!("PROBE@{f} {who}: not found");
                    }
                    continue;
                }
                // `@Prop Func`: call Func on the object in the controller's property Prop.
                if let Some(rest) = cmd.trim().strip_prefix('@') {
                    let (prop, func) = rest.split_once(' ').unwrap_or((rest, ""));
                    if let Some(o) = vm.get_prop(pc, prop).and_then(|v| v.as_obj()) {
                        let n0 = vm.log.len();
                        let r = vm.call_event(o, func.trim(), vec![]);
                        println!("EXEC@{f} {}.{func} -> {r:?}", vm.object_name(o));
                        for l in vm.log.iter().skip(n0).take(10) {
                            println!("   | {l}");
                        }
                    }
                    continue;
                }
                let n0 = vm.log.len();
                let e0: u64 = vm.script_errors.values().sum();
                let n_actors = vm.actors.len();
                let ok = exec_command(vm, pc, cmd.trim());
                let e1: u64 = vm.script_errors.values().sum();
                println!("EXEC@{f} {cmd} -> {ok} (script errors +{})", e1 - e0);
                // Actors the command spawned (Summon etc.), with where they ended up.
                for &a in vm.actors.iter().skip(n_actors).take(8) {
                    if !vm.objects[a].deleted {
                        println!("   spawned {} at {:?}", vm.object_name(a), vm.actor_loc(a));
                        if vm.class_is_a(vm.objects[a].class, "Pawn") || vm.class_is_a(vm.objects[a].class, "KActor") {
                            TRACKED.with(|t| t.borrow_mut().push(a));
                            TRACK_FROM.with(|t| t.set(n_actors));
                        }
                    }
                }
                if std::env::var("P2GAME_FP_TRACE").is_ok() {
                    let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj());
                    let pend = pawn.and_then(|p| vm.get_prop(p, "PendingWeapon")).and_then(|v| v.as_obj());
                    println!("   pending after exec: {:?} pc state {} errors {:?}", pend.map(|o| vm.object_name(o)), vm.state_name(pc), vm.script_errors.iter().filter(|(_, n)| **n > 0).take(8).collect::<Vec<_>>());
                    let mut cur = pawn.and_then(|p| vm.get_prop(p, "Inventory")).and_then(|v| v.as_obj());
                    while let Some(i) = cur {
                        let cn = vm.classes[vm.objects[i].class].name.clone();
                        if cn == "PistolWeapon" {
                            let r = vm.call_event(i, "HasAmmo", vec![]);
                            let rank = vm.call_event(i, "GetRank", vec![]);
                            println!("   PistolWeapon HasAmmo {r:?} GetRank {rank:?} state {} group {:?}", vm.state_name(i), vm.get_prop(i, "InventoryGroup"));
                        }
                        cur = vm.get_prop(i, "Inventory").and_then(|v| v.as_obj());
                    }
                }
                for l in vm.log.iter().skip(n0).take(20) {
                    println!("   | {l}");
                }
            }
        }
    }
    if std::env::var("P2GAME_PROBE").ok().and_then(|s| s.parse::<u32>().ok()).is_some_and(|p| p == f || (f > p && (f - p) % 60 == 0 && f < p + 600)) {
        probe(&game.world.vm, Some(&game.host), pc, f);
    }
    // `P2GAME_POS_EVERY=N`: the player's position, yaw/pitch, physics and map every N frames
    // (for scripting real-input walks).
    if let Some(n) = std::env::var("P2GAME_POS_EVERY").ok().and_then(|s| s.parse::<u32>().ok()).filter(|n| *n > 0) {
        if f % n == 0 {
            let vm = &game.world.vm;
            let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj()).filter(|&p| !vm.objects[p].deleted);
            let r = vm.get_prop(pc, "Rotation").map(|v| v.as_rot()).unwrap_or_default();
            let (l, v) = pawn.map(|p| (vm.actor_loc(p), vm.get_prop(p, "Velocity").map(|v| v.as_vec()).unwrap_or_default())).unwrap_or_default();
            println!(
                "POS@{f} map {} loc {:.0} {:.0} {:.0} yaw {} pitch {} speed {:.0} pc {} pawn {:?} interp {:?}/{:?} aTurn {:?} vt {:?}",
                game.host.map_name.borrow(),
                l[0],
                l[1],
                l[2],
                (r[1] & 0xffff),
                r[0] as i16,
                (v[0] * v[0] + v[1] * v[1]).sqrt(),
                vm.state_name(pc),
                pawn.map(|p| vm.state_name(p)),
                vm.get_prop(pc, "bInterpolating").map(|v| v.as_bool()),
                pawn.and_then(|p| vm.get_prop(p, "bInterpolating")).map(|v| v.as_bool()),
                vm.get_prop(pc, "PlayerInput").and_then(|v| v.as_obj()).and_then(|_| vm.get_prop(pc, "aTurn")).map(|v| v.as_float()),
                vm.get_prop(pc, "ViewTarget").and_then(|v| v.as_obj()).map(|o| vm.object_name(o))
            );
            if std::env::var_os("P2GAME_POS_TURN").is_some() {
                let g = |n: &str| vm.get_prop(pc, n).cloned();
                println!("   turn: bTurnToNearest {:?} bTurn180 {:?} bFreeCamera {:?} bBehindView {:?} DesiredRotation {:?} TurnTarget {:?} pawn rot {:?}", g("bTurnToNearest"), g("bTurn180"), g("bFreeCamera"), g("bBehindView"), g("DesiredRotation"), g("TurnTarget"), pawn.map(|p| vm.actor_rot(p)));
            }
        }
    }
        wanted
    }
}

/// Prints the player's weapon state and inventory chain.
pub(crate) fn probe(vm: &uscript::vm::Vm, host: Option<&p2game::host::GameHost>, pc: ObjId, f: u32) {
    let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj());
    let weap = pawn.and_then(|p| vm.get_prop(p, "Weapon")).and_then(|v| v.as_obj());
    let mut inv = Vec::new();
    let mut cur = pawn.and_then(|p| vm.get_prop(p, "Inventory")).and_then(|v| v.as_obj());
    while let Some(i) = cur {
        if inv.len() > 64 {
            break;
        }
        let c = &vm.classes[vm.objects[i].class].name;
        match (vm.get_prop(i, "InventoryGroup"), vm.get_prop(i, "AmmoType").and_then(|v| v.as_obj())) {
            (Some(g), Some(a)) => inv.push(format!("{c}(g{} a{})", g.as_int(), vm.get_prop(a, "AmmoAmount").map(|v| v.as_int()).unwrap_or(-1))),
            (Some(g), None) => inv.push(format!("{c}(g{} noammo)", g.as_int())),
            _ => inv.push(c.clone()),
        }
        cur = vm.get_prop(i, "Inventory").and_then(|v| v.as_obj());
    }
    let w = weap.map(|w| {
        let ammo = vm.get_prop(w, "AmmoType").and_then(|v| v.as_obj());
        let chan = host.and_then(|h| h.anims.borrow().get(&w).map(|x| format!("{:?} animating {} rate {:?} holster {:?}", x.inst.get_anim_params(0), x.inst.is_animating(0), x.inst.channels.first().map(|c| (c.rate, c.frame, c.playing)), vm.get_prop(w, "WeaponSpeedHolster"))));
        format!(
            "{} state {} mesh {:?} ammo {:?} anim {:?} chan0 {:?}",
            vm.object_name(w),
            vm.state_name(w),
            vm.get_prop(w, "Mesh").and_then(|v| v.as_resource()),
            ammo.and_then(|a| vm.get_prop(a, "AmmoAmount")),
            vm.get_prop(w, "bHidden"),
            chan,
        )
    });
    println!("PROBE@{f} pc {} weapon {w:?} pending {:?} pauser {:?} timedil {:?}", vm.state_name(pc), pawn.and_then(|p| vm.get_prop(p, "PendingWeapon")).and_then(|v| v.as_obj()).map(|o| vm.object_name(o)), vm.level.and_then(|l| vm.get_prop(l, "Pauser")), vm.level.and_then(|l| vm.get_prop(l, "TimeDilation")));
    if let Some((day, errands)) = errand_state(vm) {
        println!("  errands day {day}: {}", errands.iter().map(|(n, c)| format!("{n}{}", if *c { "+" } else { "-" })).collect::<Vec<_>>().join(" "));
    }
    if let Some(w) = weap {
        let p = |n: &str| vm.get_prop(w, n).map(|v| format!("{v:?}")).unwrap_or_else(|| "-".into());
        println!(
            "  muzzle bMuzzleFlash {} bDraw {} MFTexture {} MuzzleScale {} FlashOffset {}/{} bSpawnMF {} MFClass {} MFBone {} ShakeRotMag {} ShakeOffsetMag {} glow {}",
            p("bMuzzleFlash"), p("bDrawMuzzleFlash"), p("MFTexture"), p("MuzzleScale"), p("FlashOffsetX"), p("FlashOffsetY"),
            p("bSpawnMuzzleFlash"), p("MFClass"), p("MFBoneName"), p("ShakeRotMag"), p("ShakeOffsetMag"), p("AmbientGlow")
        );
        let att = vm.get_prop(w, "ThirdPersonActor").and_then(|v| v.as_obj());
        if let Some(a) = att {
            println!("  3p attachment {} MuzzleFlashClass {:?} MuzzleFlash3rd {:?}", vm.object_name(a), vm.get_prop(a, "MuzzleFlashClass"), vm.get_prop(a, "MuzzleFlash3rd").and_then(|v| v.as_obj()).map(|o| (vm.object_name(o), vm.get_prop(o, "StaticMesh").cloned(), vm.get_prop(o, "bHidden").cloned(), vm.state_name(o))));
        }
    }
    let game = vm.level.and_then(|l| vm.get_prop(l, "Game")).and_then(|v| v.as_obj());
    if let Some(p) = pawn {
        println!(
            "  pawn {} health {:?} physics {:?} loc {:?} vel {:?} lasthit {:?}",
            vm.object_name(p),
            vm.get_prop(p, "Health"),
            vm.get_prop(p, "Physics"),
            vm.get_prop(p, "Location"),
            vm.get_prop(p, "Velocity"),
            vm.get_prop(p, "LastDamageType"),
        );
    }
    println!(
        "  cheatmanager {:?} bAllowCManager {:?} bWarnedCheater {:?} log tail {:?}",
        vm.get_prop(pc, "CheatManager"),
        game.and_then(|g| vm.get_prop(g, "bAllowCManager")),
        game.and_then(|g| vm.get_prop(g, "bWarnedCheater")),
        vm.log.iter().rev().filter(|l| !l.contains("Accessed None")).take(4).collect::<Vec<_>>()
    );
    println!("  inventory [{}]", inv.join(", "));
    if let Some(p) = pawn {
        let sel = vm.get_prop(p, "SelectedItem").and_then(|v| v.as_obj());
        println!("  selected item {:?} state {:?}", sel.map(|s| vm.object_name(s)), sel.map(|s| vm.state_name(s)));
    }
    if let Some(ws) = vm.get_prop(pc, "WeaponSelector").and_then(|v| v.as_obj()) {
        let groups: Vec<String> = match vm.get_prop(ws, "WeaponGroups") {
            Some(uscript::vm::Value::Array(a)) => a
                .iter()
                .map(|g| match g {
                    uscript::vm::Value::Struct(f) => {
                        let n = |k: &str| f.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v);
                        let wl = match n("WList") {
                            Some(uscript::vm::Value::Array(w)) => w.iter().filter_map(|x| x.as_obj()).map(|o| vm.classes[vm.objects[o].class].name.clone()).collect::<Vec<_>>().join("/"),
                            _ => String::new(),
                        };
                        format!("{}:{wl}", n("InvGroup").map(|v| v.as_int()).unwrap_or(-1))
                    }
                    _ => "?".into(),
                })
                .collect(),
            _ => Vec::new(),
        };
        println!("  selector {} groups [{}]", vm.object_name(ws), groups.join(", "));
    }
    if let Some(pi) = vm.get_prop(pc, "PlayerInput").and_then(|v| v.as_obj()) {
        println!(
            "  input sens {:?} invert {:?} smoothing {:?} rot {:?}",
            vm.get_prop(pi, "MouseSensitivity"),
            vm.get_prop(pi, "bInvertMouse"),
            vm.get_prop(pi, "MouseSmoothingMode"),
            vm.get_prop(pc, "Rotation").map(|v| v.as_rot())
        );
    }
    if let Some(ws) = vm.get_prop(pc, "WeaponSelector").and_then(|v| v.as_obj()) {
        let groups: Vec<String> = match vm.get_prop(ws, "WeaponGroups") {
            Some(Value::Array(g)) => g
                .iter()
                .map(|e| match e {
                    Value::Struct(fs) => {
                        let ig = fs.iter().find(|(k, _)| k.eq_ignore_ascii_case("InvGroup")).map(|(_, v)| v.as_int()).unwrap_or(-9);
                        let n = fs.iter().find(|(k, _)| k.eq_ignore_ascii_case("WList")).map(|(_, v)| if let Value::Array(a) = v { a.len() } else { 0 }).unwrap_or(0);
                        format!("{ig}:{n}")
                    }
                    _ => "?".into(),
                })
                .collect(),
            other => vec![format!("{other:?}")],
        };
        println!(
            "  selector {} group {:?} wlist {:?} active {:?} visible {:?} state {} groups {:?}",
            vm.object_name(ws),
            vm.get_prop(ws, "SelectedGroupIndex"),
            vm.get_prop(ws, "SelectedWListIndex"),
            vm.get_prop(ws, "bActive"),
            vm.get_prop(ws, "bVisible"),
            vm.state_name(ws),
            groups
        );
    }
    if let Some(s) = vm.get_prop(pc, "CurrentScreen").and_then(|v| v.as_obj()) {
        println!(
            "  screen {} state {} bActive {:?} bVisible {:?} oldstate {:?} EndKeys {:?} bRequiresTick {:?} wantsend {:?} showmsg {:?} endnow {:?} waitend {:?} running {:?}",
            vm.object_name(s),
            vm.state_name(s),
            vm.get_prop(s, "bActive"),
            vm.get_prop(s, "bVisible"),
            vm.get_prop(pc, "MyOldState"),
            vm.get_prop(s, "EndKeys"),
            vm.get_prop(s, "bRequiresTick"),
            vm.get_prop(s, "bPlayerWantsToEnd"),
            vm.get_prop(s, "bShowMsg"),
            vm.get_prop(s, "bEndNow"),
            vm.get_prop(s, "bWaitForEnd"),
            vm.get_prop(s, "bIsRunning"),
        );
    }
}

pub(crate) fn game_state(vm: &Vm, game: ObjId) -> Option<ObjId> {
    vm.get_prop(game, "TheGameState").and_then(|v| v.as_obj()).filter(|&o| o < vm.objects.len() && !vm.objects[o].deleted)
}

pub(crate) fn current_day(vm: &Vm, game: Option<ObjId>) -> Option<i32> {
    let gs = game_state(vm, game?)?;
    vm.get_prop(gs, "CurrentDay").map(|v| v.as_int())
}

pub(crate) fn days(vm: &Vm, game: ObjId) -> Vec<ObjId> {
    match vm.get_prop(game, "Days") {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_obj()).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn errands(vm: &Vm, game: ObjId, day: i32) -> Vec<(String, bool)> {
    let Some(&d) = days(vm, game).get(day.max(0) as usize) else { return Vec::new() };
    let gs = game_state(vm, game);
    let done: Vec<String> = gs
        .and_then(|g| match vm.get_prop(g, "CompletedErrands") {
            Some(Value::Array(a)) => Some(a.iter().map(|v| vm.value_string(v)).collect()),
            _ => None,
        })
        .unwrap_or_default();
    match vm.get_prop(d, "Errands") {
        Some(Value::Array(es)) => es
            .iter()
            .filter_map(|e| e.as_obj())
            .map(|e| {
                let name = vm.get_prop(e, "UniqueName").map(|v| v.as_str()).unwrap_or_default();
                let complete = vm.get_prop(e, "bCompleted").is_some_and(|v| v.as_bool()) || done.iter().any(|d| d.contains(&name));
                (name, complete)
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Day index and (errand, completed) list of the running game, for test probes.
fn errand_state(vm: &Vm) -> Option<(i32, Vec<(String, bool)>)> {
    let g = vm.level.and_then(|l| vm.get_prop(l, "Game")).and_then(|v| v.as_obj())?;
    let day = current_day(vm, Some(g))?;
    Some((day, errands(vm, g, day)))
}

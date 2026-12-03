//! NPC perception and stasis for the game host: the engine-side parts of POSTAL 2's script AI.
//!
//! The AI itself is script (AIPack / BasePeople / Postal2Game controllers). The engine supplies:
//!
//! - **Rendering time.** `Actor.LastRenderTime` is set when an actor is drawn. Headless runs (and
//!   the windowed renderer, which does not report per-actor visibility) use the player's view
//!   instead: a pawn counts as rendered when it is within view distance, inside the view cone
//!   (`FOVAngle` plus a margin) and not hidden behind level geometry from the eye.
//! - **Stasis** (native FPSPawn tick). A controller in stasis (`bStasis`) is woken with
//!   `ComeOutOfStasis(false)` as soon as its pawn is rendered again (slider-stasis pawns stay
//!   asleep). A pawn not rendered for `TimeTillStasis` seconds with `bAllowStasis` gets
//!   `bPendingStasis` set on its controller, which script turns into `GoIntoStasis` when it is
//!   idle. `SafeToGoIntoStasis(MinPlayerDist)` is false while any player pawn is closer.
//! - **Sight.** Every controller counts down `SightCounter` (0.15 to 0.25 s per check). On each
//!   check an AI controller whose pawn is awake sees the local player's pawn (`SeePlayer`) when it
//!   is within `SightRadius`, inside `PeripheralVision` (cosine of the half-angle) and in line of
//!   sight. `CanSee` uses the same test.
//! - **Hearing.** `MakeNoise(Loudness)` from a player-instigated actor reaches every awake AI
//!   controller within `HearingThreshold * Loudness`: with line of sight (`bLOSHearing`), in the
//!   same zone (`bSameZoneHearing`), or through walls at half range (`bMuffledHearing`). Each one
//!   gets `HearNoise(Loudness, NoiseMaker)`.
//!
//! Movement (MoveTo / MoveToward steering) and traces live in the physics host
//! (`physics.rs`); route finding in the VM's nav natives (`p2nav`).
//!
//! `P2GAME_NO_AI=1` disables the subsystem.

use uscript::prop;
use uscript::prop::Prop;
use crate::host::GameHost;
use glam::Vec3;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use uscript::vm::{ObjId, Value, Vm};

/// Maximum distance at which an actor is considered drawn (UU), roughly the far plane of the
/// game's outdoor maps.
const VIEW_DISTANCE: f32 = 6000.0;
/// Extra half-angle (degrees) beyond FOVAngle/2 for "rendered" (actors partly on screen).
const VIEW_MARGIN_DEG: f32 = 15.0;

#[derive(Default, Debug, Clone)]
pub struct AiStats {
    pub in_range: u64,
    pub in_cone: u64,
    pub occluded: u64,
    pub rendered: u64,
    pub woke: u64,
    pub pending: u64,
    pub seen: u64,
    pub heard: u64,
    pub walk_anims: u64,
    pub walk_anim_missing: u64,
}

pub struct Ai {
    pub stats: RefCell<AiStats>,
    enabled: Cell<bool>,
    /// Pawns currently playing a physics-driven movement animation (name of the sequence).
    moving: RefCell<std::collections::HashMap<ObjId, String>>,
    /// Last occlusion result per pawn for the "rendered" test: (level time of the next re-check,
    /// visible). The view-cone test runs every frame; the two traces only every ~0.1 s per pawn
    /// (staggered), and a visible pawn keeps getting `LastRenderTime = now` in between.
    occl: RefCell<std::collections::HashMap<ObjId, (f32, bool)>>,
    /// Turn-in-place: last yaw per standing pawn, and whether its turn anim is playing.
    turning: RefCell<std::collections::HashMap<ObjId, (i32, bool)>>,
}

thread_local! {
    static AI: RefCell<Option<Rc<Ai>>> = const { RefCell::new(None) };
}

pub fn ai() -> Option<Rc<Ai>> {
    AI.with(|a| a.borrow().clone())
}

pub fn install() -> Option<Rc<Ai>> {
    if std::env::var_os("P2GAME_NO_AI").is_some() {
        return None;
    }
    let a = Rc::new(Ai { stats: RefCell::new(AiStats::default()), enabled: Cell::new(true), moving: RefCell::new(Default::default()), occl: RefCell::new(Default::default()), turning: RefCell::new(Default::default()) });
    AI.with(|s| *s.borrow_mut() = Some(a.clone()));
    crate::host::register_level_hook(level_hook);
    Some(a)
}

fn level_hook(host: &GameHost, vm: &mut Vm) {
    let Some(a) = ai() else { return };
    vm.register_native("MakeNoise", make_noise);
    vm.register_native("SafeToGoIntoStasis", safe_to_go_into_stasis);
    vm.register_native("CanSee", can_see_native);
    a.moving.borrow_mut().clear();
    a.occl.borrow_mut().clear();
    ISA.with(|m| m.borrow_mut().clear());
    LPC.with(|c| c.set((usize::MAX, None)));
    PAWNS.with(|p| p.borrow_mut().0 = (usize::MAX, None));
    HIDDEN_SLOTS.with(|s| s.borrow_mut().clear());
    let a2 = a.clone();
    let hp: *const GameHost = host;
    host.frame_hooks.borrow_mut().push(Box::new(move |vm, dt| {
        if a2.enabled.get() {
            a2.frame(vm, dt);
            // SAFETY: this hook is owned by the host's frame_hooks and only runs while it lives.
            a2.movement_anims(vm, unsafe { &*hp }, dt);
        }
    }));
}

fn pb(vm: &Vm, a: ObjId, n: &Prop) -> bool {
    vm.field(a, n).is_some_and(|v| v.as_bool())
}

fn pf(vm: &Vm, a: ObjId, n: &Prop, d: f32) -> f32 {
    vm.field(a, n).map(|v| v.as_float()).filter(|f| f.is_finite()).unwrap_or(d)
}

fn pf_int(vm: &Vm, a: ObjId, n: &Prop) -> i32 {
    vm.field(a, n).map(|v| v.as_int()).unwrap_or(0)
}

fn obj(vm: &Vm, a: ObjId, n: &Prop) -> Option<ObjId> {
    vm.field(a, n).and_then(|v| v.as_obj()).filter(|&o| !vm.objects[o].deleted)
}

fn level_time(vm: &Vm) -> f32 {
    vm.level.map(|l| pf(vm, l, prop!("TimeSeconds"), 0.0)).unwrap_or(0.0)
}

thread_local! {
    /// Cached [`local_player_controller`]: (actor count when found, controller).
    static LPC: std::cell::Cell<(usize, Option<ObjId>)> = const { std::cell::Cell::new((usize::MAX, None)) };
    /// Per class: slots of bHidden, AttachmentBone and Base for [`render_hidden`].
    static HIDDEN_SLOTS: RefCell<Vec<Option<(Option<usize>, Option<usize>, Option<usize>)>>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    /// `P2GAME_AI_TIMING=1`: per-stage perception timings on stderr every frame.
    static AI_TIMING: bool = std::env::var_os("P2GAME_AI_TIMING").is_some();
    /// `class_is_a` results per (class, name): the perception passes ask the same few questions of
    /// every actor every frame, and walking the super chain with string compares adds up.
    static ISA: RefCell<uscript::vm::FastMap<(usize, &'static str), bool>> = RefCell::new(Default::default());
}

fn is_a(vm: &Vm, a: ObjId, class: &'static str) -> bool {
    let c = vm.objects[a].class;
    ISA.with(|m| *m.borrow_mut().entry((c, class)).or_insert_with(|| vm.class_is_a(c, class)))
}

thread_local! {
    /// Pawns among `vm.actors`, keyed by (actor count, last actor). Actors are only appended
    /// (spawns) or compacted (cleanup, level load), and either changes the key; a pawn destroyed
    /// without a cleanup is filtered by the `deleted` check on every use.
    static PAWNS: RefCell<((usize, Option<ObjId>), Vec<ObjId>)> = RefCell::new(((usize::MAX, None), Vec::new()));
}

/// Live pawns in actor order (what a full `vm.actors` scan for `Pawn` returns).
fn cached_pawns(vm: &Vm) -> Vec<ObjId> {
    let key = (vm.actors.len(), vm.actors.last().copied());
    PAWNS.with(|p| {
        let mut p = p.borrow_mut();
        if p.0 != key {
            p.1 = vm.actors.iter().copied().filter(|&a| is_a(vm, a, "Pawn")).collect();
            p.0 = key;
        }
        p.1.iter().copied().filter(|&a| vm.objects.get(a).is_some_and(|o| !o.deleted)).collect()
    })
}

/// Unreal rotator to forward vector.
fn rot_dir(r: [i32; 3]) -> Vec3 {
    let u = std::f32::consts::TAU / 65536.0;
    let (p, y) = (r[0] as f32 * u, r[1] as f32 * u);
    Vec3::new(p.cos() * y.cos(), p.cos() * y.sin(), p.sin())
}

/// Line of sight through level geometry (static collision; actors do not block sight). Contacts
/// the line starts inside (the eye in a wall's skin) or reaches only at its very end (the
/// target standing on the floor) do not block.
fn clear_line(a: Vec3, b: Vec3) -> bool {
    match crate::physics::level_collision() {
        Some(w) => match w.line(a, b) {
            None => true,
            Some(h) => h.start_solid || h.t >= 0.97,
        },
        None => true,
    }
}

fn eye(vm: &Vm, p: ObjId) -> Vec3 {
    let mut l = Vec3::from(vm.actor_loc(p));
    l.z += pf(vm, p, prop!("BaseEyeHeight"), pf(vm, p, prop!("EyeHeight"), 0.0));
    l
}

/// True if `a` should not draw: its own `bHidden`, or it rides a bone of a hidden actor. Bone
/// attachments (heads, boltons, weapon attachments) render as part of their base mesh, so a
/// body hidden by script (slider stasis) takes its head with it.
pub fn render_hidden(vm: &Vm, a: ObjId) -> bool {
    // Called for every rig, dynamic mesh and emitter every frame: resolve the three slots once per
    // class (bHidden, AttachmentBone, Base) instead of three name lookups per hop. The table is
    // cleared with each level (`level_hook`), so reloaded class ids can't hit stale slots.
    let slots = |c: usize| {
        HIDDEN_SLOTS.with(|s| {
            let mut s = s.borrow_mut();
            if s.len() <= c {
                s.resize(c + 1, None);
            }
            *s[c].get_or_insert_with(|| {
                let ci = &vm.classes[c];
                (ci.slot("bHidden"), ci.slot("AttachmentBone"), ci.slot("Base"))
            })
        })
    };
    let mut cur = a;
    for _ in 0..8 {
        let Some(o) = vm.objects.get(cur).filter(|o| !o.deleted) else { return true };
        let (sh, sb, sbase) = slots(o.class);
        let get = |s: Option<usize>| s.and_then(|i| o.slots.get(i));
        if get(sh).is_some_and(|v| v.as_bool()) {
            return true;
        }
        let on_bone = matches!(get(sb), Some(Value::Name(n)) if !n.is_empty() && !n.eq_ignore_ascii_case("None"));
        match get(sbase).and_then(|v| v.as_obj()).filter(|&b| vm.objects.get(b).is_some_and(|x| !x.deleted)) {
            Some(b) if on_bone && b != cur => cur = b,
            _ => return false,
        }
    }
    false
}

/// [`render_hidden`] by name lookups (reference for the slot-cached version).
#[allow(dead_code)]
fn render_hidden_slow(vm: &Vm, a: ObjId) -> bool {
    let mut cur = a;
    for _ in 0..8 {
        if vm.objects.get(cur).is_none_or(|o| o.deleted) || pb(vm, cur, prop!("bHidden")) {
            return true;
        }
        let on_bone = matches!(vm.field(cur, prop!("AttachmentBone")), Some(Value::Name(n)) if !n.is_empty() && !n.eq_ignore_ascii_case("None"));
        match obj(vm, cur, prop!("Base")) {
            Some(b) if on_bone && b != cur => cur = b,
            _ => return false,
        }
    }
    false
}

/// The local human player's controller: a PlayerController that is not a `Camera` (Camera
/// subclasses PlayerController in UE2), preferring one that possesses a pawn.
pub fn local_player_controller(vm: &Vm) -> Option<ObjId> {
    // Called by several hooks every frame; scanning all ~5700 actors each time showed up in
    // profiles. Reuse the last answer while the actor list has the same length and the cached
    // controller is alive and still possesses a pawn; anything else rescans.
    let n = vm.actors.len();
    let (len, cached) = LPC.with(|c| c.get());
    if len == n {
        if let Some(c) = cached {
            if vm.objects.get(c).is_some_and(|o| !o.deleted) && is_a(vm, c, "PlayerController") && !is_a(vm, c, "Camera") && obj(vm, c, prop!("Pawn")).is_some() {
                return Some(c);
            }
        }
    }
    let r = local_player_controller_scan(vm);
    LPC.with(|c| c.set((n, r)));
    r
}

fn local_player_controller_scan(vm: &Vm) -> Option<ObjId> {
    let pcs: Vec<ObjId> = vm.actors.iter().copied().filter(|&a| !vm.objects[a].deleted && is_a(vm, a, "PlayerController") && !is_a(vm, a, "Camera")).collect();
    pcs.iter().copied().find(|&c| obj(vm, c, prop!("Pawn")).is_some()).or_else(|| pcs.first().copied())
}

/// The local player: (controller, pawn, eye, view direction, cosine of the rendered half-angle).
fn local_view(vm: &Vm) -> Option<(ObjId, Option<ObjId>, Vec3, Vec3, f32)> {
    let pc = local_player_controller(vm)?;
    let pawn = obj(vm, pc, prop!("Pawn"));
    let target = obj(vm, pc, prop!("ViewTarget")).or(pawn).unwrap_or(pc);
    let mut loc = Vec3::from(vm.actor_loc(target));
    loc.z += pf(vm, target, prop!("EyeHeight"), 0.0);
    let rot = vm.actor_rot(pc);
    let fov = pf(vm, pc, prop!("FOVAngle"), 90.0);
    let fov = if fov.is_finite() { fov.clamp(10.0, 170.0) } else { 90.0 };
    let half = ((fov * 0.5 + VIEW_MARGIN_DEG).min(89.0)).to_radians();
    Some((pc, pawn, loc, rot_dir(rot), half.cos()))
}

/// What [`attachments_idle`] needs of the player's view, taken once per frame.
pub(crate) struct AttachView {
    now: f32,
    pawn: Option<ObjId>,
    eye: Vec3,
    fwd: Vec3,
    cos_half: f32,
}

pub(crate) fn attach_view(vm: &Vm) -> Option<AttachView> {
    let (_, pawn, eye, fwd, cos_half) = local_view(vm)?;
    Some(AttachView { now: level_time(vm), pawn, eye, fwd, cos_half })
}

/// Bone attachments (heads, hats, held weapons) of a pawn the player cannot be looking at are placed on every
/// `P2GAME_ATTACH_SLICE`-th frame only (default 3, 1 = every frame). Idle means all of: the pawn has not been seen for
/// `P2GAME_ATTACH_STALE` seconds (default 2, by `LastRenderTime`), it is farther than 15 m, and it is outside the camera's
/// view cone (with the margin the "rendered" test uses). A pawn that is in view, near, or just seen is always current, so
/// nothing on screen lags; the player's own pawn is never skipped (the third-person view draws its weapon).
pub(crate) fn attachments_idle(vm: &Vm, a: ObjId, frame: u64, view: &AttachView) -> bool {
    static CFG: std::sync::OnceLock<(u64, f32)> = std::sync::OnceLock::new();
    let (n, stale) = *CFG.get_or_init(|| {
        let n = std::env::var("P2GAME_ATTACH_SLICE").ok().and_then(|s| s.parse().ok()).unwrap_or(3u64);
        let st = std::env::var("P2GAME_ATTACH_STALE").ok().and_then(|s| s.parse().ok()).unwrap_or(2.0f32);
        (n, st)
    });
    if n <= 1 {
        return false;
    }
    // The pawn this attachment tree hangs on: the actor itself or up the Base chain (hat -> head -> body).
    let mut root = a;
    for _ in 0..4 {
        if is_a(vm, root, "Pawn") {
            break;
        }
        match obj(vm, root, prop!("Base")) {
            Some(b) => root = b,
            None => return false,
        }
    }
    if !is_a(vm, root, "Pawn") || Some(root) == view.pawn {
        return false;
    }
    if view.now - pf(vm, root, prop!("LastRenderTime"), -1e9) < stale {
        return false;
    }
    let d = Vec3::from(vm.actor_loc(root)) - view.eye;
    let dist = d.length();
    if dist < 750.0 || view.fwd.dot(d / dist) >= view.cos_half {
        return false;
    }
    frame.wrapping_add(root as u64) % n != 0
}

/// Distance (uu, ~40 m) from the view beyond which a pawn not seen lately is ticked less often,
/// and beyond which any calm pawn is.
const FAR_UNSEEN: f32 = 2100.0;
const FAR_ALWAYS: f32 = 4200.0;

/// `P2GAME_FAR_TICK=N` (N > 1; off by default, as it changes how often scripts run): calm pawns far
/// from the player run their scripts on every Nth frame only, with the time of the frames between,
/// together with their controller, inventory and bone attachments. Calm: alive, walking or at rest,
/// an AI controller with no `Enemy` or `Attacker`. Physics, animation and events (damage, touches,
/// notifies) are not affected. The choice is renewed every few frames.
pub(crate) fn far_tick(vm: &mut Vm, frame: u64) {
    static EVERY: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    let every = *EVERY.get_or_init(|| std::env::var("P2GAME_FAR_TICK").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1));
    if every <= 1 || frame % 8 != 0 {
        return;
    }
    let Some((_, player, eye, _, _)) = local_view(vm) else { return };
    let now = level_time(vm);
    let mut chosen = Vec::new();
    let mut pawns = 0;
    for p in cached_pawns(vm) {
        if Some(p) == player || pf(vm, p, prop!("Health"), 0.0) <= 0.0 || !matches!(pf_int(vm, p, prop!("Physics")), 0 | 1) {
            continue;
        }
        let Some(c) = obj(vm, p, prop!("Controller")) else { continue };
        if is_a(vm, c, "PlayerController") || obj(vm, c, prop!("Enemy")).is_some() || obj(vm, c, prop!("Attacker")).is_some() {
            continue;
        }
        let d = (Vec3::from(vm.actor_loc(p)) - eye).length();
        if d <= FAR_UNSEEN || (d <= FAR_ALWAYS && now - pf(vm, p, prop!("LastRenderTime"), -1e9) < 2.0) {
            continue;
        }
        pawns += 1;
        chosen.push((p, p));
        chosen.push((c, p));
        let mut item = obj(vm, p, prop!("Inventory"));
        for _ in 0..64 {
            let Some(i) = item else { break };
            chosen.push((i, p));
            item = obj(vm, i, prop!("Inventory"));
        }
        // Heads, hats and what is held, and what hangs on those.
        let mut bases = vec![p];
        let mut k = 0;
        while k < bases.len() && bases.len() < 32 {
            if let Some(Value::Array(attached)) = vm.field(bases[k], prop!("Attached")) {
                for a in attached.iter().filter_map(|v| v.as_obj()).filter(|&a| vm.objects.get(a).is_some_and(|o| !o.deleted)) {
                    if obj(vm, a, prop!("Base")) == Some(bases[k]) && !is_a(vm, a, "Pawn") && !bases.contains(&a) {
                        bases.push(a);
                    }
                }
            }
            k += 1;
        }
        chosen.extend(bases[1..].iter().map(|&a| (a, p)));
    }
    if frame % 600 == 0 {
        println!("far tick: {pawns} pawns ({} actors) tick every {every}th frame", chosen.len());
    }
    vm.set_tick_slices(every, &chosen);
}

/// `CanSee`: within SightRadius, inside PeripheralVision and in line of sight.
pub fn can_see(vm: &Vm, viewer: ObjId, other: ObjId) -> bool {
    let vp = if is_a(vm, viewer, "Controller") { obj(vm, viewer, prop!("Pawn")) } else { Some(viewer) };
    let Some(vp) = vp else { return false };
    let from = eye(vm, vp);
    let to = Vec3::from(vm.actor_loc(other));
    let d = to - from;
    let dist = d.length();
    if dist > pf(vm, vp, prop!("SightRadius"), 5000.0) {
        return false;
    }
    let fwd = rot_dir(vm.actor_rot(vp));
    let periph = pf(vm, vp, prop!("PeripheralVision"), 0.0);
    if dist > 1.0 && fwd.dot(d / dist) < periph {
        return false;
    }
    clear_line(from, to) || clear_line(from, to + Vec3::Z * pf(vm, other, prop!("BaseEyeHeight"), 0.0))
}

fn can_see_native(vm: &mut Vm, a: &mut Vec<Value>) -> uscript::Result<Value> {
    let Some(me) = vm.native_self() else { return Ok(Value::Bool(false)) };
    let Some(o) = a.first().and_then(|v| v.as_obj()).filter(|&o| !vm.objects[o].deleted) else { return Ok(Value::Bool(false)) };
    Ok(Value::Bool(can_see(vm, me, o)))
}

fn safe_to_go_into_stasis(vm: &mut Vm, a: &mut Vec<Value>) -> uscript::Result<Value> {
    let Some(me) = vm.native_self() else { return Ok(Value::Bool(true)) };
    let min = a.first().map(|v| v.as_float()).unwrap_or(1000.0);
    let Some(p) = obj(vm, me, prop!("Pawn")) else { return Ok(Value::Bool(true)) };
    let here = Vec3::from(vm.actor_loc(p));
    let near = vm.actors.iter().copied().any(|c| {
        !vm.objects[c].deleted && is_a(vm, c, "PlayerController") && obj(vm, c, prop!("Pawn")).is_some_and(|pp| Vec3::from(vm.actor_loc(pp)).distance(here) < min)
    });
    Ok(Value::Bool(!near))
}

/// `Actor.MakeNoise(Loudness)`: delivers `HearNoise` to AI controllers that can hear it.
fn make_noise(vm: &mut Vm, a: &mut Vec<Value>) -> uscript::Result<Value> {
    let Some(me) = vm.native_self() else { return Ok(Value::Void) };
    let loud = a.first().map(|v| v.as_float()).unwrap_or(1.0).max(0.0);
    if loud <= 0.0 || vm.objects[me].deleted {
        return Ok(Value::Void);
    }
    // Only noises made by (or for) players are propagated, as the engine does for AI.
    let inst = if is_a(vm, me, "Pawn") { Some(me) } else { obj(vm, me, prop!("Instigator")) };
    let player_made = inst.and_then(|p| obj(vm, p, prop!("Controller"))).is_some_and(|c| is_a(vm, c, "PlayerController") || pb(vm, c, prop!("bIsPlayer")));
    if !player_made {
        return Ok(Value::Void);
    }
    let src = Vec3::from(vm.actor_loc(me));
    let src_zone = vm.field(me, prop!("Region")).cloned();
    let listeners: Vec<(ObjId, ObjId)> = vm
        .actors
        .iter()
        .copied()
        .filter(|&c| !vm.objects[c].deleted && is_a(vm, c, "AIController") && !pb(vm, c, prop!("bStasis")))
        .filter_map(|c| obj(vm, c, prop!("Pawn")).filter(|&p| Some(p) != inst && p != me).map(|p| (c, p)))
        .collect();
    let mut heard = 0;
    for (c, p) in listeners {
        let range = pf(vm, p, prop!("HearingThreshold"), 2800.0) * loud;
        let at = eye(vm, p);
        let dist = at.distance(src);
        if dist > range {
            continue;
        }
        let los = || clear_line(src + Vec3::Z * 8.0, at);
        let same_zone = || src_zone.is_some() && vm.field(p, prop!("Region")).cloned() == src_zone;
        let hears = (pb(vm, p, prop!("bLOSHearing")) && los()) || (pb(vm, p, prop!("bSameZoneHearing")) && same_zone()) || (pb(vm, p, prop!("bMuffledHearing")) && dist * 2.0 <= range) || (pb(vm, p, prop!("bAdjacentZoneHearing")) && dist * 1.5 <= range);
        if hears {
            vm.fire_event(c, "HearNoise", vec![Value::Float(loud), Value::Object(Some(me))]);
            heard += 1;
        }
    }
    if let Some(ai) = ai() {
        ai.stats.borrow_mut().heard += heard;
    }
    Ok(Value::Void)
}

impl Ai {
    /// Native movement animation (UE2 `UpdateMovementAnimation`) for pawns with
    /// `bPhysicsAnimUpdate`: while walking faster than a crawl, channel 0 loops
    /// `MovementAnims[dir]` (0 forward, 1 back, 2 left, 3 right of the pawn's facing) at a rate
    /// that follows the speed. When the pawn stops, script gets `PlayWaiting` to pick its idle.
    /// Controllers with `bControlAnimations` (scripted sequences) keep control.
    fn movement_anims(&self, vm: &mut Vm, host: &GameHost, dt: f32) {
        let pawns: Vec<ObjId> = host.anims.borrow().keys().copied().filter(|&p| !vm.objects[p].deleted && is_a(vm, p, "Pawn") && pb(vm, p, prop!("bPhysicsAnimUpdate"))).collect();
        let mut stopped = Vec::new();
        let dt = dt.max(1e-3);
        {
            let mut moving = self.moving.borrow_mut();
            moving.retain(|p, _| vm.objects.get(*p).is_some_and(|o| !o.deleted));
            let mut turning = self.turning.borrow_mut();
            turning.retain(|p, _| vm.objects.get(*p).is_some_and(|o| !o.deleted));
            let mut anims = host.anims.borrow_mut();
            for p in pawns {
                let phys = vm.field(p, prop!("Physics")).map(|v| v.as_int()).unwrap_or(0);
                let v = Vec3::from(vm.field(p, prop!("Velocity")).map(|v| v.as_vec()).unwrap_or_default());
                let speed = Vec3::new(v.x, v.y, 0.0).length();
                let scripted = obj(vm, p, prop!("Controller")).is_some_and(|c| pb(vm, c, prop!("bControlAnimations")));
                let yaw = vm.actor_rot(p)[1];
                let (old_yaw, was_turning) = turning.get(&p).copied().unwrap_or((yaw, false));
                if phys != 1 || speed < 10.0 || scripted || pb(vm, p, prop!("bIsCrouched")) {
                    // Stopped: hand channel 0 to script (PlayWaiting) only while it still plays the
                    // movement loop this code started. Script that stopped the pawn to play its own
                    // anim (AWZombie attacks: StopAcc then PlayAnim z_swiperight/z_smash) kept it;
                    // PlayWaiting replaced it with the looping idle, so AnimEnd never came and the
                    // zombie stood in SwipeRight/BigSmash forever without hitting (#55).
                    let still = |n: &str| anims.get(&p).and_then(|x| x.inst.channels.first()).is_some_and(|c| c.looping && c.sequence_name().is_some_and(|s| s.eq_ignore_ascii_case(n)));
                    if let Some(n) = moving.remove(&p) {
                        if phys == 1 && !scripted && still(&n) {
                            stopped.push(p);
                        }
                    }
                    // Turn in place (UE2 UpdateMovementAnimation): standing on the ground while
                    // the yaw changes faster than ~1000 units/s loops TurnLeft/RightAnim at a rate
                    // that follows the turn speed; when it stops turning the pawn gets PlayWaiting.
                    let d = ((yaw - old_yaw) as i16) as f32;
                    let turn_rate = d.abs() / dt;
                    let mut now_turning = false;
                    if phys == 1 && !scripted && speed < 10.0 && !moving.contains_key(&p) {
                        if turn_rate > 1000.0 {
                            let key = if d > 0.0 { "TurnRightAnim" } else { "TurnLeftAnim" };
                            let name = vm.get_prop(p, key).map(|v| v.as_name()).unwrap_or_default();
                            if !name.is_empty() && !name.eq_ignore_ascii_case("None") {
                                if let Some(x) = anims.get_mut(&p) {
                                    let rate = (turn_rate / 16384.0).clamp(0.5, 2.0);
                                    if was_turning { let _ = x.inst.loop_anim(&name, rate, 0.0, 0); } else { let _ = x.inst.loop_anim(&name, rate, 0.1, 0); }
                                    now_turning = true;
                                }
                            }
                        } else if was_turning && anims.get(&p).and_then(|x| x.inst.channels.first()).is_some_and(|c| c.looping && c.sequence_name().is_some_and(|s| ["TurnLeftAnim", "TurnRightAnim"].iter().any(|k| vm.get_prop(p, k).is_some_and(|v| v.as_name().eq_ignore_ascii_case(s))))) {
                            stopped.push(p);
                        }
                    }
                    turning.insert(p, (yaw, now_turning));
                    continue;
                }
                turning.insert(p, (yaw, false));
                let fwd = rot_dir([0, vm.actor_rot(p)[1], 0]);
                let dir = v.normalize_or_zero();
                let (f, r) = (fwd.dot(dir), fwd.cross(Vec3::Z).dot(dir) * -1.0);
                let idx = if f >= 0.7 { 0 } else if f <= -0.7 { 1 } else if r > 0.0 { 3 } else { 2 };
                let name = match vm.field(p, prop!("MovementAnims")) {
                    Some(Value::Array(a)) => a.get(idx).or_else(|| a.first()).map(|n| n.as_name()).unwrap_or_default(),
                    _ => String::new(),
                };
                if name.is_empty() || name.eq_ignore_ascii_case("None") {
                    continue;
                }
                let walking = pb(vm, p, prop!("bIsWalking"));
                let ground = pf(vm, p, prop!("GroundSpeed"), 300.0).max(1.0) * if walking { pf(vm, p, prop!("WalkingPct"), 0.4).max(0.05) } else { 1.0 };
                let rate = (speed / ground).clamp(0.3, 2.5);
                let Some(x) = anims.get_mut(&p) else { continue };
                // A one-shot that script started on channel 0 (attack, gesture) plays out; its
                // AnimEnd hands back to ChangeAnimation/PlayWaiting. Replacing it with the walk
                // loop on the frame after (the pawn still had some velocity) swallowed every
                // AWZombie swipe/smash/spit, so their AnimEnd-driven attacks never landed (#55).
                if x.inst.channels.first().is_some_and(|c| c.playing && !c.looping) {
                    moving.remove(&p);
                    continue;
                }
                let same = moving.get(&p).is_some_and(|n| n.eq_ignore_ascii_case(&name)) && x.inst.channels.first().is_some_and(|c| c.playing && c.looping);
                if same {
                    // UE2 rescales the movement anim every tick (speed / movement speed); keeping the
                    // rate from the first frame left pawns that started walking while accelerating
                    // at ~0.67x for the whole walk (planted foot sliding forward).
                    let _ = x.inst.loop_anim(&name, rate, 0.0, 0);
                } else if x.inst.loop_anim(&name, rate, 0.2, 0) {
                    moving.insert(p, name);
                    self.stats.borrow_mut().walk_anims += 1;
                } else if !same {
                    self.stats.borrow_mut().walk_anim_missing += 1;
                }
            }
        }
        for p in stopped {
            vm.fire_event(p, "PlayWaiting", vec![]);
        }
    }

    fn frame(&self, vm: &mut Vm, dt: f32) {
        let timing = AI_TIMING.with(|t| *t);
        let t0 = std::time::Instant::now();
        let now = level_time(vm);
        let view = local_view(vm);
        let pawns: Vec<ObjId> = cached_pawns(vm);
        let t_scan = t0.elapsed();
        let mut st = self.stats.borrow_mut();
        // 1. Rendered this frame: pawns the player's camera can see.
        if let Some((_, ppawn, eye_at, fwd, cos_half)) = view {
            for &p in &pawns {
                if Some(p) == ppawn || render_hidden(vm, p) {
                    continue;
                }
                let at = Vec3::from(vm.actor_loc(p));
                let d = at - eye_at;
                let dist = d.length();
                if dist > VIEW_DISTANCE {
                    continue;
                }
                st.in_range += 1;
                let inside = dist < 60.0 || fwd.dot(d / dist) >= cos_half;
                if !inside {
                    continue;
                }
                st.in_cone += 1;
                let mut occl = self.occl.borrow_mut();
                let visible = match occl.get(&p) {
                    Some(&(next, vis)) if now < next && next - now < 0.5 => vis,
                    _ => {
                        let h = pf(vm, p, prop!("CollisionHeight"), 40.0);
                        let vis = clear_line(eye_at, at) || clear_line(eye_at, at + Vec3::Z * h * 0.8);
                        // Spread re-checks over frames: 0.08 to 0.14 s per pawn.
                        let next = now + 0.08 + 0.06 * ((p as u32).wrapping_mul(2654435761) >> 24) as f32 / 255.0;
                        occl.insert(p, (next, vis));
                        vis
                    }
                };
                if !visible {
                    st.occluded += 1;
                } else {
                    vm.set_field(p, prop!("LastRenderTime"), Value::Float(now));
                    st.rendered += 1;
                }
            }
        }
        // 2. Native stasis tick.
        let mut wake = Vec::new();
        for &p in &pawns {
            let Some(c) = obj(vm, p, prop!("Controller")) else { continue };
            if !is_a(vm, p, "FPSPawn") || !is_a(vm, c, "FPSController") {
                continue;
            }
            let lrt = pf(vm, p, prop!("LastRenderTime"), -1e9);
            let stasis = pb(vm, c, prop!("bStasis"));
            if stasis && !pb(vm, p, prop!("bSliderStasis")) && lrt + dt >= now {
                wake.push(c);
            } else if !stasis && pb(vm, p, prop!("bAllowStasis")) {
                let ttl = pf(vm, p, prop!("TimeTillStasis"), 0.0);
                if ttl > 0.0 && lrt + ttl < now && !pb(vm, c, prop!("bPendingStasis")) {
                    vm.set_field(c, prop!("bPendingStasis"), Value::Bool(true));
                    st.pending += 1;
                }
            }
        }
        st.woke += wake.len() as u64;
        drop(st);
        let t_render = t0.elapsed();
        for c in wake {
            vm.fire_event(c, "ComeOutOfStasis", vec![Value::Bool(false)]);
        }
        let t_wake = t0.elapsed();
        // 2b. Controller focus (native Controller rotation update): an AI controller with a Focus
        // turns its pawn toward it. The pawn's DesiredRotation yaw is set; physics turns the pawn at
        // RotationRate (bRotateToDesired). While a movement latent steers, the movement direction
        // wins (physics::steer faces the destination).
        for &p in &pawns {
            let Some(c) = obj(vm, p, prop!("Controller")) else { continue };
            if !is_a(vm, c, "AIController") || pb(vm, c, prop!("bStasis")) {
                continue;
            }
            let Some(f) = obj(vm, c, prop!("Focus")).filter(|&f| f != p && !vm.objects[f].deleted) else { continue };
            if vm.objects[c].exec.latent.as_ref().is_some_and(|l| l.lower.starts_with("move")) {
                continue;
            }
            let d = Vec3::from(vm.actor_loc(f)) - Vec3::from(vm.actor_loc(p));
            if d.x.abs() + d.y.abs() < 1.0 {
                continue;
            }
            let yaw = (d.y.atan2(d.x) * 32768.0 / std::f32::consts::PI) as i32 & 0xffff;
            let mut want = vm.field(p, prop!("DesiredRotation")).map(|v| v.as_rot()).unwrap_or_default();
            if want[1] & 0xffff != yaw {
                want[1] = yaw;
                vm.set_field(p, prop!("DesiredRotation"), Value::Rotator(want));
            }
            // Controller rotation follows the view (script reads Controller.Rotation for aim).
            let mut cr = vm.actor_rot(c);
            cr[1] = yaw;
            vm.set_field(c, prop!("Rotation"), Value::Rotator(cr));
        }
        // 3. Sight checks against the local player's pawn.
        let Some((_, Some(ppawn), _, _, _)) = view else { return };
        if vm.objects[ppawn].deleted {
            return;
        }
        let ctrls: Vec<(ObjId, ObjId)> = pawns.iter().copied().filter(|&p| p != ppawn).filter_map(|p| obj(vm, p, prop!("Controller")).map(|c| (c, p))).filter(|&(c, _)| is_a(vm, c, "AIController")).collect();
        let mut seen = Vec::new();
        let mut checks = 0;
        for (c, _) in ctrls {
            let sc = pf(vm, c, prop!("SightCounter"), 0.0) - dt;
            if sc >= 0.0 {
                vm.set_field(c, prop!("SightCounter"), Value::Float(sc));
                continue;
            }
            let next = sc + 0.15 + 0.1 * vm.frand();
            vm.set_field(c, prop!("SightCounter"), Value::Float(next.max(0.0)));
            if pb(vm, c, prop!("bStasis")) || vm.is_ignored(c, "SeePlayer") {
                continue;
            }
            checks += 1;
            if can_see(vm, c, ppawn) {
                seen.push(c);
            }
        }
        let t_sight = t0.elapsed();
        self.stats.borrow_mut().seen += seen.len() as u64;
        let n_seen = seen.len();
        for c in seen {
            vm.fire_event(c, "SeePlayer", vec![Value::Object(Some(ppawn))]);
        }
        if timing {
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0;
            eprintln!(
                "ai: scan {:.2} render+stasis {:.2} wake {:.2} sight {:.2} ({checks} checks) SeePlayer {:.2} ({n_seen}) pawns {}",
                ms(t_scan),
                ms(t_render - t_scan),
                ms(t_wake - t_render),
                ms(t_sight - t_wake),
                ms(t0.elapsed() - t_sight),
                pawns.len()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotator_forward() {
        assert!((rot_dir([0, 0, 0]) - Vec3::X).length() < 1e-5);
        assert!((rot_dir([0, 16384, 0]) - Vec3::Y).length() < 1e-4);
        assert!((rot_dir([16384, 0, 0]) - Vec3::Z).length() < 1e-4);
    }
}

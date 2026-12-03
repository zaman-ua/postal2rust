//! Which actors are drawn as skeletal characters, and keeping one rig per such actor: shared by
//! the frontends. A frontend implements [`Rigs`] to make its own resources of a mesh.

use p2game::host::{ActorAnim, GameHost, resolve_path, skel_actor_world};
use glam::{Mat4, Vec3};
use p2scene::scene::{UU_PER_M, to_render};
use std::collections::HashMap;
use upkg::library::{Library, Obj};
use uscript::prop;
use uscript::vm::{FastMap, ObjId, Value, Vm};

pub(crate) use p2game::ai::render_hidden;

/// `EDrawType::DT_Mesh`.
pub(crate) const DT_MESH: u8 = 2;

/// Characters get at least this bounding radius (metres): animation reaches past the bind pose.
const MIN_RADIUS: f32 = 3.0;

/// Distances (metres, DrawScale 1) beyond which a rig draws its LOD 1, 2, 3 mesh. The meshes ship
/// four levels (about 2200, 1550, 780 and 215 faces for a pedestrian) and the full one is far more
/// than a few pixels need. `P2GAME_LOD_SCALE` multiplies them (0 = always the full mesh).
fn lod_distances() -> [f32; 3] {
    static D: std::sync::OnceLock<[f32; 3]> = std::sync::OnceLock::new();
    let d = D.get_or_init(|| {
        let k: f32 = std::env::var("P2GAME_LOD_SCALE").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let k = if k <= 0.0 { f32::INFINITY } else { k };
        [12.0 * k, 25.0 * k, 45.0 * k]
    });
    // With the GL thread behind (`p2gles::adapt`) the coarser meshes come up to half as far (the full one is ~10x a LOD 3's faces).
    let k = 1.0 - 0.5 * p2gles::adapt::pressure();
    [d[0] * k, d[1] * k, d[2] * k]
}

/// The level for a rig `dist` metres away that shows `current`: 10% hysteresis against flicker.
pub(crate) fn pick_lod(dist: f32, current: usize, levels: usize) -> usize {
    let d = lod_distances();
    let mut lod = 0;
    for (k, &edge) in d.iter().enumerate().take(levels.saturating_sub(1)) {
        let edge = if current > k { edge * 0.9 } else { edge * 1.1 };
        if dist > edge {
            lod = k + 1;
        }
    }
    lod
}

/// The actor's DrawScale (1 when unset or not positive).
pub(crate) fn draw_scale(vm: &Vm, a: ObjId) -> f32 {
    vm.field(a, prop!("DrawScale")).map(|v| v.as_float()).filter(|s| *s > 0.0).unwrap_or(1.0)
}

/// The sphere (render space) an actor's rig stays within; None for one that must always count: a
/// ragdoll may lie away from its actor.
pub(crate) fn bounds(vm: &Vm, a: ObjId, x: &ActorAnim) -> Option<(Vec3, f32)> {
    if x.inst.has_physics_pose() {
        return None;
    }
    // Twice the bind pose's reach covers stretched poses.
    let radius = (x.inst.skeleton.reach() * draw_scale(vm, a) * 2.0 / UU_PER_M).max(MIN_RADIUS);
    Some((to_render(vm.actor_loc(a)), radius))
}

/// Mesh space -> world (Unreal space) for the actor's posed bones.
pub(crate) fn mesh_to_world(vm: &Vm, a: ObjId, x: &ActorAnim) -> Mat4 {
    skel_actor_world(vm, a, x.inst.skeleton.mesh_xform) * x.inst.skeleton.mesh_xform
}

/// Signature of an actor's `Skins` array (resource paths), to notice script skin swaps
/// (burn victims, damage skins) without resolving materials every frame.
fn skins_sig(vm: &Vm, a: ObjId) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(Value::Array(s)) = vm.get_prop(a, "Skins") {
        for v in s {
            v.as_resource().unwrap_or("").hash(&mut h);
        }
    }
    h.finish()
}

/// The materials in an actor's `Skins` array.
pub(crate) fn skins_of(vm: &Vm, host: &GameHost, a: ObjId) -> Vec<Option<Obj>> {
    skins_of_lib(vm, &host.lib, a)
}

/// The actor's `Skins`, resolved.
pub(crate) fn skins_of_lib(vm: &Vm, lib: &Library, a: ObjId) -> Vec<Option<Obj>> {
    match vm.get_prop(a, "Skins") {
        Some(Value::Array(s)) => s.iter().map(|v| v.as_resource().and_then(|p| resolve_path(lib, p, None))).collect(),
        _ => Vec::new(),
    }
}

/// The skeletal mesh an actor is drawn with in the world.
pub(crate) fn rig_mesh(vm: &Vm, a: ObjId) -> Option<&str> {
    // Skip first-person-only meshes (weapons, hands). The player's own `bOwnerNoSee` body still
    // gets a rig: the death/behind view shows it, and the frontend hides it while the camera
    // looks through the pawn's eyes.
    if !matches!(vm.field(a, prop!("DrawType")), Some(Value::Byte(DT_MESH))) || vm.field(a, prop!("bOnlyOwnerSee")).is_some_and(Value::as_bool) {
        return None;
    }
    vm.field(a, prop!("Mesh")).and_then(Value::as_resource)
}

/// A frontend's side of the rigs.
pub(crate) trait Rigs {
    type Rig;
    /// Resources for the actor's mesh; None if it cannot be drawn.
    fn create(&mut self, actor: ObjId, mesh: &Obj, skins: &[Option<Obj>]) -> Option<Self::Rig>;
    fn remove(&mut self, rig: Self::Rig);
    /// The same mesh with other materials; the number of re-skinned sections.
    fn reskin(&mut self, rig: &mut Self::Rig, mesh: &Obj, skins: &[Option<Obj>]) -> Option<usize>;
}

pub(crate) struct Tracked<R> {
    pub rig: R,
    pub mesh: String,
    skins: u64,
    generation: u64,
}

/// The rigged actors of a level.
pub struct RigTracker<R> {
    pub(crate) rigs: HashMap<ObjId, Tracked<R>, foldhash::fast::FixedState>,
    pub failed: usize,
    /// Highest actor id scanned so far; new actors get higher ids (the object table only grows
    /// within a level), so each frame only looks at the tail.
    scanned_max: Option<ObjId>,
    frames: u32,
}

impl<R> Default for RigTracker<R> {
    fn default() -> Self {
        RigTracker { rigs: Default::default(), failed: 0, scanned_max: None, frames: 0 }
    }
}

impl<R> RigTracker<R> {
    pub fn len(&self) -> usize {
        self.rigs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rigs.is_empty()
    }

    /// Forgets every rig (the level went away together with whatever they were made of).
    pub fn clear(&mut self) {
        self.rigs.clear();
        self.failed = 0;
        self.scanned_max = None;
    }

    /// Removes destroyed or replaced rigs, makes rigs for actors with a skeletal mesh and
    /// re-skins changed ones. Returns how many were made.
    pub(crate) fn sync(&mut self, host: &GameHost, vm: &Vm, make: &mut impl Rigs<Rig = R>) -> usize {
        let mut replaced = Vec::new();
        let gone: Vec<ObjId> = self
            .rigs
            .iter_mut()
            .filter_map(|(&a, t)| {
                let object = vm.objects.get(a).filter(|o| !o.deleted);
                if object.is_some_and(|o| o.slots.generation() == t.generation) {
                    return None;
                }
                let mesh = object.and_then(|_| rig_mesh(vm, a));
                if mesh.is_some_and(|path| path.eq_ignore_ascii_case(&t.mesh)) {
                    t.generation = vm.objects[a].slots.generation();
                    return None;
                }
                if mesh.is_some() {
                    replaced.push(a);
                }
                Some(a)
            })
            .collect();
        for a in gone {
            if let Some(t) = self.rigs.remove(&a) {
                make.remove(t.rig);
            }
        }
        let mut n = 0;
        // Newly spawned actors have ids above everything seen; a periodic full pass catches actors
        // whose Mesh/DrawType script set later.
        self.frames = self.frames.wrapping_add(1);
        let full = self.frames % 60 == 1;
        let first = if full { 0 } else { self.scanned_max.map_or(0, |m| vm.actors.partition_point(|&a| a <= m)) };
        self.scanned_max = self.scanned_max.max(vm.actors.last().copied());
        let trace = std::env::var_os("P2GAME_RIGS").is_some();
        for &a in vm.actors[first..].iter().chain(&replaced) {
            if vm.objects[a].deleted || self.rigs.contains_key(&a) {
                continue;
            }
            let mesh_path = rig_mesh(vm, a);
            let Some(path) = mesh_path.filter(|_| host.ensure(vm, a)) else {
                if trace && vm.class_is_a(vm.objects[a].class, "Pawn") {
                    println!(
                        "skip pawn {a} {}: mesh_actor={} DrawType={:?} Mesh={:?}",
                        vm.classes[vm.objects[a].class].name,
                        mesh_path.is_some(),
                        vm.get_prop(a, "DrawType"),
                        vm.get_prop(a, "Mesh")
                    );
                }
                continue;
            };
            let Some(mesh) = host.anims.borrow().get(&a).map(|x| x.mesh.clone()) else { continue };
            let skins = skins_of(vm, host, a);
            let Some(rig) = make.create(a, &mesh.obj, &skins) else {
                self.failed += 1;
                continue;
            };
            if trace {
                let l = vm.actor_loc(a);
                let owner = vm.get_prop(a, "Owner").and_then(|v| v.as_obj()).map(|o| vm.classes[vm.objects[o].class].name.clone()).unwrap_or_default();
                println!(
                    "rig {a}: {} mesh {} at ({:.0},{:.0},{:.0}) scale {:?} owner {owner} hidden {}",
                    vm.classes[vm.objects[a].class].name,
                    mesh.path,
                    l[0],
                    l[1],
                    l[2],
                    vm.get_prop(a, "DrawScale"),
                    vm.get_prop(a, "bHidden").is_some_and(|v| v.as_bool())
                );
            }
            self.rigs.insert(a, Tracked { rig, mesh: path.into(), skins: skins_sig(vm, a), generation: vm.objects[a].slots.generation() });
            n += 1;
        }
        self.refresh_skins(host, vm, make);
        n
    }

    /// Every 15 frames: rigs whose actor's `Skins` changed get the new materials (same mesh and
    /// skeleton), e.g. `SwapToBurnVictim` turning a corpse charred.
    fn refresh_skins(&mut self, host: &GameHost, vm: &Vm, make: &mut impl Rigs<Rig = R>) {
        if self.frames % 15 != 7 {
            return;
        }
        for (&a, t) in &mut self.rigs {
            let sig = skins_sig(vm, a);
            if sig == t.skins {
                continue;
            }
            let Some(mesh) = host.anims.borrow().get(&a).map(|x| x.mesh.clone()) else { continue };
            let skins = skins_of(vm, host, a);
            let Some(n) = make.reskin(&mut t.rig, &mesh.obj, &skins) else { continue };
            t.skins = sig;
            if std::env::var_os("P2GAME_RIGS").is_some() {
                println!("rig {a}: skins changed, {n} sections re-skinned");
            }
        }
    }

    /// A rigged non-player pawn to frame with the camera (`--view-npc`): (location, rotation).
    pub(crate) fn pick_npc(&self, vm: &Vm, skip: usize) -> Option<([f32; 3], [i32; 3])> {
        let mut v: Vec<ObjId> = self
            .rigs
            .keys()
            .copied()
            .filter(|&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "Pawn") && vm.get_prop(a, "Controller").and_then(|c| c.as_obj()).is_some_and(|c| !vm.class_is_a(vm.objects[c].class, "PlayerController")))
            .collect();
        v.sort();
        let a = *v.get(skip.min(v.len().saturating_sub(1)))?;
        Some((vm.actor_loc(a), vm.actor_rot(a)))
    }
}

/// `P2GAME_RIG_WATCH=ClassSubstr`: about once a second, the matching rigs' state.
pub(crate) struct Watch {
    filter: Option<String>,
    time: f32,
}

impl Watch {
    pub(crate) fn frame(vm: &Vm) -> Watch {
        static FRAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let on = FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 60 == 0;
        let filter = on.then(|| std::env::var("P2GAME_RIG_WATCH").ok().map(|s| s.to_ascii_lowercase())).flatten();
        let time = vm.level.and_then(|l| vm.field(l, prop!("TimeSeconds"))).map(|v| v.as_float()).unwrap_or(0.0);
        Watch { filter, time }
    }

    pub(crate) fn rig(&self, vm: &Vm, a: ObjId, hidden: bool, anims: &FastMap<ObjId, ActorAnim>) {
        if let Some(w) = &self.filter {
            if vm.classes[vm.objects[a].class].name.to_ascii_lowercase().contains(w.as_str()) {
                println!("RIGWATCH t={:.2} {} hidden {hidden} loc {:?} anim {}", self.time, vm.object_name(a), vm.actor_loc(a), anims.contains_key(&a));
            }
        }
    }
}

/// In first person the player's own body parts (head, glasses, body: separate attached actors in
/// POSTAL 2, owned through `MyHead`/`Base` rather than `Owner`) are not drawn, as the engine does
/// for the view target's `bOwnerNoSee` parts.
pub(crate) struct OwnBody {
    pawn: ObjId,
    head: Option<ObjId>,
}

impl OwnBody {
    /// What to leave out while the camera follows the player (`player_view`); None when the body
    /// is to be seen.
    pub(crate) fn hidden(vm: &Vm, player: Option<ObjId>, player_view: bool) -> Option<OwnBody> {
        let pc = player.filter(|_| player_view)?;
        // The behind view shows the Dude's own body.
        if p2game::frontend::third_person(vm, pc) {
            return None;
        }
        // A running Matinee scene owns the camera: the Dude is filmed from outside (intro
        // TrailerScene2 / DudeHeadsOut walks him out of the trailer) while his controller's
        // ViewTarget stays the pawn, so his body must stay visible.
        if p2game::cinema::cinema().is_some_and(|c| c.view.borrow().is_some()) {
            return None;
        }
        let pawn = vm.get_prop(pc, "Pawn").and_then(|v| v.as_obj())?;
        Some(OwnBody { pawn, head: vm.get_prop(pawn, "MyHead").and_then(|v| v.as_obj()) })
    }

    pub(crate) fn contains(&self, vm: &Vm, a: ObjId) -> bool {
        if a == self.pawn || self.head == Some(a) {
            return true;
        }
        let mut cur = Some(a);
        for _ in 0..6 {
            let Some(c) = cur else { return false };
            if c == self.pawn {
                return true;
            }
            cur = vm.get_prop(c, "Base").and_then(|v| v.as_obj()).or_else(|| vm.get_prop(c, "Owner").and_then(|v| v.as_obj()));
        }
        false
    }
}

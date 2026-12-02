//! Windowed rendering of VM-driven skeletal actors.
//!
//! Every live actor with `DrawType == DT_Mesh` and a skeletal `Mesh` gets a GPU-skinned rig
//! (p2anim's `RigCache`, with the actor's `Skins`). Its joints are posed every frame from the
//! actor's `AnimInstance` in [`GameHost`] (the same instance the animation natives drive), placed
//! at the actor's Location/Rotation/DrawScale. Heads, weapons and other bone attachments are
//! separate actors that the host moves to their bones, so they follow automatically. Actors
//! spawned by script at runtime are picked up as they appear; destroyed or hidden ones are hidden.

use uscript::prop;
use crate::gles::View;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use p2anim::runtime::AnimInstance;
use uscript::vm::FastMap;
use p2anim::rig::{RigAssets, RigCache, c_mat};
use p2game::host::{ActorAnim, GameHost, resolve_path, skel_actor_world};
use std::collections::{HashMap, HashSet};
use uscript::vm::{ObjId, Value, Vm};

/// `EDrawType::DT_Mesh`.
pub(crate) const DT_MESH: u8 = 2;

/// A rig posed from a VM actor's animation instance.
#[derive(Component)]
pub struct VmRig {
    pub actor: ObjId,
    pub joints: Vec<Entity>,
    pub sections: Vec<Entity>,
    /// Where the coarser meshes of [`pose_rigs`]' level-of-detail switch come from.
    pub asset: std::sync::Arc<p2anim::rig::RigAsset>,
    /// Level of detail the sections currently show (0 = full).
    pub lod: std::sync::atomic::AtomicU8,
}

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
fn pick_lod(dist: f32, current: usize, levels: usize) -> usize {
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

/// With p2gles, the world matrices of a skeleton's joints, kept on its first joint: p2gles reads
/// them straight from here, so the joints need no Bevy transforms (see [`detach_joints`]).
#[derive(Component, Default)]
pub struct JointPose(pub Vec<Mat4>);

/// With p2gles (`P2GAME_GLES_TRIM` key `joints`), takes the transforms off a freshly spawned
/// skeleton's joints and gives its first joint a [`JointPose`]. Bevy's transform systems would
/// otherwise visit every joint of every character (~15k entities) each frame, and the pose would
/// go matrix -> Transform -> GlobalTransform -> matrix. Returns whether it did.
pub(crate) fn detach_joints(commands: &mut Commands, joints: &[Entity]) -> bool {
    if !crate::gles::trimmed("joints") {
        return false;
    }
    for &j in joints {
        commands.entity(j).remove::<(Transform, GlobalTransform, bevy::transform::components::TransformTreeChanged)>();
    }
    if let Some(&first) = joints.first() {
        commands.entity(first).insert(JointPose(vec![Mat4::IDENTITY; joints.len()]));
    }
    true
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

fn skins_of(vm: &Vm, host: &GameHost, a: ObjId) -> Vec<Option<upkg::library::Obj>> {
    match vm.get_prop(a, "Skins") {
        Some(Value::Array(s)) => s.iter().map(|v| v.as_resource().and_then(|p| resolve_path(&host.lib, p, None))).collect(),
        _ => Vec::new(),
    }
}

/// Every 15 frames: rigs whose actor's `Skins` changed get the new materials (same mesh and
/// skeleton), e.g. `SwapToBurnVictim` turning a corpse charred.
fn refresh_skins(commands: &mut Commands, host: &GameHost, vm: &Vm, tracker: &mut RigTracker, existing: &Query<&VmRig>, cache: &mut RigCache, assets: &mut RigAssets) {
    if tracker.frames % 15 != 7 {
        return;
    }
    for (&a, tracked) in &mut tracker.rigs {
        let sig = skins_sig(vm, a);
        if sig == tracked.skins {
            continue;
        }
        let Ok(entities) = existing.get(tracked.entity) else { continue };
        let Some(mesh) = host.anims.borrow().get(&a).map(|x| x.mesh.clone()) else { continue };
        let skins = skins_of(vm, host, a);
        let Some(rig) = cache.rig(&host.lib, assets, &mesh.obj, &skins) else { continue };
        for (&section, (_, mat)) in entities.sections.iter().zip(&rig.parts) {
            commands.entity(section).try_insert(MeshMaterial3d(mat.clone()));
        }
        tracked.skins = sig;
        if std::env::var_os("P2GAME_RIGS").is_some() {
            println!("rig {a}: skins changed, {} sections re-skinned", rig.parts.len());
        }
    }
}

struct TrackedRig {
    entity: Entity,
    mesh: String,
    skins: u64,
    generation: u64,
}

#[derive(Default)]
pub struct RigTracker {
    rigs: HashMap<ObjId, TrackedRig>,
    pub failed: usize,
    /// Highest actor id scanned so far; new actors get higher ids (the object table only grows
    /// within a level), so each frame only looks at the tail.
    scanned_max: Option<ObjId>,
    frames: u32,
}

impl RigTracker {
    pub fn len(&self) -> usize {
        self.rigs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rigs.is_empty()
    }

    pub fn clear(&mut self) {
        self.rigs.clear();
        self.failed = 0;
        self.scanned_max = None;
    }
}

fn rig_mesh(vm: &Vm, a: ObjId) -> Option<&str> {
    // Skip first-person-only meshes (weapons, hands). The player's own `bOwnerNoSee` body still
    // gets a rig: the death/behind view shows it, and `ui::hide_own_body` hides it while the
    // camera looks through the pawn's eyes.
    if !matches!(vm.field(a, prop!("DrawType")), Some(Value::Byte(DT_MESH))) || vm.field(a, prop!("bOnlyOwnerSee")).is_some_and(Value::as_bool) {
        return None;
    }
    vm.field(a, prop!("Mesh")).and_then(Value::as_resource)
}

use p2game::ai::render_hidden;

/// A rigged non-player pawn to frame with the camera (`--view-npc`): (location, rotation).
pub fn pick_npc(vm: &Vm, tracker: &RigTracker, skip: usize) -> Option<([f32; 3], [i32; 3])> {
    let mut v: Vec<ObjId> = tracker
        .rigs
        .keys()
        .copied()
        .filter(|&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "Pawn") && vm.get_prop(a, "Controller").and_then(|c| c.as_obj()).is_some_and(|c| !vm.class_is_a(vm.objects[c].class, "PlayerController")))
        .collect();
    v.sort();
    let a = *v.get(skip.min(v.len().saturating_sub(1)))?;
    Some((vm.actor_loc(a), vm.actor_rot(a)))
}

/// Removes destroyed or replaced rigs and spawns rigs for actors with a skeletal mesh.
pub fn spawn_new_rigs(
    commands: &mut Commands,
    host: &GameHost,
    vm: &Vm,
    existing: &Query<&VmRig>,
    tracker: &mut RigTracker,
    cache: &mut RigCache,
    assets: &mut RigAssets,
) -> usize {
    let mut replaced = Vec::new();
    tracker.rigs.retain(|&a, rig| {
        let object = vm.objects.get(a).filter(|o| !o.deleted);
        if object.is_some_and(|o| o.slots.generation() == rig.generation) {
            return true;
        }
        let mesh = object.and_then(|_| rig_mesh(vm, a));
        if mesh.is_some_and(|path| path.eq_ignore_ascii_case(&rig.mesh)) {
            rig.generation = vm.objects[a].slots.generation();
            return true;
        }
        if let Ok(parts) = existing.get(rig.entity) {
            for &part in parts.joints.iter().chain(&parts.sections) {
                commands.entity(part).try_despawn();
            }
            commands.entity(rig.entity).try_despawn();
        }
        if mesh.is_some() {
            replaced.push(a);
        }
        false
    });
    let mut n = 0;
    // Newly spawned actors have ids above everything seen; a periodic full pass catches actors
    // whose Mesh/DrawType script set later.
    tracker.frames = tracker.frames.wrapping_add(1);
    let full = tracker.frames % 60 == 1;
    let first = if full { 0 } else { tracker.scanned_max.map_or(0, |m| vm.actors.partition_point(|&a| a <= m)) };
    tracker.scanned_max = tracker.scanned_max.max(vm.actors.last().copied());
    let trace = std::env::var_os("P2GAME_RIGS").is_some();
    for &a in vm.actors[first..].iter().chain(&replaced) {
        if vm.objects[a].deleted || tracker.rigs.contains_key(&a) {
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
        let Some(rig) = cache.rig(&host.lib, assets, &mesh.obj, &skins) else {
            tracker.failed += 1;
            continue;
        };
        let (joints, sections) = rig.spawn_entities(commands);
        detach_joints(commands, &joints);
        let e = commands.spawn((VmRig { actor: a, joints, sections, asset: rig.clone(), lod: std::sync::atomic::AtomicU8::new(0) }, Transform::IDENTITY, Visibility::default())).id();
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
        tracker.rigs.insert(a, TrackedRig { entity: e, mesh: path.into(), skins: skins_sig(vm, a), generation: vm.objects[a].slots.generation() });
        n += 1;
    }
    refresh_skins(commands, host, vm, tracker, existing, cache, assets);
    n
}

/// Characters get at least this bounding radius (metres): animation reaches past the bind pose.
const MIN_RADIUS: f32 = 3.0;

/// Whether any camera in `views` could draw the actor's rig. A ragdoll may lie away from its actor,
/// so it always counts.
fn in_view(vm: &Vm, a: ObjId, x: &p2game::host::ActorAnim, views: &[View]) -> bool {
    if x.inst.has_physics_pose() {
        return true;
    }
    let scale = vm.field(a, prop!("DrawScale")).map(|v| v.as_float()).filter(|s| *s > 0.0).unwrap_or(1.0);
    // Twice the bind pose's reach covers stretched poses.
    let radius = (x.inst.skeleton.reach() * scale * 2.0 / p2view::scene::UU_PER_M).max(MIN_RADIUS);
    let center = p2view::scene::to_bevy(vm.actor_loc(a));
    views.iter().any(|v| v.sees(center, radius))
}

/// Fewer stale poses than this are computed on the calling thread: waking workers costs more than
/// it saves.
const MIN_PARALLEL_POSES: usize = 8;

/// Brings the poses of `actors` up to date, spread over Bevy's compute threads. Each instance only
/// reads shared animation data and writes itself, so the result does not depend on the split.
/// `P2GAME_SERIAL_POSE=1` leaves the work to the caller's own bone queries.
fn evaluate_poses(anims: &mut FastMap<ObjId, ActorAnim>, actors: &HashSet<ObjId>) {
    if std::env::var_os("P2GAME_SERIAL_POSE").is_some() {
        return;
    }
    let mut stale: Vec<&mut AnimInstance> = anims.iter_mut().filter(|(a, x)| x.inst.pose_is_stale() && actors.contains(a)).map(|(_, x)| &mut x.inst).collect();
    let pool = ComputeTaskPool::get();
    let threads = pool.thread_num();
    if threads < 2 || stale.len() < MIN_PARALLEL_POSES {
        return;
    }
    // A few chunks per thread: skeletons differ in size.
    let chunk = stale.len().div_ceil(threads * 2).max(1);
    pool.scope(|scope| {
        for poses in stale.chunks_mut(chunk) {
            scope.spawn(async move {
                for pose in poses {
                    pose.evaluate();
                }
            });
        }
    });
}

/// Poses rigs from their actors' animation instances and placement. With `views`, only the rigs one
/// of those cameras could draw: the others are hidden and cost neither a pose nor their joint
/// transforms (the script side reads bones through the instance, which computes them on demand).
pub fn pose_rigs(host: &GameHost, vm: &Vm, views: Option<&[View]>, rigs: &Query<&VmRig>, tfs: &mut Query<&mut Transform, Without<VmRig>>, poses: &mut Query<&mut JointPose>, vis: &mut Query<&mut Visibility, Without<VmRig>>, meshes: &mut Query<&mut Mesh3d, Without<VmRig>>) {
    let c = c_mat();
    let ci = c.inverse();
    let mut anims = host.anims.borrow_mut();
    // `P2GAME_RIG_WATCH=ClassSubstr`: about once a second, the matching rigs' state.
    let watch = std::env::var("P2GAME_RIG_WATCH").ok().map(|s| s.to_ascii_lowercase());
    let tick = vm.level.and_then(|l| vm.field(l, prop!("TimeSeconds"))).map(|v| v.as_float()).unwrap_or(0.0);
    static WATCH_FRAME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let wf = WATCH_FRAME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Who is drawn first, then their poses (in parallel), then the joint transforms.
    let rigs: Vec<(&VmRig, bool)> = rigs.iter().map(|r| (r, render_hidden(vm, r.actor) || views.is_some_and(|views| anims.get(&r.actor).is_some_and(|x| !in_view(vm, r.actor, x, views))))).collect();
    evaluate_poses(&mut anims, &rigs.iter().filter(|(_, hidden)| !hidden).map(|(r, _)| r.actor).collect());
    for (r, hidden) in rigs {
        if let Some(w) = &watch {
            if wf % 60 == 0 && vm.classes[vm.objects[r.actor].class].name.to_ascii_lowercase().contains(w.as_str()) {
                let sec_vis: Vec<String> = r.sections.iter().filter_map(|&s| vis.get(s).ok().map(|v| format!("{v:?}"))).collect();
                println!("RIGWATCH t={tick:.2} {} hidden {hidden} loc {:?} anim {} sections {:?}", vm.object_name(r.actor), vm.actor_loc(r.actor), anims.contains_key(&r.actor), sec_vis);
            }
        }
        for &s in &r.sections {
            if let Ok(mut v) = vis.get_mut(s) {
                let want = if hidden { Visibility::Hidden } else { Visibility::Inherited };
                if *v != want {
                    *v = want;
                }
            }
        }
        if hidden {
            continue;
        }
        if let Some(views) = views.filter(|_| !r.asset.lods.is_empty()) {
            let scale = vm.field(r.actor, prop!("DrawScale")).map(|v| v.as_float()).filter(|s| *s > 0.0).unwrap_or(1.0);
            let at = p2view::scene::to_bevy(vm.actor_loc(r.actor));
            let dist = views.iter().map(|v| (v.pos - at).length()).fold(f32::INFINITY, f32::min) / scale;
            let current = r.lod.load(std::sync::atomic::Ordering::Relaxed) as usize;
            let want = pick_lod(dist, current, r.asset.lods.len() + 1);
            if want != current {
                r.lod.store(want as u8, std::sync::atomic::Ordering::Relaxed);
                for (i, &s) in r.sections.iter().enumerate() {
                    let Ok(mut m) = meshes.get_mut(s) else { continue };
                    // The wanted level, or the nearest finer one that has faces for this part.
                    let handle = (1..=want).rev().find_map(|k| r.asset.lods[k - 1][i].as_ref()).unwrap_or(&r.asset.parts[i].0);
                    if m.0 != *handle {
                        m.0 = handle.clone();
                    }
                }
            }
        }
        let Some(x) = anims.get_mut(&r.actor) else {
            // `P2GAME_RIG_TRACE=1`: a visible rig whose actor has no anim instance keeps its
            // last joint transforms (frozen in place).
            if std::env::var_os("P2GAME_RIG_TRACE").is_some() {
                println!("RIG frozen {} {} loc {:?} base {:?}", r.actor, vm.object_name(r.actor), vm.actor_loc(r.actor), vm.field(r.actor, prop!("Base")).and_then(|v| v.as_obj()).map(|b| vm.object_name(b)));
            }
            continue;
        };
        let to_world = skel_actor_world(vm, r.actor, x.inst.skeleton.mesh_xform) * x.inst.skeleton.mesh_xform;
        if let Some(mut pose) = r.joints.first().and_then(|&j| poses.get_mut(j).ok()) {
            let to_bevy = c * to_world;
            pose.0.clear();
            pose.0.extend(x.inst.bone_matrices().iter().map(|m| to_bevy * *m * ci));
            continue;
        }
        for (e, m) in r.joints.iter().zip(x.inst.bone_matrices()) {
            if let Ok(mut tf) = tfs.get_mut(*e) {
                *tf = Transform::from_matrix(c * to_world * *m * ci);
            }
        }
    }
}

/// Bundles the asset collections p2anim's rig builder needs.
pub fn rig_assets<'a>(
    meshes: &'a mut Assets<Mesh>,
    materials: &'a mut Assets<StandardMaterial>,
    images: &'a mut Assets<Image>,
    bindposes: &'a mut Assets<SkinnedMeshInverseBindposes>,
) -> RigAssets<'a> {
    RigAssets { meshes, materials, images, bindposes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::SystemState;
    use p2game::{boot::Game, config::BootConfig, level::World as ScriptWorld};
    use std::sync::Arc;

    #[test]
    fn a_replaced_pawn_mesh_rebuilds_the_rig_and_frees_its_old_joints() {
        let root = p2game::game_root(None);
        if !root.join("Maps").is_dir() {
            return;
        }
        let cfg = BootConfig::load(&root.join("System")).unwrap();
        let mut script = ScriptWorld::new(cfg).unwrap();
        let map = upkg::Package::open(script.files.path("police").unwrap()).unwrap();
        let level = script.load_level(Arc::new(map));
        let mut game = Game::new(script, level, None);
        game.begin_play("");

        let host = &game.host;
        let vm = &mut game.world.vm;
        let actor = vm.actors.iter().copied().find(|&a| {
            !vm.objects[a].deleted && rig_mesh(vm, a).is_some() && vm.get_prop(a, "MyHead").and_then(Value::as_obj).is_some()
        }).expect("pawn with a head");
        let head = vm.get_prop(actor, "MyHead").and_then(Value::as_obj).unwrap();
        let bone = vm.get_prop(head, "AttachmentBone").unwrap().as_name();
        let old_mesh = rig_mesh(vm, actor).unwrap();
        let replacement = vm.actors.iter().filter_map(|&a| rig_mesh(vm, a)).find(|path| {
            *path != old_mesh && host.mesh(path).is_some_and(|m| m.skeleton.bone(&bone).is_some())
        }).expect("another mesh with the same head bone").to_string();

        let mut renderer = World::new();
        let mut systems = SystemState::<(Commands, Query<&VmRig>)>::new(&mut renderer);
        let (mut meshes, mut materials, mut images, mut bindposes) = Default::default();
        let mut cache = RigCache::default();
        let mut tracker = RigTracker::default();
        let mut sync = |renderer: &mut World, vm: &Vm, tracker: &mut RigTracker| {
            let (mut commands, existing) = systems.get_mut(renderer).unwrap();
            let mut assets = rig_assets(&mut meshes, &mut materials, &mut images, &mut bindposes);
            spawn_new_rigs(&mut commands, host, vm, &existing, tracker, &mut cache, &mut assets);
            systems.apply(renderer);
        };
        sync(&mut renderer, vm, &mut tracker);
        let old = tracker.rigs[&actor].entity;
        let old_parts = renderer.get::<VmRig>(old).unwrap().joints.clone();
        assert!(vm.set_prop(actor, "Mesh", Value::Resource(replacement.clone())));
        sync(&mut renderer, vm, &mut tracker);
        assert_eq!(tracker.rigs[&actor].mesh, replacement);
        let new = tracker.rigs[&actor].entity;
        assert_ne!(old, new);
        assert!(renderer.get_entity(old).is_err());
        assert!(old_parts.iter().all(|&joint| renderer.get_entity(joint).is_err()));
        assert!(host.anims.borrow()[&actor].inst.attachments().any(|(&id, _)| id == head as u64));

        let new_parts = renderer.get::<VmRig>(new).unwrap().joints.clone();
        assert!(vm.destroy_actor(actor));
        sync(&mut renderer, vm, &mut tracker);
        assert!(!tracker.rigs.contains_key(&actor));
        assert!(renderer.get_entity(new).is_err());
        assert!(new_parts.iter().all(|&joint| renderer.get_entity(joint).is_err()));
    }
}

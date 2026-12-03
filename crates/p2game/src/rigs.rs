//! Windowed rendering of VM-driven skeletal actors.
//!
//! Every live actor with `DrawType == DT_Mesh` and a skeletal `Mesh` gets a GPU-skinned rig
//! (p2anim's `RigCache`, with the actor's `Skins`). Its joints are posed every frame from the
//! actor's `AnimInstance` in [`GameHost`] (the same instance the animation natives drive), placed
//! at the actor's Location/Rotation/DrawScale. Heads, weapons and other bone attachments are
//! separate actors that the host moves to their bones, so they follow automatically. Actors
//! spawned by script at runtime are picked up as they appear; destroyed or hidden ones are hidden.

use crate::draw::characters::{bounds, draw_scale, mesh_to_world, pick_lod, render_hidden, Rigs, Watch};
use crate::gles::View;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use p2anim::runtime::AnimInstance;
use uscript::vm::FastMap;
use p2anim::rig::{RigAssets, RigCache, c_mat};
use p2game::host::{ActorAnim, GameHost};
use std::collections::HashSet;
use upkg::library::Obj;
use uscript::prop;
use uscript::vm::{ObjId, Value, Vm};

pub type RigTracker = crate::draw::characters::RigTracker<Entity>;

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

/// The Bevy side of the rigs: entities for the joints and sections under one carrying [`VmRig`].
struct Spawner<'a, 'w, 's, 'q, 'qs, 'd, 'as_> {
    commands: &'a mut Commands<'w, 's>,
    host: &'a GameHost,
    existing: &'a Query<'q, 'qs, &'d VmRig>,
    cache: &'a mut RigCache,
    assets: &'a mut RigAssets<'as_>,
}

impl Rigs for Spawner<'_, '_, '_, '_, '_, '_, '_> {
    type Rig = Entity;

    fn create(&mut self, actor: ObjId, mesh: &Obj, skins: &[Option<Obj>]) -> Option<Entity> {
        let rig = self.cache.rig(&self.host.lib, self.assets, mesh, skins)?;
        let (joints, sections) = rig.spawn_entities(self.commands);
        detach_joints(self.commands, &joints);
        Some(self.commands.spawn((VmRig { actor, joints, sections, asset: rig.clone(), lod: std::sync::atomic::AtomicU8::new(0) }, Transform::IDENTITY, Visibility::default())).id())
    }

    fn remove(&mut self, rig: Entity) {
        if let Ok(parts) = self.existing.get(rig) {
            for &part in parts.joints.iter().chain(&parts.sections) {
                self.commands.entity(part).try_despawn();
            }
            self.commands.entity(rig).try_despawn();
        }
    }

    fn reskin(&mut self, rig: &mut Entity, mesh: &Obj, skins: &[Option<Obj>]) -> Option<usize> {
        let entities = self.existing.get(*rig).ok()?;
        let asset = self.cache.rig(&self.host.lib, self.assets, mesh, skins)?;
        for (&section, (_, mat)) in entities.sections.iter().zip(&asset.parts) {
            self.commands.entity(section).try_insert(MeshMaterial3d(mat.clone()));
        }
        Some(asset.parts.len())
    }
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
    tracker.sync(host, vm, &mut Spawner { commands, host, existing, cache, assets })
}

/// Whether any camera in `views` could draw the actor's rig.
fn in_view(vm: &Vm, a: ObjId, x: &ActorAnim, views: &[View]) -> bool {
    bounds(vm, a, x).is_none_or(|(center, radius)| views.iter().any(|v| v.sees(center, radius)))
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
    let watch = Watch::frame(vm);
    // Who is drawn first, then their poses (in parallel), then the joint transforms.
    let rigs: Vec<(&VmRig, bool)> = rigs.iter().map(|r| (r, render_hidden(vm, r.actor) || views.is_some_and(|views| anims.get(&r.actor).is_some_and(|x| !in_view(vm, r.actor, x, views))))).collect();
    evaluate_poses(&mut anims, &rigs.iter().filter(|(_, hidden)| !hidden).map(|(r, _)| r.actor).collect());
    for (r, hidden) in rigs {
        watch.rig(vm, r.actor, hidden, &anims);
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
            let scale = draw_scale(vm, r.actor);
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
        let to_world = mesh_to_world(vm, r.actor, x);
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
    use crate::draw::characters::rig_mesh;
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
        let old = tracker.rigs[&actor].rig;
        let old_parts = renderer.get::<VmRig>(old).unwrap().joints.clone();
        assert!(vm.set_prop(actor, "Mesh", Value::Resource(replacement.clone())));
        sync(&mut renderer, vm, &mut tracker);
        assert_eq!(tracker.rigs[&actor].mesh, replacement);
        let new = tracker.rigs[&actor].rig;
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

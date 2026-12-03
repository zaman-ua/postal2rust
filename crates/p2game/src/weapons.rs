//! First-person weapon view and weapon/firing diagnostics.
//!
//! `Weapon.RenderOverlays` (called from the HUD's PostRender) places the weapon actor at the
//! player's eye (`CalcDrawOffset`, `PlayerViewOffset`) and calls `Canvas.DrawActor(self, false,
//! ClearZ, DisplayFOV)`. The Canvas native records each call (`p2canvas::natives::ActorDraw`). This
//! module renders those actors the way the engine does: a skinned rig per drawn actor, posed by the
//! actor's own `AnimInstance` (so the script's PlayAnim/LoopAnim fire, reload and idle animations
//! show), drawn by an overlay camera with its own depth buffer (the ClearZ) at the canvas camera's
//! position and `DisplayFOV`, under the 2D canvas.
//!
//! The rigs live on render layer [`FP_LAYER`], so the world camera never sees them and the overlay
//! camera sees nothing else.

use crate::draw::firstperson::{camera_pose, canvas_darken, canvas_requests, horizontal_fov, key_direction, key_lux, requests, vertical_fov, Requests};
use crate::draw::testhooks::TestHooks;
use crate::window::Sim;
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use p2anim::rig::{RigCache, c_mat};
use p2canvas::natives::{self, ActorDraw};
use p2game::host::{actor_world, resolve_path};
use std::collections::HashMap;
use uscript::prop;
use uscript::vm::{ObjId, Value};

/// Render layer of first-person overlay meshes.
pub(crate) const FP_LAYER: usize = 7;

pub(crate) struct WeaponsPlugin;

/// Diagnostics of the player's life and spawns (`P2GAME_FP_TRACE`). The viewport queries weapon and
/// HUD script make are answered by [`p2game::viewport`].
struct TraceExt;

impl uscript::host::Host for TraceExt {
    fn actor_spawned(&self, vm: &mut uscript::vm::Vm, actor: ObjId) {
        if std::env::var("P2GAME_FP_TRACE").is_ok() {
            let c = &vm.classes[vm.objects[actor].class].name;
            if !c.starts_with("ScriptedTrigger") {
                println!("SPAWN {} at {:?}", c, vm.get_prop(actor, "Location").map(|v| v.as_vec()));
            }
        }
    }

    fn actor_destroyed(&self, vm: &mut uscript::vm::Vm, actor: ObjId) {
        // Diagnostics: who destroys player pawns (`P2GAME_FP_TRACE`).
        if std::env::var("P2GAME_FP_TRACE").is_err() {
            return;
        }
        let c = vm.objects[actor].class;
        if vm.class_is_a(c, "Pawn") {
            let ctrl = vm.get_prop(actor, "Controller").and_then(|v| v.as_obj());
            let player = ctrl.is_some_and(|k| vm.class_is_a(vm.objects[k].class, "PlayerController")) || vm.classes[c].name.contains("Dude");
            if player {
                let lhb = vm.get_prop(actor, "LastHitBy").and_then(|v| v.as_obj());
                let lhb_pawn = lhb.and_then(|k| vm.get_prop(k, "Pawn")).and_then(|v| v.as_obj());
                println!(
                    "DESTROY {} health {:?} lastdamage {:?} lasthitby {:?} ({:?} at {:?}); stack:",
                    vm.object_name(actor),
                    vm.get_prop(actor, "Health"),
                    vm.get_prop(actor, "LastDamageType"),
                    lhb.map(|k| vm.object_name(k)),
                    lhb_pawn.map(|p| vm.object_name(p)),
                    lhb_pawn.and_then(|p| vm.get_prop(p, "Location")).map(|v| v.as_vec())
                );
                for f in vm.backtrace() {
                    println!("    {f}");
                }
            }
        }
    }
}

fn level_hook(host: &p2game::host::GameHost, _vm: &mut uscript::vm::Vm) {
    host.add_ext(std::rc::Rc::new(TraceExt));
}

/// Registers the weapons extension host for every level (and the running one).
pub(crate) fn install(sim: &mut Sim) {
    p2game::host::register_level_hook(level_hook);
    level_hook(&sim.game.host, &mut sim.game.world.vm);
}

impl Plugin for WeaponsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<FpState>()
            .init_resource::<CanvasMeshes>()
            .add_systems(Update, exec_hook.before(crate::ui::ui_frame))
            .add_systems(Update, (fp_weapon, canvas_meshes).chain().after(crate::ui::ui_frame));
    }
}

/// The overlay camera marker.
#[derive(Component)]
pub(crate) struct FpCamera;

/// The test hooks of [`crate::draw::testhooks`].
fn exec_hook(mut sim: NonSendMut<Sim>, mut hooks: Local<TestHooks>, mut commands: Commands, mut exit: MessageWriter<AppExit>) {
    let wanted = hooks.run(&mut sim.game);
    for path in wanted.shots {
        commands.spawn(bevy::render::view::screenshot::Screenshot::primary_window()).observe(bevy::render::view::screenshot::save_to_disk(path));
    }
    if wanted.exit {
        exit.write(AppExit::Success);
    }
}

/// Render layer and camera order of static meshes drawn by Canvas.DrawActor: above the 2D canvas
/// (order 100), as UE2 draws DrawActor into the frame after the canvas items queued before it.
const CANVAS_MESH_LAYER: usize = 8;

/// Static mesh actors drawn through Canvas.DrawActor this frame (MapScreen HeadMarker /
/// TrailMarker, the "you are here" arrow and its dashes, FIDELITY #49), and their entities.
#[derive(Resource, Default)]
struct CanvasMeshes {
    draws: Vec<ActorDraw>,
    meshes: crate::dynmesh::DynMeshTracker,
    shown: HashMap<ObjId, (String, Vec<Entity>)>,
    camera: Option<Entity>,
    level_key: usize,
}

#[derive(Component)]
struct CanvasMeshCamera;

#[allow(clippy::too_many_arguments)]
fn canvas_meshes(
    mut commands: Commands,
    sim: NonSend<Sim>,
    mut st: ResMut<CanvasMeshes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut cams: Query<(&mut Transform, &mut Projection, &mut Camera), With<CanvasMeshCamera>>,
    mut tfs: Query<&mut Transform, Without<CanvasMeshCamera>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    let st = &mut *st;
    let vm = &sim.game.world.vm;
    let level_key = sim.game.level_serial as usize;
    if st.level_key != level_key {
        for (_, (_, es)) in st.shown.drain() {
            for e in es {
                commands.entity(e).despawn();
            }
        }
        st.level_key = level_key;
        st.draws.clear();
    }
    if st.camera.is_none() {
        let e = commands
            .spawn((
                Camera3d::default(),
                Camera { order: 110, clear_color: ClearColorConfig::None, is_active: false, ..default() },
                Projection::Perspective(PerspectiveProjection { fov: 60f32.to_radians(), near: 0.02, far: 100.0, ..default() }),
                Transform::IDENTITY,
                RenderLayers::layer(CANVAS_MESH_LAYER),
                // Canvas props are unlit in UE2's DrawActor of the map screen: full ambient.
                AmbientLight { color: Color::WHITE, brightness: 4000.0, affects_lightmapped_meshes: true },
                bevy::core_pipeline::tonemapping::Tonemapping::None,
                CanvasMeshCamera,
            ))
            .id();
        st.camera = Some(e);
        return;
    }
    let Ok((mut cam_tf, mut proj, mut cam)) = cams.single_mut() else { return };
    let wanted = canvas_requests(vm, &st.draws);
    cam.is_active = !wanted.is_empty();
    // Drop entities of actors no longer drawn (or whose mesh changed).
    let keep: Vec<ObjId> = wanted.iter().map(|w| w.0).collect();
    st.shown.retain(|a, (p, es)| {
        let ok = wanted.iter().any(|w| w.0 == *a && w.2 == *p);
        if !ok || !keep.contains(a) {
            for &e in es.iter() {
                commands.entity(e).despawn();
            }
        }
        ok
    });
    if wanted.is_empty() {
        return;
    }
    let c = natives::with_context(|ctx| ctx.camera);
    let aspect = windows.single().map(|w| w.width() / w.height().max(1.0)).unwrap_or(16.0 / 9.0);
    if let Projection::Perspective(p) = &mut *proj {
        p.fov = vertical_fov(horizontal_fov(wanted.iter().map(|w| w.1), c.fov), aspect);
    }
    let (pos, fwd, up) = camera_pose(&c);
    *cam_tf = Transform::from_translation(pos).looking_to(fwd, up);
    let cm = c_mat();
    let ci = cm.inverse();
    let lib = &sim.game.host.lib;
    for (a, _, path) in &wanted {
        if !st.shown.contains_key(a) {
            let skins: Vec<Option<upkg::library::Obj>> = match vm.get_prop(*a, "Skins") {
                Some(Value::Array(s)) => s.iter().map(|v| v.as_resource().and_then(|p| resolve_path(lib, p, None))).collect(),
                _ => Vec::new(),
            };
            let darken = canvas_darken(lib, path, skins.first().and_then(|s| s.as_ref()));
            let es: Vec<Entity> = st
                .meshes
                .sections(lib, path, &skins, &mut meshes, &mut materials, &mut images)
                .unwrap_or_default()
                .into_iter()
                .map(|(m, mat)| {
                    // Unlit copy: the canvas draws these at their texture colour.
                    let mut src = materials.get(&mat).cloned().unwrap_or_default();
                    // Shader OB_Darken (MapScreen's ArrowBox: a cyan arrow on black) multiplies
                    // the frame by (1 - texel): Multiply with an inverted texture copy gives the
                    // red arrow over the map.
                    if darken {
                        let inv = src.base_color_texture.as_ref().and_then(|h| images.get(h)).cloned().map(|mut img| {
                            if let Some(d) = img.data.as_mut() {
                                for p in d.chunks_exact_mut(4) {
                                    for c in &mut p[..3] {
                                        *c = 255 - *c;
                                    }
                                }
                            }
                            img
                        });
                        if let Some(img) = inv {
                            src.base_color_texture = Some(images.add(img));
                            src.alpha_mode = AlphaMode::Multiply;
                        }
                    }
                    let mat = materials.add(StandardMaterial { unlit: true, fog_enabled: false, ..src });
                    commands.spawn((Mesh3d(m), MeshMaterial3d(mat), Transform::from_matrix(cm * actor_world(vm, *a) * ci), RenderLayers::layer(CANVAS_MESH_LAYER))).id()
                })
                .collect();
            if std::env::var_os("P2GAME_FP_TRACE").is_some() {
                println!("canvas mesh {} {path} at {:?}: {} sections", vm.object_name(*a), vm.actor_loc(*a), es.len());
            }
            st.shown.insert(*a, (path.clone(), es));
        }
        let tf = Transform::from_matrix(cm * actor_world(vm, *a) * ci);
        for &e in &st.shown[a].1 {
            if let Ok(mut t) = tfs.get_mut(e) {
                *t = tf;
            }
        }
    }
}

/// The view-model key light (FP_LAYER only).
#[derive(Component)]
struct FpKeyLight;

/// The view model's ambient light (`P2GAME_FP_AMBIENT`).
fn fp_ambient() -> f32 {
    std::env::var("P2GAME_FP_AMBIENT").ok().and_then(|s| s.parse().ok()).unwrap_or(1000.0)
}

/// A first-person rig for one VM actor.
struct FpRig {
    root: Entity,
    joints: Vec<Entity>,
    sections: Vec<Entity>,
    mesh: String,
}

impl FpRig {
    fn despawn(&self, commands: &mut Commands) {
        // GLES joints have no ChildOf relationship to the view-model root.
        for &joint in &self.joints {
            commands.entity(joint).try_despawn();
        }
        commands.entity(self.root).try_despawn();
    }
}

#[cfg(test)]
#[test]
fn first_person_rig_releases_joints_without_a_parent() {
    let mut world = World::new();
    let root = world.spawn_empty().id();
    let joint = world.spawn_empty().id();
    let section = world.spawn(ChildOf(root)).id();
    let rig = FpRig { root, joints: vec![joint], sections: vec![section], mesh: String::new() };
    let mut queue = bevy::ecs::world::CommandQueue::default();
    rig.despawn(&mut Commands::new(&mut queue, &world));
    queue.apply(&mut world);
    assert!([root, joint, section].iter().all(|&e| world.get_entity(e).is_err()));
}

#[derive(Resource, Default)]
struct FpState {
    rigs: HashMap<ObjId, FpRig>,
    /// Actors whose mesh could not be rigged (skip retrying every frame).
    failed: HashMap<ObjId, String>,
    level_key: usize,
    logged: u32,
}

#[allow(clippy::too_many_arguments)]
fn fp_weapon(
    mut commands: Commands,
    mut sim: NonSendMut<Sim>,
    mut st: ResMut<FpState>,
    mut cache: ResMut<RigCache>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut cams: Query<(&mut Transform, &mut Projection, &mut Camera), With<FpCamera>>,
    mut keys: Query<(&mut Transform, &mut DirectionalLight), (With<FpKeyLight>, Without<FpCamera>)>,
    suns: Query<(&DirectionalLight, &GlobalTransform), Without<FpKeyLight>>,
    mut tfs: Query<&mut Transform, (Without<FpCamera>, Without<FpKeyLight>)>,
    mut vis: Query<&mut Visibility>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut canvas: ResMut<CanvasMeshes>,
    mut poses: Query<&mut crate::rigs::JointPose>,
) {
    let host = sim.game.host.clone();
    let mut draws: Vec<ActorDraw> = natives::with_context(|ctx| std::mem::take(&mut ctx.actor_draws));
    // New level: clear cached rigs and requests before looking up their recycled object IDs.
    let level_key = sim.game.level_serial as usize;
    let vm = &mut sim.game.world.vm;
    if st.level_key != level_key {
        for (_, rig) in st.rigs.drain() {
            rig.despawn(&mut commands);
        }
        st.failed.clear();
        st.level_key = level_key;
        draws.clear();
    }
    let live = |a: ObjId| vm.objects.get(a).is_some_and(|o| !o.deleted);
    st.rigs.retain(|&a, rig| {
        if live(a) {
            return true;
        }
        rig.despawn(&mut commands);
        false
    });
    st.failed.retain(|&a, _| live(a));
    let traced = !draws.is_empty() && std::env::var_os("P2GAME_FP_TRACE").is_some() && st.logged < 3;
    if traced {
        st.logged += 1;
    }
    // Static mesh DrawActors go to canvas_meshes, which draws them above the canvas.
    let Requests { view_model: wanted, statics } = requests(&host, vm, draws, traced);
    canvas.draws = statics;
    if let Ok(w) = windows.single() {
        p2game::viewport::set_size(w.physical_width(), w.physical_height());
    }

    // Overlay camera (spawned once).
    if cams.is_empty() {
        commands.spawn((
            Camera3d::default(),
            // Above the world (0) and sky (-1), below the 2D canvas (100); no colour clear, fresh depth.
            Camera { order: 50, clear_color: ClearColorConfig::None, ..default() },
            Projection::Perspective(PerspectiveProjection { fov: 60f32.to_radians(), near: 0.02, far: 100.0, ..default() }),
            Transform::IDENTITY,
            RenderLayers::layer(FP_LAYER),
            // UE2 lights the view model with its AmbientGlow (128 = half bright, shown at about the
            // texture's own colour), not the zone's tinted ambient: neutral ambient plus a soft
            // key light that only this layer sees.
            AmbientLight { color: Color::WHITE, brightness: fp_ambient(), affects_lightmapped_meshes: true },
            FpCamera,
            // No point/spot lights on this layer: one light cluster (P2VIEW_OVERLAY_CLUSTERS=grid restores Bevy's default grid).
            p2view::outdoor::overlay_cluster_config(),
        ));
        commands.spawn((
            DirectionalLight { illuminance: key_lux(), shadow_maps_enabled: false, ..default() },
            Transform::from_xyz(0.0, 0.0, 0.0).looking_to(Vec3::new(-0.3, -0.6, -1.0), Vec3::Y),
            RenderLayers::layer(FP_LAYER),
            FpKeyLight,
        ));
        return;
    }
    let Ok((mut cam_tf, mut proj, mut cam)) = cams.single_mut() else { return };

    cam.is_active = !wanted.is_empty() && std::env::var_os("P2GAME_NO_FP").is_none();

    let c = natives::with_context(|ctx| ctx.camera);
    let fov_h = horizontal_fov(wanted.iter().map(|w| w.1), c.fov);
    let aspect = windows.single().map(|w| w.width() / w.height().max(1.0)).unwrap_or(16.0 / 9.0);
    let fov_v = vertical_fov(fov_h, aspect);
    if let Projection::Perspective(p) = &mut *proj {
        p.fov = fov_v;
    }
    let (pos, fwd, up) = camera_pose(&c);
    *cam_tf = Transform::from_translation(pos).looking_to(fwd, up);
    // The key light: the level sun's direction when it reaches the eye, else from above, slightly
    // left of and behind the eye.
    if let Ok((mut ltf, mut light)) = keys.single_mut() {
        let sun = suns.iter().max_by(|a, b| a.0.illuminance.total_cmp(&b.0.illuminance));
        let key_dir = key_direction(c.location, fwd, up, sun.map(|s| s.1.forward().as_vec3()));
        *ltf = Transform::from_translation(pos).looking_to(key_dir, if key_dir.normalize_or_zero().y.abs() > 0.99 { fwd } else { Vec3::Y });
        // UE2 lights the view model with the level's lights like any actor: outdoors the warm
        // sun colours the hands (FIDELITY #15). Take the colour of the level's brightest sun.
        let color = sun.map(|s| s.0.color).unwrap_or(Color::WHITE);
        if light.color != color {
            light.color = color;
        }
    }
    if std::env::var_os("P2GAME_FP_TRACE").is_some() && st.logged < 6 && !wanted.is_empty() {
        st.logged += 1;
        let a = wanted[0].0;
        println!(
            "FP cam ue {:?} rot {:?} -> bevy {pos:?} fwd {fwd:?}; weapon ue {:?} rot {:?} scale {:?}; fov_h {fov_h} fov_v {:.1}",
            c.location,
            c.rotation,
            vm.actor_loc(a),
            vm.actor_rot(a),
            vm.get_prop(a, "DrawScale"),
            fov_v.to_degrees()
        );
    }

    // Rigs for the drawn actors.
    let mut assets = crate::rigs::rig_assets(&mut meshes, &mut materials, &mut images, &mut bindposes);
    for &(a, _) in &wanted {
        let Some(mesh_path) = vm.field(a, prop!("Mesh")).and_then(Value::as_resource) else {
            if !st.failed.contains_key(&a) {
                println!("FP rig FAILED for {}: no Mesh ({:?})", vm.object_name(a), vm.get_prop(a, "Mesh"));
                st.failed.insert(a, String::new());
            }
            continue;
        };
        if st.rigs.get(&a).is_some_and(|r| r.mesh.eq_ignore_ascii_case(mesh_path)) || st.failed.get(&a).is_some_and(|m| m.eq_ignore_ascii_case(mesh_path)) {
            continue;
        }
        if let Some(old) = st.rigs.remove(&a) {
            old.despawn(&mut commands);
        }
        if !host.ensure(vm, a) {
            println!("FP rig FAILED for {} ({mesh_path}): skeletal mesh not resolved", vm.object_name(a));
            st.failed.insert(a, mesh_path.into());
            continue;
        }
        let Some(mesh) = host.anims.borrow().get(&a).map(|x| x.mesh.clone()) else { continue };
        let skins: Vec<Option<upkg::library::Obj>> = match vm.get_prop(a, "Skins") {
            Some(Value::Array(s)) => s.iter().map(|v| v.as_resource().and_then(|p| resolve_path(&host.lib, p, None))).collect(),
            _ => Vec::new(),
        };
        let Some(rig) = cache.rig(&host.lib, &mut assets, &mesh.obj, &skins) else {
            println!("FP rig FAILED for {} ({mesh_path}): rig build failed", vm.object_name(a));
            st.failed.insert(a, mesh_path.into());
            continue;
        };
        let (joints, sections) = rig.spawn_entities(&mut commands);
        let root = commands.spawn((Transform::IDENTITY, Visibility::default())).id();
        // Detached joints have no transform to parent; the pose below is world space either way
        // (the root stays at identity).
        let detached = crate::rigs::detach_joints(&mut commands, &joints);
        for &e in joints.iter().filter(|_| !detached).chain(&sections) {
            commands.entity(e).insert(ChildOf(root));
        }
        for &s in &sections {
            commands.entity(s).insert(RenderLayers::layer(FP_LAYER));
        }
        println!("FP rig for {} ({mesh_path})", vm.object_name(a));
        st.rigs.insert(a, FpRig { root, joints, sections, mesh: mesh_path.into() });
    }

    // Pose and show the drawn ones; hide the rest.
    let cm = c_mat();
    let ci = cm.inverse();
    let mut anims = host.anims.borrow_mut();
    for (a, r) in st.rigs.iter() {
        let drawn = wanted.iter().any(|w| w.0 == *a);
        if let Ok(mut v) = vis.get_mut(r.root) {
            let want = if drawn { Visibility::Inherited } else { Visibility::Hidden };
            if *v != want {
                *v = want;
            }
        }
        if !drawn {
            continue;
        }
        let Some(x) = anims.get_mut(a) else { continue };
        let to_world = p2game::host::skel_actor_world(vm, *a, x.inst.skeleton.mesh_xform) * x.inst.skeleton.mesh_xform;
        if let Some(mut pose) = r.joints.first().and_then(|&j| poses.get_mut(j).ok()) {
            let to_bevy = cm * to_world;
            pose.0.clear();
            pose.0.extend(x.inst.bone_matrices().iter().map(|m| to_bevy * *m * ci));
            continue;
        }
        for (e, m) in r.joints.iter().zip(x.inst.bone_matrices()) {
            if let Ok(mut tf) = tfs.get_mut(*e) {
                *tf = Transform::from_matrix(cm * to_world * *m * ci);
            }
        }
        let _ = &r.sections;
    }
}

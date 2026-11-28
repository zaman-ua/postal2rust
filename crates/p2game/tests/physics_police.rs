//! Headless physics integration on a shipped map (skipped without the game install).
//!
//! Boots police with p2physics installed as the world host, runs 300 frames, then:
//! - no pawn fell out of the world (each is above the lowest level geometry and, if walking,
//!   has floor below it),
//! - triggering a door (script `Trigger` on a Mover) makes it move away from its closed key
//!   and physics reports KeyFrameReached back to script (the mover ends at its open key).

use glam::Vec3;
use p2game::boot::Game;
use p2game::config::BootConfig;
use p2game::level::World;
use std::sync::Arc;
use uscript::host::SpawnParams;
use uscript::vm::{ObjId, Value, Vm};

fn boot(map: &str) -> Option<Game> {
    let root = p2game::game_root(None);
    if !root.join("Maps").is_dir() {
        return None;
    }
    p2game::host::register_level_hook(p2game::physics::level_hook);
    let cfg = BootConfig::load(&root.join("System")).ok()?;
    let mut world = World::new(cfg).ok()?;
    let path = world.files.path(map).cloned()?;
    let lv = world.load_level(Arc::new(upkg::Package::open(path).ok()?));
    let mut game = Game::new(world, lv, None);
    game.begin_play("");
    Some(game)
}

fn attached_head(vm: &Vm) -> ObjId {
    vm.actors.iter().copied().find(|&a| {
        !vm.objects[a].deleted
            && vm.class_is_a(vm.objects[a].class, "Head")
            && vm.get_prop(a, "Base").and_then(Value::as_obj).is_some()
            && vm.get_prop(a, "AttachmentBone").is_some_and(|bone| !bone.is_none_name())
    }).expect("a head attached to a body")
}

#[test]
fn relinking_a_pawn_mesh_keeps_its_head_attached() {
    let Some(mut game) = boot("police") else { return };
    let vm = &mut game.world.vm;
    let head = attached_head(vm);
    let body = vm.get_prop(head, "Base").and_then(Value::as_obj).unwrap();
    let mesh = vm.get_prop(body, "Mesh").unwrap().clone();
    vm.call(vm.objects[body].class, Some(body), "LinkMesh", vec![mesh]).unwrap();

    game.host.update_attachments(vm);
    let before = Vec3::from(vm.actor_loc(head));
    let shift = Vec3::new(0.0, 200.0, 0.0);
    vm.set_prop(body, "Location", Value::Vector((Vec3::from(vm.actor_loc(body)) + shift).to_array()));
    game.host.update_attachments(vm);
    assert!(Vec3::from(vm.actor_loc(head)).distance(before + shift) < 0.01);
}

#[test]
fn police_badges_use_named_sockets_even_in_an_older_save() {
    let Some(mut game) = boot("police") else { return };
    let vm = &mut game.world.vm;
    let badges: Vec<_> = vm.actors.iter().copied().filter(|&a| {
        !vm.objects[a].deleted && vm.get_prop(a, "StaticMesh").and_then(Value::as_resource)
            .is_some_and(|mesh| mesh.to_ascii_lowercase().ends_with(".cop_badge"))
    }).collect();
    assert!(!badges.is_empty());
    for &badge in &badges {
        assert!(vm.get_prop(badge, "Base").and_then(Value::as_obj).is_some());
        assert!(vm.get_prop(badge, "AttachmentBone").unwrap().as_name().eq_ignore_ascii_case("cop_badge"));
    }

    game.host.update_attachments(vm);
    let badge = badges[0];
    let parent = vm.get_prop(badge, "Base").and_then(Value::as_obj).unwrap();
    let name = vm.object_name(badge);
    let mesh = game.host.anims.borrow()[&parent].mesh.clone();
    let decoded = upkg::skeletal::read_skeletal_mesh(&mesh.obj.pkg, mesh.obj.export).unwrap();
    let alias = decoded.attach_aliases.iter().position(|a| a.eq_ignore_ascii_case("cop_badge")).unwrap();
    let expected = game.host.with_inst(vm, parent, |inst| {
        let bone = inst.skeleton.bone(&decoded.attach_bones[alias]).unwrap();
        let world = p2game::host::skel_actor_world(vm, parent, inst.skeleton.mesh_xform);
        (world * inst.bone_actor_matrix(bone)).transform_point3(Vec3::from(decoded.attach_coords[alias].origin))
    }).unwrap();
    assert!(Vec3::from(vm.actor_loc(badge)).abs_diff_eq(expected, 0.01));

    // A pre-fix save retained the pawn's Boltons entry but neither attachment property.
    let result = vm.call(vm.objects[parent].class, Some(parent), "DetachFromBone", vec![Value::Object(Some(badge))]).unwrap();
    assert!(result.as_bool());
    let dir = std::env::temp_dir().join(format!("p2game-save-badge-socket-{}", std::process::id()));
    p2game::save::save_slot(&game, &dir, 0, "old badge attachment").unwrap();
    p2game::save::load_file(&mut game, &p2game::save::slot_path(&dir, 0)).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    let vm = &game.world.vm;
    let badge = vm.actors.iter().copied().find(|&a| vm.object_name(a) == name).unwrap();
    assert!(vm.get_prop(badge, "Base").and_then(Value::as_obj).is_some());
    assert!(vm.get_prop(badge, "AttachmentBone").unwrap().as_name().eq_ignore_ascii_case("cop_badge"));
}

#[test]
fn an_old_save_recovers_the_hidden_krotchy_doll() {
    let Some(mut game) = boot("police") else { return };
    let vm = &mut game.world.vm;
    let weapon_class = vm.find_class_by_name("Inventory.MrDKNadeWeapon").unwrap();
    let doll_class = vm.find_class_by_name("Inventory.MrDKNade").unwrap();
    let weapon = vm.spawn_actor(weapon_class, SpawnParams::default(), false).unwrap();
    let doll = vm.spawn_actor(doll_class, SpawnParams { owner: Some(weapon), ..Default::default() }, false).unwrap();
    let invisible = vm.get_prop(weapon, "InvisSkinTex").unwrap().clone();
    assert!(invisible.as_resource().is_some());
    vm.set_prop(weapon, "Krotch", Value::Object(Some(doll)));
    vm.set_prop(doll, "Skins", Value::Array(vec![invisible.clone()]));
    let name = vm.object_name(weapon);

    let dir = std::env::temp_dir().join(format!("p2game-save-krotchy-socket-{}", std::process::id()));
    p2game::save::save_slot(&game, &dir, 0, "old Krotchy attachment").unwrap();
    p2game::save::load_file(&mut game, &p2game::save::slot_path(&dir, 0)).unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    let vm = &game.world.vm;
    let weapon = vm.actors.iter().copied().find(|&a| vm.object_name(a) == name).unwrap();
    let doll = vm.get_prop(weapon, "Krotch").and_then(Value::as_obj).unwrap();
    assert_eq!(vm.get_prop(doll, "Base").and_then(Value::as_obj), Some(weapon));
    assert_eq!(vm.get_prop(doll, "AttachmentBone"), Some(&Value::Name("k".into())));
    assert!(matches!(vm.get_prop(doll, "Skins"), Some(Value::Array(skins)) if skins.first() != Some(&invisible)));
}

#[test]
fn moving_a_bone_attachment_removes_the_old_parents_link() {
    let Some(mut game) = boot("police") else { return };
    let vm = &mut game.world.vm;
    let class = vm.find_class_by_name("Engine.Trigger").unwrap();
    let spawn = |vm: &mut Vm| vm.spawn_actor(class, SpawnParams::default(), false).unwrap();
    let (new, old, child) = (spawn(vm), spawn(vm), spawn(vm));
    for (parent, x) in [(new, 1_000.0), (old, 5_000.0)] {
        vm.set_prop(parent, "Mesh", Value::Resource("Characters.Avg_M_SS_Pants".into()));
        vm.set_prop(parent, "Location", Value::Vector([x, 0.0, 0.0]));
    }
    let attached = |vm: &Vm, parent| matches!(vm.get_prop(parent, "Attached"), Some(Value::Array(items)) if items.contains(&Value::Object(Some(child))));
    let attach = |vm: &mut Vm, parent, bone: &str| {
        vm.call(class, Some(parent), "AttachToBone", vec![Value::Object(Some(child)), Value::Name(bone.into())]).unwrap().as_bool()
    };
    assert!(attach(vm, old, "MALE01 spine2"));
    game.host.update_attachments(vm);
    let before = Vec3::from(vm.actor_loc(child));
    assert!(!attach(vm, new, "UnknownSocket"));
    assert!(attached(vm, old) && !attached(vm, new));
    assert!(attach(vm, new, "MALE01 spine2"));
    assert!(!attached(vm, old) && attached(vm, new));
    assert!(!game.host.anims.borrow()[&old].inst.attachments().any(|(&id, _)| id == child as u64));

    let detach = |vm: &mut Vm, parent| vm.call(class, Some(parent), "DetachFromBone", vec![Value::Object(Some(child))]).unwrap().as_bool();
    assert!(!detach(vm, old));
    game.host.update_attachments(vm);
    let after = Vec3::from(vm.actor_loc(child));
    assert!(after.abs_diff_eq(before - Vec3::X * 4_000.0, 0.01));
    assert_eq!(vm.get_prop(child, "Base").and_then(Value::as_obj), Some(new));
    assert!(detach(vm, new));
    assert!(!attached(vm, new));
    assert_eq!(vm.get_prop(child, "Base").and_then(Value::as_obj), None);
}

#[test]
fn collision_natives_update_the_world_before_the_next_tick() {
    let Some(mut game) = boot("police") else { return };
    let physics = p2game::physics::current().expect("physics installed");
    let vm = &mut game.world.vm;
    let class = vm.find_class_by_name("Engine.Trigger").expect("trigger class");
    let location = Vec3::new(100_250.0, 100_000.0, 1_000.0);
    let beyond_cell = location + Vec3::X * 160.0;
    let spawn = |vm: &mut Vm, location: Vec3| {
        vm.spawn_actor(class, SpawnParams { location: location.to_array(), ..Default::default() }, false).unwrap()
    };
    let (a, b) = (spawn(vm, location), spawn(vm, beyond_cell));
    let collide = |vm: &mut Vm, actor, enabled| {
        vm.call(class, Some(actor), "SetCollision", vec![Value::Bool(enabled), Value::Bool(false), Value::Bool(false)]).unwrap();
    };
    collide(vm, a, true);
    collide(vm, b, true);
    let a_id = physics.bridge.borrow().phys(a).expect("collision enabled before a physics tick");
    let colliders = |p| physics.world.borrow_mut().colliding_actors(p, 1.0);
    assert!(!colliders(beyond_cell).contains(&a_id));

    vm.call(class, Some(a), "SetCollisionSize", vec![Value::Float(200.0), Value::Float(40.0)]).unwrap();
    assert!(colliders(beyond_cell).contains(&a_id), "the enlarged collider spans the next hash cell");
    let touching = |vm: &Vm, x, y| matches!(vm.get_prop(x, "Touching"), Some(Value::Array(ids)) if ids.iter().any(|id| id.as_obj() == Some(y)));
    assert!(touching(vm, a, b) && touching(vm, b, a));

    collide(vm, a, false);
    assert!(!colliders(beyond_cell).contains(&a_id));
    assert!(!touching(vm, a, b) && !touching(vm, b, a));
}

#[test]
fn save_restores_head_attachments_and_moved_colliders() {
    let Some(mut game) = boot("police") else { return };
    let physics = p2game::physics::current().expect("physics installed");
    for _ in 0..30 {
        game.tick(1.0 / 30.0);
    }
    let vm = &mut game.world.vm;
    let head = attached_head(vm);
    vm.set_prop(head, "bCollideActors", Value::Bool(true));
    let head_name = vm.object_name(head);
    let door = vm.actors.iter().copied().find(|&a| {
        !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "DoorMover") && physics.bridge.borrow().phys(a).is_some()
    }).expect("a door with a collider");
    let door_name = vm.object_name(door);
    let door_location = Vec3::from(vm.actor_loc(door)) + Vec3::new(0.0, 0.0, 80.0);
    vm.set_prop(door, "Location", Value::Vector(door_location.to_array()));

    let dir = std::env::temp_dir().join(format!("p2game-save-attachments-{}", std::process::id()));
    p2game::save::save_slot(&game, &dir, 0, "attachment test").unwrap();
    let saved = p2game::save::load_file(&mut game, &p2game::save::slot_path(&dir, 0)).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(saved.map.eq_ignore_ascii_case("police"));
    let (_, sidecar, _) = p2game::save::write_save(&game, "resaved");
    assert_eq!(sidecar.lines().next(), Some("map=police"));

    let physics = p2game::physics::current().expect("restored physics");
    let vm = &mut game.world.vm;
    let find = |name: &str| vm.actors.iter().copied().find(|&a| vm.object_name(a) == name).unwrap();
    let (head, door) = (find(&head_name), find(&door_name));
    let base = vm.get_prop(head, "Base").and_then(Value::as_obj).expect("saved head base");
    let attachment = game.host.anims.borrow().get(&base).is_some_and(|anim| anim.inst.attachments().any(|(&id, _)| id == head as u64));
    assert!(attachment, "{head_name} on {}: saved bone {:?}, base mesh {:?}", vm.object_name(base),
        vm.get_prop(head, "AttachmentBone"), vm.get_prop(base, "Mesh"));
    let (head_id, door_id) = {
        let bridge = physics.bridge.borrow();
        (bridge.phys(head).expect("restored head collider"), bridge.phys(door).expect("restored door collider"))
    };
    assert_eq!(physics.world.borrow().get(door_id).unwrap().location, door_location);

    let before = Vec3::from(vm.actor_loc(head));
    let shift = Vec3::new(600.0, 0.0, 0.0);
    vm.set_prop(base, "Location", Value::Vector((Vec3::from(vm.actor_loc(base)) + shift).to_array()));
    game.host.update_attachments(vm);
    let after = Vec3::from(vm.actor_loc(head));
    assert!(after.distance(before + shift) < 0.01, "{head_name} should follow its owner's bone: {before} -> {after}");
    let mut world = physics.world.borrow_mut();
    assert_eq!(world.get(head_id).unwrap().location, after, "head collider follows in the same frame");
    // The translation exceeds a spatial hash cell, so this also checks the collider was relinked.
    assert!(world.colliding_actors(after, 1.0).contains(&head_id));
}

#[test]
fn police_300_frames_pawns_stay_in_world_and_doors_open() {
    let Some(mut game) = boot("police") else { return };
    let ph = p2game::physics::current().expect("physics installed");
    let pawns: Vec<usize> = {
        let vm = &game.world.vm;
        vm.actors.iter().copied().filter(|&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "Pawn")).collect()
    };
    let start: Vec<[f32; 3]> = pawns.iter().map(|&p| game.world.vm.actor_loc(p)).collect();
    eprintln!("police: {} pawns", pawns.len());
    for _ in 0..300 {
        game.tick(1.0 / 30.0);
    }
    game.drain_log(false);
    let vm = &game.world.vm;
    let level = ph.world.borrow().level.clone();
    let mut fell = Vec::new();
    let mut on_floor = 0;
    for (k, &p) in pawns.iter().enumerate() {
        if vm.objects[p].deleted {
            continue;
        }
        let l = Vec3::from(vm.actor_loc(p));
        let s = Vec3::from(start[k]);
        let floor = level.line(l, l - Vec3::Z * 4000.0);
        let phys = vm.get_prop(p, "Physics").map(|v| v.as_int()).unwrap_or(0);
        if l.z < s.z - 2000.0 || floor.is_none() && phys != 0 {
            fell.push((vm.object_name(p), s, l, phys));
        }
        if phys == 1 {
            on_floor += 1;
        }
    }
    eprintln!("after 300 frames: {on_floor}/{} pawns walking, fell: {fell:?}", pawns.len());
    assert!(fell.is_empty(), "pawns fell out of the world: {fell:?}");

    // Doors: walk the player pawn into each door; the physics Bump makes the door's script
    // (DoorMover state BumpPlayerStandOpenTimedPawn: Bump -> Open -> DoOpen -> InterpolateTo)
    // start PHYS_MovingBrush, which physics then moves to its open key.
    let movers: Vec<usize> = {
        let vm = &game.world.vm;
        vm.actors.iter().copied().filter(|&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "DoorMover")).collect()
    };
    let before: Vec<([f32; 3], [i32; 3])> = movers.iter().map(|&m| (game.world.vm.actor_loc(m), game.world.vm.actor_rot(m))).collect();
    let pc = game.player_controller;
    let player = pc.and_then(|c| game.world.vm.get_prop(c, "Pawn").and_then(|v| v.as_obj()));
    eprintln!("player controller {pc:?} pawn {player:?}");
    // Bump each door the way physics does when a pawn walks into it (Bump on both actors).
    let bumper = player.or_else(|| pawns.first().copied());
    for &m in &movers {
        game.world.vm.fire_event(m, "Bump", vec![Value::Object(bumper)]);
    }
    for _ in 0..90 {
        game.tick(1.0 / 30.0);
    }
    let vm = &game.world.vm;
    let mut moved = 0;
    let mut opened = 0;
    for (k, &m) in movers.iter().enumerate() {
        let (l0, r0) = before[k];
        let (l1, r1) = (vm.actor_loc(m), vm.actor_rot(m));
        if Vec3::from(l0).distance(Vec3::from(l1)) > 1.0 || r0 != r1 {
            moved += 1;
        } else {
            // Doors that stay shut must be shut by their own script: locked on the side the
            // bumper is on (LockedFront / LockedBack) or a DudeDoor with bOnlyDudeAsCop.
            let locked = pb(vm, m, "LockedFront") || pb(vm, m, "LockedBack") || pb(vm, m, "bOnlyDudeAsCop");
            assert!(locked, "door {} stayed shut without a script lock", vm.object_name(m));
        }
        if vm.get_prop(m, "KeyNum").map(|v| v.as_int()).unwrap_or(0) > 0 {
            opened += 1;
        }
    }
    eprintln!("movers: {} triggered, {moved} moved, {opened} reached a key > 0", movers.len());
    assert!(movers.len() >= 50);
    assert!(moved * 2 >= movers.len(), "most triggered movers move ({moved}/{})", movers.len());

    // Pickups: teleport the player pawn onto a pickup; physics reports Touch both ways and the
    // pickup's script (Pickup.Touch -> ValidTouch -> SpawnCopy / SetRespawn) runs.
    let Some(player) = player else { return };
    {
        // One physics actor per VM object.
        let w = ph.world.borrow();
        let mut users: Vec<(u64, String)> = w.ids().iter().map(|&i| (w.get(i).unwrap().user, w.get(i).unwrap().class.clone())).collect();
        users.sort();
        let dups: Vec<_> = users.windows(2).filter(|p| p[0].0 == p[1].0).map(|p| p[0].clone()).collect();
        eprintln!("physics actors {}, duplicate users {dups:?}, player phys {:?}", users.len(), ph.bridge.borrow().phys(player));
    }
    let pickups: Vec<usize> = {
        let vm = &game.world.vm;
        vm.actors.iter().copied().filter(|&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "Pickup") && pb(vm, a, "bCollideActors")).collect()
    };
    assert!(!pickups.is_empty());
    let mut touched = 0;
    let mut taken = 0;
    let mut tried = 0;
    for &pk in pickups.iter() {
        if tried >= 6 {
            break;
        }
        let (state0, loc) = (game.world.vm.state_name(pk), game.world.vm.actor_loc(pk));
        let h = game.host.clone();
        // Stand the pawn on the pickup's floor: its centre CollisionHeight above the pickup's base.
        let ph_ = game.world.vm.get_prop(pk, "CollisionHeight").map(|v| v.as_float()).unwrap_or(0.0);
        let pawn_h = game.world.vm.get_prop(player, "CollisionHeight").map(|v| v.as_float()).unwrap_or(72.0);
        // Pickups against walls leave no room for a pawn (SetLocation fails there, as in UE2).
        let target = (1..=4).map(|k| [loc[0], loc[1], loc[2] - ph_ + pawn_h + k as f32 * 4.0]).find(|t| {
            let pid = ph.bridge.borrow().phys(player);
            pid.is_some_and(|i| ph.world.borrow_mut().blocker_at(i, Vec3::from(*t)).is_none_or(|b| b == p2physics::HitActor::Actor(ph.bridge.borrow().phys(pk).unwrap_or(u32::MAX))))
        });
        let Some(target) = target else { continue };
        tried += 1;
        let ok = uscript::host::Host::move_actor(&*h, &mut game.world.vm, player, target, false);
        for _ in 0..3 {
            game.tick(1.0 / 30.0);
        }
        if !ok {
            eprintln!("  set_location to {target:?} failed");
        }
        let vm = &game.world.vm;
        let touching = matches!(vm.get_prop(player, "Touching"), Some(Value::Array(a)) if a.iter().any(|v| v.as_obj() == Some(pk)));
        let gone = vm.objects[pk].deleted || pb(vm, pk, "bHidden") || vm.state_name(pk) != state0;
        eprintln!("pickup {} ({}): moved={ok} touching={touching} state {state0} -> {} deleted={} hidden={}", vm.object_name(pk), vm.classes[vm.objects[pk].class].name, vm.state_name(pk), vm.objects[pk].deleted, pb(vm, pk, "bHidden"));
        touched += (touching || gone) as usize;
        taken += gone as usize;
    }
    eprintln!("pickups: {touched} touched, {taken} picked up or changed state");
    assert!(touched >= 1, "the player touches pickups it stands on");
}

fn pb(vm: &uscript::vm::Vm, a: usize, n: &str) -> bool {
    vm.get_prop(a, n).is_some_and(|x| x.as_bool())
}

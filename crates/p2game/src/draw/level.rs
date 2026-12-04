//! A level's scene: built while the level is still being instantiated, matched to the VM's
//! actors, and the rule for what of it stays baked into static buffers.

use p2game::boot::Game;
use std::collections::HashMap;
use uscript::vm::{ObjId, Vm};

type SceneAhead = (std::sync::Arc<upkg::Package>, std::thread::JoinHandle<upkg::Result<p2scene::scene::SceneData>>);

thread_local! {
    /// The scene of the map being loaded, building on a worker (see [`build_scene_ahead`]).
    static SCENE_AHEAD: std::cell::RefCell<Option<SceneAhead>> = const { std::cell::RefCell::new(None) };
}

/// Starts building `map`'s scene on a worker thread while its level (or a save of it) is still being
/// instantiated: the scene depends on the map alone. [`take_scene_ahead`] hands it over.
/// For p2gles only (its texture format is known without asking any renderer).
pub(crate) fn build_scene_ahead(lib: &std::sync::Arc<upkg::library::Library>, map: &std::sync::Arc<upkg::Package>) {
    let (lib, map, key) = (lib.clone(), map.clone(), map.clone());
    let worker = std::thread::Builder::new().name("scene-build".into()).stack_size(8 << 20).spawn(move || {
        lib.insert(map.clone());
        p2scene::scene::build_scene(&lib, &map, &p2scene::scene::Options { gpu_bc: true, projectors: false })
    });
    if let Ok(worker) = worker {
        SCENE_AHEAD.with(|s| *s.borrow_mut() = Some((key, worker)));
    }
}

/// The scene built ahead, if it is `map`'s. Waits for the worker; a worker that panicked leaves the
/// caller to build (and report) it.
pub(crate) fn take_scene_ahead(map: &std::sync::Arc<upkg::Package>) -> Option<upkg::Result<p2scene::scene::SceneData>> {
    let (of, worker) = SCENE_AHEAD.with(|s| s.borrow_mut().take())?;
    if !std::sync::Arc::ptr_eq(&of, map) {
        return None;
    }
    worker.join().ok()
}

/// Map export index -> VM actor for the level's actors. After a save load the actors came from the
/// save package: pair them with the map's exports by object name (saved actors keep their names).
pub(crate) fn actor_pairs(game: &Game, map: &std::sync::Arc<upkg::Package>) -> Vec<(usize, ObjId)> {
    if std::sync::Arc::ptr_eq(map, &game.level.map) {
        return game.level.actors.clone();
    }
    let lm = &game.level.map;
    let by_name: HashMap<String, ObjId> = game.level.actors.iter().map(|&(e, o)| (lm.name(lm.exports[e].name).to_ascii_lowercase(), o)).collect();
    map.exports.iter().enumerate().filter_map(|(i, x)| by_name.get(&map.name(x.name).to_ascii_lowercase()).map(|&o| (i, o))).collect()
}

/// Game mods (`P2GameMod`, e.g. Workshop HD texture packs) change map actors' `Skins` in
/// `CheckReplacement` while the level starts; the scene was built from the map file, so its
/// instances get the new materials here, before the scene is uploaded.
pub(crate) fn apply_mod_skins(game: &Game, lib: &upkg::library::Library, map: &std::sync::Arc<upkg::Package>, actors: &[(usize, ObjId)], data: &mut p2scene::scene::SceneData) {
    let vm = &game.world.vm;
    let mods = vm.actors.iter().filter(|&&a| !vm.objects[a].deleted && vm.class_is_a(vm.objects[a].class, "P2GameMod")).count();
    // The game's own base mod is always there.
    if mods < 2 {
        return;
    }
    let t = std::time::Instant::now();
    let live: Vec<(usize, Vec<Option<upkg::library::Obj>>)> = actors
        .iter()
        .filter(|&&(_, a)| !vm.objects[a].deleted)
        .filter_map(|&(e, a)| match vm.get_prop(a, "Skins") {
            Some(uscript::vm::Value::Array(s)) if !s.is_empty() => Some((e, s.iter().map(|v| v.as_resource().and_then(|p| p2game::host::resolve_path(lib, p, None))).collect())),
            _ => None,
        })
        .collect();
    let n = p2scene::scene::reskin(lib, map, data, &live, true);
    // `P2GAME_MODS_TRACE=1`: the game mods' own actors (spawned or reskinned) and where they are.
    if std::env::var_os("P2GAME_MODS_TRACE").is_some() {
        for &a in &vm.actors {
            let skins = match vm.get_prop(a, "Skins") { Some(uscript::vm::Value::Array(s)) => s.iter().filter_map(|v| v.as_resource()).filter(|p| p.contains('-')).collect::<Vec<_>>().join(" "), _ => String::new() };
            if !skins.is_empty() {
                println!("mods: {} at {:?}: {skins}", vm.object_name(a), vm.actor_loc(a));
            }
        }
    }
    println!("mods: {} game mods, {n} map mesh sections reskinned ({:.0} ms)", mods - 1, t.elapsed().as_secs_f64() * 1e3);
}

/// Whether a static mesh actor of the map stays in the static world buffers: alive, visible and
/// `bStatic` (script cannot move or destroy it any more). Asked once level-start script has run:
/// PrepActorsByGroup destroys other days' and holidays' grouped meshes on the first ticks.
pub(crate) fn stays_baked(vm: &Vm, actor: ObjId) -> bool {
    let flag = |name: &str| vm.get_prop(actor, name).is_some_and(|v| v.as_bool());
    !vm.objects[actor].deleted && flag("bStatic") && !flag("bHidden")
}

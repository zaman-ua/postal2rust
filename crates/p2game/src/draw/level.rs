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

/// Whether a static mesh actor of the map stays in the static world buffers: alive, visible and
/// `bStatic` (script cannot move or destroy it any more). Asked once level-start script has run:
/// PrepActorsByGroup destroys other days' and holidays' grouped meshes on the first ticks.
pub(crate) fn stays_baked(vm: &Vm, actor: ObjId) -> bool {
    let flag = |name: &str| vm.get_prop(actor, name).is_some_and(|v| v.as_bool());
    !vm.objects[actor].deleted && flag("bStatic") && !flag("bHidden")
}

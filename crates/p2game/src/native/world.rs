//! The level on screen: its scene baked into p2gles once level-start script has run.

use crate::draw::level;
use p2game::boot::Game;
use p2gles::bridge::{Cmd, Link};
use p2scene::scene::{self, SceneData};
use std::collections::{HashMap, HashSet};
use uscript::vm::ObjId;

/// A loaded scene waiting for its bake.
struct Pending {
    data: SceneData,
    by_export: HashMap<usize, ObjId>,
    /// Frame of the world to bake at.
    frame: u64,
}

#[derive(Default)]
pub(super) struct Level {
    pending: Option<Pending>,
}

impl Level {
    /// Replaces the level on screen by the game's current one. Returns where the map starts the
    /// camera (render space position and direction). `frame` is the world's frame count.
    pub(super) fn load(&mut self, game: &mut Game, link: &mut Link, frame: u64) -> (glam::Vec3, glam::Vec3) {
        let lib = game.host.lib.clone();
        // After a save load the level package is the save (its actors), but the geometry, terrain
        // and lightmaps are the original map's.
        let map = game.host.map.borrow().clone().unwrap_or_else(|| game.level.map.clone());
        lib.insert(map.clone());
        let started = std::time::Instant::now();
        let data = level::take_scene_ahead(&map)
            .unwrap_or_else(|| scene::build_scene(&lib, &map, &scene::Options { gpu_bc: true, projectors: false }))
            .unwrap_or_else(|e| panic!("scene: {e}"));
        println!("load: scene built in {:.2} s", started.elapsed().as_secs_f32());
        link.send(Cmd::DropWorld);
        let by_export = level::actor_pairs(game, &map).into_iter().collect();
        let start = if data.spawn_found { data.spawn } else { (glam::Vec3::new(0.0, 10.0, 0.0), glam::Vec3::X) };
        // Level-start script (PrepActorsByGroup) runs on the first ticks.
        self.pending = Some(Pending { data, by_export, frame: frame + 2 });
        start
    }

    /// True while the scene waits for its bake: there is nothing of the world to show yet.
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// Bakes the pending scene once its frame has come.
    pub(super) fn bake(&mut self, game: &Game, link: &mut Link, frame: u64) {
        if self.pending.as_ref().is_none_or(|p| frame < p.frame) {
            return;
        }
        let Some(Pending { data, by_export, .. }) = self.pending.take() else { return };
        let vm = &game.world.vm;
        let movers: HashSet<usize> = data.movers.iter().map(|m| m.export).collect();
        let skip: HashSet<usize> = data.instances.iter().map(|i| i.export).filter(|e| movers.contains(e) || !by_export.get(e).is_some_and(|&o| level::stays_baked(vm, o))).collect();
        println!("gles: world to bake, {} static mesh exports left out (not yet drawn)", skip.len());
        link.send(Cmd::LoadWorld(Box::new(data), skip));
    }
}

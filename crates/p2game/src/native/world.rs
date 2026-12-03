//! The level on screen: its scene baked into p2gles once level-start script has run.

use crate::draw::level;
use p2game::boot::Game;
use p2gles::bridge::{Cmd, Link};
use glam::Vec3;
use p2scene::light;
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

/// Sun and ambient light for dynamically lit actors, linear.
#[derive(Clone, Copy)]
pub(super) struct Lighting {
    pub(super) ambient: [f32; 3],
    pub(super) sun_direction: Vec3,
    pub(super) sun_color: [f32; 3],
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting { ambient: [0.3; 3], sun_direction: Vec3::new(0.3, -1.0, 0.2).normalize(), sun_color: [0.2; 3] }
    }
}

impl Lighting {
    fn of(data: &SceneData) -> Lighting {
        let exposure = light::exposure();
        let linear = |c: [f32; 3], k: f32| c.map(|v| light::srgb_to_linear(v) * k);
        let (ambient, lux) = light::ambient(data.zone.as_ref());
        // The brightest of the suns lights the actors.
        let sun = light::sunlights(data.sun.as_ref()).into_iter().max_by(|a, b| a.lux.total_cmp(&b.lux));
        let fallback = Lighting::default();
        Lighting {
            ambient: linear(ambient, lux * exposure),
            sun_direction: sun.as_ref().map_or(fallback.sun_direction, |s| s.direction.normalize()),
            sun_color: sun.map_or(fallback.sun_color, |s| linear(s.color, s.lux * exposure / std::f32::consts::PI)),
        }
    }
}

#[derive(Default)]
pub(super) struct Level {
    pending: Option<Pending>,
    pub(super) lighting: Lighting,
}

impl Level {
    /// Replaces the level on screen by the game's current one. Returns where the map starts the
    /// camera (render space position and direction). `frame` is the world's frame count.
    pub(super) fn load(&mut self, game: &mut Game, link: &mut Link, frame: u64) -> (Vec3, Vec3) {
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
        self.lighting = Lighting::of(&data);
        let by_export = level::actor_pairs(game, &map).into_iter().collect();
        let start = if data.spawn_found { data.spawn } else { (Vec3::new(0.0, 10.0, 0.0), Vec3::X) };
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

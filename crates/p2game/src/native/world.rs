//! The level on screen: its scene baked into p2gles once level-start script has run.

use super::props::PropScene;
use super::scenery::Scenery;
use super::store::Store;
use crate::draw::level;
use crate::draw::firstperson::key_lux;
use crate::draw::props::ActorLighting;
use p2game::boot::Game;
use p2gles::bridge::{Cmd, Link};
use glam::Vec3;
use p2scene::light::{self, Sunlight};
use p2scene::scene::{self, SceneData};
use std::collections::{HashMap, HashSet};
use uscript::vm::ObjId;

/// A loaded scene waiting for its bake.
struct Pending {
    data: SceneData,
    by_export: HashMap<usize, ObjId>,
    /// The actors came from a saved game.
    from_save: bool,
    /// Frame of the world to bake at.
    frame: u64,
}

/// The level's light on dynamic actors.
#[derive(Clone, Copy)]
pub(super) struct Lighting {
    pub(super) ambient: [f32; 3],
    /// The brightest of the level's suns.
    sun: Option<Sunlight>,
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting { ambient: [0.3; 3], sun: None }
    }
}

impl Lighting {
    fn of(data: &SceneData) -> Lighting {
        let (ambient, lux) = light::ambient(data.zone.as_ref());
        let sun = light::sunlights(data.sun.as_ref()).into_iter().max_by(|a, b| a.lux.total_cmp(&b.lux));
        Lighting { ambient: ambient.map(|v| light::srgb_to_linear(v) * lux * light::exposure()), sun }
    }

    /// The direction the level sun shines, render space.
    pub(super) fn sun_direction(&self) -> Option<Vec3> {
        self.sun.map(|s| s.direction.normalize())
    }

    /// The one directional light of the frame, (direction, linear colour): the brighter of the
    /// level sun and the view model's key light (in the level sun's colour, shining along
    /// `key_direction`), which the old Bevy frontend's GLES path likewise lit everything with.
    pub(super) fn directional(&self, key_direction: Vec3) -> (Vec3, [f32; 3]) {
        let key = Sunlight { direction: key_direction, color: self.sun.map_or([1.0; 3], |s| s.color), lux: key_lux() };
        let light = self.sun.filter(|s| s.lux > key.lux).unwrap_or(key);
        (light.direction.normalize(), light.color.map(|v| light::srgb_to_linear(v) * light.lux * light::exposure() / std::f32::consts::PI))
    }
}

#[derive(Default)]
pub(super) struct Level {
    pending: Option<Pending>,
    pub(super) lighting: Lighting,
    pub(super) scenery: Scenery,
}

impl Level {
    /// Replaces the level on screen by the game's current one. Returns where the map starts the
    /// camera (render space position and direction). `frame` is the world's frame count.
    pub(super) fn load(&mut self, game: &mut Game, props: &mut PropScene, store: &mut Store, link: &mut Link, frame: u64) -> (Vec3, Vec3) {
        let lib = game.host.lib.clone();
        // After a save load the level package is the save (its actors), but the geometry, terrain
        // and lightmaps are the original map's.
        let map = game.host.map.borrow().clone().unwrap_or_else(|| game.level.map.clone());
        lib.insert(map.clone());
        let from_save = !std::sync::Arc::ptr_eq(&map, &game.level.map);
        std::mem::take(&mut self.scenery).drop_gpu(store, link);
        props.clear(store, link);
        // Pickup lighting first, and their vertex-light bake on a worker while the scene builds.
        let actors = level::actor_pairs(game, &map);
        props.tracker.set_lighting(ActorLighting::new(&map, &actors));
        props.tracker.start_bake_ahead(&lib, &game.world.vm, &map, &actors, game.player_controller);
        let started = std::time::Instant::now();
        let mut data = level::take_scene_ahead(&map)
            .unwrap_or_else(|| scene::build_scene(&lib, &map, &scene::Options { gpu_bc: true, projectors: false }))
            .unwrap_or_else(|e| panic!("scene: {e}"));
        level::apply_mod_skins(game, &lib, &map, &actors, &mut data);
        println!("load: scene built in {:.2} s", started.elapsed().as_secs_f32());
        link.send(Cmd::DropWorld);
        self.lighting = Lighting::of(&data);
        let by_export: HashMap<usize, ObjId> = actors.iter().copied().collect();
        // Every actor the map saved a StaticMesh for is drawn as scene geometry (world, sky zone or
        // terrain decoration); only class-default static meshes are left to the props.
        let mut drawn: HashSet<ObjId> = data.instances.iter().filter_map(|i| by_export.get(&i.export).copied()).collect();
        drawn.extend(actors.iter().filter(|(e, _)| upkg::begin_object(&map, *e).ok().is_some_and(|(_, p)| p.object("StaticMesh").is_some())).map(|&(_, a)| a));
        props.tracker.level_loaded(&game.world.vm, &drawn, game.player_controller);
        println!("render: {} level actors with class-default static meshes drawn at runtime", props.tracker.level_extra_count());
        let start = if data.spawn_found { data.spawn } else { (Vec3::new(0.0, 10.0, 0.0), Vec3::X) };
        // Level-start script (PrepActorsByGroup) runs on the first ticks.
        self.pending = Some(Pending { data, by_export, from_save, frame: frame + 2 });
        start
    }

    /// True while the scene waits for its bake: there is nothing of the world to show yet.
    pub(super) fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    /// Bakes the pending scene once its frame has come.
    pub(super) fn bake(&mut self, game: &Game, store: &mut Store, link: &mut Link, frame: u64) {
        if self.pending.as_ref().is_none_or(|p| frame < p.frame) {
            return;
        }
        let Some(Pending { data, by_export, from_save, .. }) = self.pending.take() else { return };
        let vm = &game.world.vm;
        let movers: HashSet<usize> = data.movers.iter().map(|m| m.export).collect();
        let skip: HashSet<usize> = data.instances.iter().map(|i| i.export).filter(|e| movers.contains(e) || !by_export.get(e).is_some_and(|&o| level::stays_baked(vm, o))).collect();
        self.scenery = Scenery::build(&data, &skip, &by_export, vm, from_save, store, link);
        link.send(Cmd::LoadWorld(Box::new(data), skip));
    }
}

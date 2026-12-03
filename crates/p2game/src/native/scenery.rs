//! The level's own geometry outside the baked world: static mesh actors that can still change
//! (movers: doors, lifts), terrain decorations and the sky zone.

use super::store::Store;
use crate::draw::movers::{map_placement, Follow};
use glam::{Affine3A, Mat3, Mat4, Vec3};
use p2gles::bridge::{Link, View};
use p2gles::dynamic::{Blend, Draw, Light, MeshIn};
use p2scene::light::{instance_light, level_ambient, linear_to_srgb, sky_instance_light, srgb_to_linear};
use p2scene::scene::{self, Instance, MeshData, SceneData};
use p2scene::uvanim::{TexAnim, UvAnim};
use p2scene::zones::{ZoneGraph, ZoneSet};
use std::collections::{HashMap, HashSet};
use uscript::vm::{ObjId, Vm};

/// One mesh with one material somewhere in the level.
struct Item {
    draw: Draw,
    /// Bounding sphere of the mesh, in its own space.
    center: Vec3,
    half_extents: Vec3,
    /// The transform as loaded.
    base: Affine3A,
    /// Distance beyond which it is not drawn; 0 = never.
    cull: f32,
    zone: u8,
    hidden: bool,
    bias: f32,
    uv: Option<UvAnim>,
    frames: Option<TexAnim<u64>>,
}

#[derive(Default)]
struct Sky {
    origin: Vec3,
    items: Vec<Item>,
}

#[derive(Default)]
pub(super) struct Scenery {
    items: Vec<Item>,
    /// An actor and the items that follow it.
    followed: Vec<(Follow, Vec<usize>)>,
    zones: Option<ZoneGraph>,
    visible: Option<ZoneSet>,
    sky: Option<Sky>,
    /// The keys of the meshes made for this level.
    meshes: Vec<u64>,
    textures: Vec<u64>,
}

/// A scene material as it is drawn.
#[derive(Clone)]
struct Material {
    texture: Option<u64>,
    color: [f32; 4],
    blend: Blend,
    cutoff: f32,
    two_sided: bool,
    unlit: bool,
    modulate: bool,
    bias: f32,
    uv: Option<UvAnim>,
    frames: Option<TexAnim<u64>>,
}

/// An uploaded scene mesh and its bounds.
#[derive(Clone, Copy)]
struct Shape {
    mesh: u64,
    center: Vec3,
    half_extents: Vec3,
    colored: bool,
    second_uv: bool,
}

struct Builder<'a> {
    data: &'a SceneData,
    store: &'a mut Store,
    link: &'a mut Link,
    meshes: Vec<u64>,
    textures: HashMap<u32, Option<u64>>,
    own_textures: Vec<u64>,
    shapes: HashMap<u32, Option<Shape>>,
}

impl Builder<'_> {
    fn texture(&mut self, index: u32) -> Option<u64> {
        if let Some(t) = self.textures.get(&index) {
            return *t;
        }
        let t = self.data.textures.get(index as usize).and_then(|t| self.store.texture(self.link, t.width, t.height, t.format, t.mips.clone(), true));
        self.textures.insert(index, t);
        self.own_textures.extend(t);
        t
    }

    fn material(&mut self, index: u32) -> Material {
        let m = &self.data.materials[index as usize];
        let texture = m.texture.and_then(|t| self.texture(t));
        let frames: Vec<u64> = m.frames.iter().filter_map(|&f| self.texture(f)).collect();
        let modulate = matches!(m.blend, scene::Blend::Modulate | scene::Blend::Darken);
        Material {
            texture,
            color: match (m.blend, texture.is_some()) {
                (scene::Blend::Modulate, _) | (_, true) => [1.0; 4],
                _ => [0.6, 0.6, 0.6, 1.0],
            },
            blend: match m.blend {
                scene::Blend::Opaque => Blend::Opaque,
                scene::Blend::Masked => Blend::Mask,
                scene::Blend::Translucent => Blend::Alpha,
                scene::Blend::Modulate | scene::Blend::Darken => Blend::Multiply,
                scene::Blend::Additive => Blend::Add,
            },
            cutoff: if m.blend == scene::Blend::Masked { std::env::var("P2VIEW_MASK_CUTOFF").ok().and_then(|v| v.parse().ok()).unwrap_or(0.5) } else { 0.0 },
            two_sided: m.two_sided,
            unlit: matches!(m.blend, scene::Blend::Modulate | scene::Blend::Additive | scene::Blend::Darken),
            // UE2 modulate-2x: texel 128 leaves the surface unchanged (Darken multiplies once).
            modulate: modulate && m.blend == scene::Blend::Modulate,
            // Glass after blended terrain layers / foliage (they painted through the panes).
            bias: if m.glass && m.blend == scene::Blend::Translucent { std::env::var("P2GAME_GLASS_BIAS").ok().and_then(|v| v.parse().ok()).unwrap_or(100_000.0) } else { 0.0 },
            uv: UvAnim::new(&m.uv_anim, m.size),
            frames: TexAnim::new(&(0..frames.len() as u32).collect::<Vec<_>>(), m.frame_rate, &frames),
        }
    }

    fn upload(&mut self, m: &MeshData, colors: Option<&[[f32; 4]]>) -> Option<Shape> {
        let colors = colors.or((!m.colors.is_empty()).then_some(&m.colors[..]));
        let second_uv = !m.uvs_b.is_empty();
        let mesh = self.store.mesh(self.link, &MeshIn { pos: &m.positions, normal: Some(&m.normals), uv0: Some(&m.uvs), uv1: second_uv.then_some(&m.uvs_b[..]), color: colors, joints: None, weights: None, indices: &m.indices })?;
        self.meshes.push(mesh);
        let (lo, hi) = m.positions.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), p| (lo.min(Vec3::from(*p)), hi.max(Vec3::from(*p))));
        Some(Shape { mesh, center: (lo + hi) * 0.5, half_extents: ((hi - lo) * 0.5).max(Vec3::ZERO), colored: colors.is_some(), second_uv })
    }

    /// A scene mesh as it is, uploaded once.
    fn shape(&mut self, index: u32) -> Option<Shape> {
        if let Some(s) = self.shapes.get(&index) {
            return *s;
        }
        let data = self.data;
        let s = self.upload(&data.meshes[index as usize], None);
        self.shapes.insert(index, s);
        s
    }

    fn item(shape: Shape, m: &Material, transform: Mat4, light: Light, lightmap: Option<u64>) -> Item {
        Item {
            draw: Draw {
                mesh: shape.mesh,
                tex: m.texture,
                lightmap,
                model: transform,
                joints: None,
                color: m.color,
                blend: m.blend,
                cutoff: m.cutoff,
                two_sided: m.two_sided,
                light,
                uv: Mat3::IDENTITY.to_cols_array(),
                depth: 0.0,
                overlay: false,
            },
            center: shape.center,
            half_extents: shape.half_extents,
            base: Affine3A::from_mat4(transform),
            cull: 0.0,
            zone: 0,
            hidden: false,
            bias: m.bias,
            uv: m.uv.clone(),
            frames: m.frames.clone(),
        }
    }

    /// A static mesh actor of the map, with its baked light where it has one.
    fn instance(&mut self, inst: &Instance, ambient: [f32; 3]) -> Option<Item> {
        let material = self.material(inst.material);
        let data = self.data;
        let mesh = &data.meshes[inst.mesh as usize];
        let shape = match instance_light(mesh, inst, ambient) {
            Some(colors) => self.upload(&MeshData { colors: Vec::new(), uvs_b: Vec::new(), ..mesh.clone() }, Some(&colors))?,
            None => self.shape(inst.mesh)?,
        };
        let light = if material.blend == Blend::Multiply {
            if material.modulate { Light::Unlit2x } else { Light::Unlit }
        } else if shape.colored && inst.light.is_some() {
            Light::Vertex
        } else if material.unlit {
            Light::Unlit
        } else {
            Light::Dynamic
        };
        let mut item = Self::item(shape, &material, inst.transform, light, None);
        item.cull = inst.cull_distance;
        item.zone = inst.zone;
        Some(item)
    }

    fn sky(&mut self, sky: &scene::SkyData, ambient: [f32; 3]) -> Sky {
        let skip: Vec<u32> = std::env::var("P2VIEW_SKY_SKIP").map(|v| v.split(',').filter_map(|s| s.parse().ok()).collect()).unwrap_or_default();
        let mut items = Vec::new();
        let mut lightmaps: HashMap<u32, Option<u64>> = HashMap::new();
        for m in sky.world.iter().filter(|m| !skip.contains(&m.material)) {
            let material = self.material(m.material);
            let Some(shape) = self.upload(m, None) else { continue };
            // Sky polygons that carry a lightmap (night maps light their sky box like normal
            // geometry) use it; unlit sky surfaces draw fullbright.
            let lightmap = m.lightmap.and_then(|i| {
                let data = self.data;
                *lightmaps.entry(i).or_insert_with(|| {
                    let l = data.lightmaps.get(i as usize)?;
                    let t = self.store.texture(self.link, l.width, l.height, scene::PixelFormat::Rgba8, vec![l.rgba.clone()], false);
                    self.own_textures.extend(t);
                    t
                })
            });
            let light = match material.blend {
                Blend::Multiply if material.modulate => Light::Unlit2x,
                Blend::Multiply => Light::Unlit,
                _ if lightmap.is_some() && shape.second_uv => Light::Lightmap,
                _ => Light::Unlit,
            };
            items.push(Self::item(shape, &material, Mat4::IDENTITY, light, lightmap));
        }
        for inst in sky.instances.iter().filter(|i| !skip.contains(&i.material)) {
            let mut material = self.material(inst.material);
            let data = self.data;
            let Some(shape) = self.upload(&data.meshes[inst.mesh as usize], None) else { continue };
            // bUnlit sky actors (stars, moon, day sky domes) draw fullbright. Lit ones only get
            // the ambient light of their sky zone.
            if !inst.unlit {
                let light = sky_instance_light(inst, ambient);
                for c in 0..3 {
                    material.color[c] = linear_to_srgb(srgb_to_linear(material.color[c]) * light[c]);
                }
            }
            // Translucent sky actors draw over the sky BSP's translucent cloud planes, as in UE2
            // (the suburbs-3 haze dome's origin is ~900 m away although it wraps the camera).
            if material.blend == Blend::Alpha && std::env::var_os("P2VIEW_SKY_NOBIAS").is_none() {
                material.bias = 100_000.0;
            }
            let light = if material.blend == Blend::Multiply && material.modulate { Light::Unlit2x } else { Light::Unlit };
            items.push(Self::item(shape, &material, inst.transform, light, None));
        }
        Sky { origin: sky.origin, items }
    }
}

impl Scenery {
    /// Builds what `data` has outside the baked world. `skip`: the exports left out of the bake;
    /// `from_save`: the actors came from a saved game (map actors it lacks are gone).
    pub(super) fn build(data: &SceneData, skip: &HashSet<usize>, by_export: &HashMap<usize, ObjId>, vm: &Vm, from_save: bool, store: &mut Store, link: &mut Link) -> Scenery {
        let mut b = Builder { data, store, link, meshes: Vec::new(), textures: HashMap::new(), own_textures: Vec::new(), shapes: HashMap::new() };
        let ambient = level_ambient(data.zone.as_ref());
        let mut items = Vec::new();
        let mut followed: Vec<(Follow, Vec<usize>)> = Vec::new();
        let mut follower_of: HashMap<usize, usize> = HashMap::new();
        for inst in data.instances.iter().filter(|i| skip.contains(&i.export)) {
            let actor = by_export.get(&inst.export).copied();
            if from_save && actor.is_none_or(|a| vm.objects[a].deleted) {
                continue;
            }
            if actor.is_some_and(|a| vm.objects[a].deleted) {
                continue;
            }
            let Some(mut item) = b.instance(inst, ambient) else { continue };
            if let Some(actor) = actor {
                let f = *follower_of.entry(inst.export).or_insert_with(|| {
                    followed.push((Follow::new(vm, actor, map_placement(vm, actor, from_save, Some(inst.transform))), Vec::new()));
                    followed.len() - 1
                });
                item.hidden = followed[f].0.hidden_at_load();
                followed[f].1.push(items.len());
            }
            items.push(item);
        }
        let moving = items.len();
        for d in data.deco.iter().filter(|_| std::env::var_os("P2VIEW_NO_DECO").is_none()) {
            let material = b.material(d.material);
            let Some(shape) = b.shape(d.mesh) else { continue };
            let light = if material.unlit { Light::Unlit } else { Light::Dynamic };
            let mut item = Self::deco(shape, &material, d.transform, light);
            item.cull = d.fade.1;
            items.push(item);
        }
        let sky = data.sky.as_ref().filter(|_| std::env::var_os("P2VIEW_NO_SKY").is_none()).map(|s| b.sky(s, ambient));
        println!("scenery: {moving} moving mesh sections of {} actors, {} decorations, {} sky pieces", followed.len(), items.len() - moving, sky.as_ref().map_or(0, |s| s.items.len()));
        let (meshes, textures) = (b.meshes, b.own_textures);
        Scenery { items, followed, zones: Some(ZoneGraph::new(&data.portals, data.bsp.clone())), visible: None, sky, meshes, textures }
    }

    fn deco(shape: Shape, material: &Material, transform: Mat4, light: Light) -> Item {
        Builder::item(shape, material, transform, light, None)
    }

    /// Frees what was uploaded for the level.
    pub(super) fn drop_gpu(self, store: &mut Store, link: &mut Link) {
        for m in self.meshes {
            store.remove_mesh(link, m);
        }
        for t in self.textures {
            store.remove_texture(link, t);
        }
    }

    pub(super) fn has_sky(&self) -> bool {
        self.sky.is_some()
    }

    /// Takes over what script did to the followed actors; how many had changed.
    pub(super) fn follow(&mut self, vm: &Vm) -> u64 {
        let items = &mut self.items;
        let mut moved = 0;
        self.followed.retain_mut(|(follow, mine)| {
            if vm.objects[follow.actor].deleted {
                for &i in mine.iter() {
                    items[i].hidden = true;
                }
                return false;
            }
            if let Some(change) = follow.moved(vm) {
                moved += 1;
                for &i in mine.iter() {
                    let item = &mut items[i];
                    item.draw.model = Mat4::from(change.delta * item.base);
                    item.hidden = change.hidden;
                }
            }
            true
        });
        moved
    }

    fn draw(item: &Item, view: &View, time: f32, min_radius: f32, out: &mut Vec<Draw>) {
        let model = item.draw.model;
        let center = model.transform_point3(item.center);
        let scale = model.x_axis.truncate().length().max(model.y_axis.truncate().length()).max(model.z_axis.truncate().length());
        let radius = item.half_extents.length() * scale;
        let distance = (center - view.pos).length();
        if (item.cull > 0.0 && distance > item.cull) || !view.sees_at_distance(center, radius, distance) || view.screen_radius(radius, distance) < min_radius {
            return;
        }
        let mut draw = item.draw.clone();
        draw.depth = distance - item.bias;
        if let Some(uv) = &item.uv {
            draw.uv = Mat3::from(uv.at(time)).to_cols_array();
        }
        if let Some(frames) = &item.frames {
            draw.tex = Some(*frames.at(time));
        }
        out.push(draw);
    }

    /// Adds the moving geometry and decorations `view` sees.
    pub(super) fn draws(&mut self, view: &View, time: f32, min_radius: f32, out: &mut Vec<Draw>) {
        if let Some(visible) = self.zones.as_mut().and_then(|z| z.moved(view.pos)) {
            self.visible = Some(visible);
        }
        let visible = self.visible.unwrap_or(ZoneSet::ALL);
        for item in self.items.iter().filter(|i| !i.hidden && (i.zone == 0 || visible.contains(i.zone))) {
            Self::draw(item, view, time, min_radius, out);
        }
    }

    /// The sky zone as seen with the main camera's `rotation` and projection: (eye, view
    /// projection, draws).
    pub(super) fn sky(&self, rotation: glam::Quat, fov: f32, aspect: f32, time: f32) -> Option<(Vec3, Mat4, Vec<Draw>)> {
        let sky = self.sky.as_ref()?;
        let view_proj = View::perspective(fov, aspect, 0.1, 4000.0, Mat4::from_rotation_translation(rotation, sky.origin));
        let view = View::new(view_proj, sky.origin, None);
        let mut out = Vec::new();
        for item in &sky.items {
            Self::draw(item, &view, time, 0.0, &mut out);
        }
        Some((sky.origin, view_proj, out))
    }
}

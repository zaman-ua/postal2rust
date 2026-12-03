//! The first-person view, shared by the frontends. `Weapon.RenderOverlays` (called from the HUD's
//! PostRender) places the weapon actor at the player's eye and calls `Canvas.DrawActor(self, false,
//! ClearZ, DisplayFOV)`; the Canvas native records each call. Those actors are drawn the way the
//! engine does: posed by their own animation instance, by a camera with its own depth buffer at the
//! canvas camera's position and `DisplayFOV`, under the 2D canvas.

use glam::Vec3;
use p2canvas::natives::ActorDraw;
use p2game::host::{resolve_path, GameHost};
use uscript::prop;
use uscript::vm::{ObjId, Value, Vm};

/// Near and far plane of the overlay cameras (metres).
#[cfg(feature = "native-gles")]
pub(crate) const NEAR: f32 = 0.02;
#[cfg(feature = "native-gles")]
pub(crate) const FAR: f32 = 100.0;

pub(crate) struct Requests {
    /// Skeletal actors of the view model: (actor, horizontal FOV in degrees, 0 = the scene's).
    pub view_model: Vec<(ObjId, f32)>,
    /// Static mesh actors drawn through the canvas (MapScreen arrow and trail, NewsScreen paper).
    pub statics: Vec<ActorDraw>,
}

/// Sorts out the `Canvas.DrawActor` calls of a frame.
pub(crate) fn requests(host: &GameHost, vm: &mut Vm, mut draws: Vec<ActorDraw>, trace: bool) -> Requests {
    draws.retain(|draw| draw.actor.is_some_and(|a| vm.objects.get(a).is_some_and(|o| !o.deleted)));
    let (statics, draws): (Vec<ActorDraw>, Vec<ActorDraw>) = draws.into_iter().partition(|d| d.actor.is_some_and(|a| {
        matches!(vm.get_prop(a, "DrawType"), Some(Value::Byte(super::props::DT_STATIC_MESH)))
    }));
    let mut wanted: Vec<(ObjId, f32)> = draws.iter().filter_map(|d| d.actor.map(|a| (a, d.fov))).collect();
    // RenderOverlays has just repositioned the view model. Bone-attached meshes, such as the
    // Krotchy doll, must follow that pose and be drawn with the same camera and depth buffer.
    let mut next = 0;
    while let Some(&(parent, fov)) = wanted.get(next) {
        next += 1;
        let Some(Value::Array(children)) = vm.field(parent, prop!("Attached")) else { continue };
        let before = wanted.len();
        for child in children.iter().filter_map(Value::as_obj) {
            if vm.objects.get(child).is_none_or(|o| o.deleted)
                || vm.field(child, prop!("Base")).and_then(Value::as_obj) != Some(parent)
                || vm.field(child, prop!("AttachmentBone")).is_none_or(Value::is_none_name)
                || vm.field(child, prop!("bHidden")).is_some_and(Value::as_bool)
                || !matches!(vm.field(child, prop!("DrawType")), Some(Value::Byte(super::characters::DT_MESH)))
                || wanted.iter().any(|&(actor, _)| actor == child)
            {
                continue;
            }
            wanted.push((child, fov));
        }
        if wanted.len() > before {
            host.update_bone_children(vm, parent);
        }
    }
    if trace {
        for d in &draws {
            let a = d.actor.map(|a| (vm.object_name(a), vm.get_prop(a, "Mesh").cloned(), vm.actor_loc(a)));
            println!("FP DrawActor {a:?} fov {} clearz {}", d.fov, d.clear_z);
        }
    }
    Requests { view_model: wanted, statics }
}

/// The static mesh actors among `draws` that can still be drawn: (actor, FOV, mesh path).
pub(crate) fn canvas_requests(vm: &Vm, draws: &[ActorDraw]) -> Vec<(ObjId, f32, String)> {
    draws
        .iter()
        .filter_map(|d| {
            let a = d.actor?;
            // No bHidden check: Canvas.DrawActor draws hidden actors (MapScreen's RawActors are
            // bHidden so the world view skips them).
            if vm.objects[a].deleted {
                return None;
            }
            let p = vm.get_prop(a, "StaticMesh").and_then(|v| v.as_resource())?.to_string();
            Some((a, d.fov, p))
        })
        .collect()
}

/// The horizontal FOV (degrees, as UE2) of an overlay camera: the first one asked for, else the
/// canvas camera's.
pub(crate) fn horizontal_fov(asked: impl Iterator<Item = f32>, canvas: f32) -> f32 {
    let mut asked = asked;
    asked.find(|f| *f > 1.0).unwrap_or(canvas).clamp(10.0, 170.0)
}

/// Radians, for a window of `aspect`.
pub(crate) fn vertical_fov(horizontal: f32, aspect: f32) -> f32 {
    2.0 * ((horizontal.to_radians() * 0.5).tan() / aspect).atan()
}

/// The canvas camera (the player's eye and view rotation) in render space: (position, forward, up).
pub(crate) fn camera_pose(c: &p2canvas::natives::Camera) -> (Vec3, Vec3, Vec3) {
    // Unreal view: X forward, Z up (the rotator's axes), with Y and Z swapped. The swap is a
    // reflection, so the axes are mapped directly rather than decomposing a matrix.
    let r = p2anim::space::rotator_mat(c.rotation);
    let swap = |v: Vec3| Vec3::new(v.x, v.z, v.y);
    (p2anim::space::to_bevy(c.location), swap(r.x_axis.truncate()).normalize_or_zero(), swap(r.z_axis.truncate()).normalize_or_zero())
}

/// Illuminance of the view model's key light (`P2GAME_FP_KEY`).
pub(crate) fn key_lux() -> f32 {
    std::env::var("P2GAME_FP_KEY").ok().and_then(|s| s.parse().ok()).unwrap_or(9500.0)
}

/// The direction the view model's key light shines: the level sun's when it reaches the eye at
/// `eye` (Unreal units), else from above, slightly left of and behind the eye.
pub(crate) fn key_direction(eye: [f32; 3], forward: Vec3, up: Vec3, sun: Option<Vec3>) -> Vec3 {
    let right = forward.cross(up).normalize_or_zero();
    // UE2 lights the view model like any actor, by the level's lights in world space: the sun
    // shines from its own direction, so facing the sun (suburbs-3 start, orig_pfe_00: palm
    // 136,86,61, slide dark steel) the visible side of the gun and hands is in their own
    // shade, and with the sun behind (squid's fo.png, palm 219,129,87) it is lit. A light
    // fixed above-behind the eye lit the visible side always (FIDELITY #15, flat and bright).
    // Where the sun does not reach the eye (indoors, no Sunlight) the earlier view-fixed key
    // stays (stand-in for the room's point lights; no original indoor reference yet).
    sun.filter(|d| std::env::var_os("P2GAME_FP_VIEW_KEY").is_none() && sun_reaches(eye, *d)).unwrap_or(forward * 0.8 - up * 0.6 + right * 0.3)
}

/// True if the level sun reaches the eye at `eye` (Unreal units): nothing solid on a line toward
/// the sun. `dir` is the direction it shines, render space.
fn sun_reaches(eye: [f32; 3], dir: Vec3) -> bool {
    // A 20000 uu level trace every frame was ~6% of the main thread. The answer only changes when
    // the eye or the sun moves: reuse it while the eye stays within 24 uu (~0.5 m, a few frames
    // of running) and the sun is unchanged; only the lit/shaded choice is cached.
    thread_local!(static LAST: std::cell::Cell<Option<([f32; 3], Vec3, bool)>> = const { std::cell::Cell::new(None) });
    if let Some((e, d, r)) = LAST.with(|l| l.get()) {
        if d == dir && (Vec3::from(e) - Vec3::from(eye)).length_squared() < 24.0 * 24.0 {
            return r;
        }
    }
    let r = sun_reaches_uncached(eye, dir);
    LAST.with(|l| l.set(Some((eye, dir, r))));
    r
}

fn sun_reaches_uncached(eye: [f32; 3], dir: Vec3) -> bool {
    let Some(w) = p2game::physics::level_collision() else { return true };
    // Render space (x, y up, z) -> Unreal (x, z, y).
    let to_sun = Vec3::new(-dir.x, -dir.z, -dir.y).normalize_or_zero();
    if to_sun == Vec3::ZERO {
        return true;
    }
    let from = Vec3::from(eye);
    match w.line(from, from + to_sun * 20000.0) {
        None => true,
        Some(h) => !h.start_solid && h.t >= 0.98,
    }
}

/// True if the static mesh's first material is a Shader with OutputBlending OB_Darken (6).
pub(crate) fn canvas_darken(lib: &upkg::library::Library, path: &str, skin0: Option<&upkg::library::Obj>) -> bool {
    (|| {
        let o = resolve_path(lib, path, Some("StaticMesh"))?;
        let sm = upkg::staticmesh::read_static_mesh(&o.pkg, o.export).ok()?;
        // Skins[0] overrides the mesh's material. NewsScreen's paper is a NewspaperBox skinned
        // with the day's plain newspaper texture; judging by the mesh's own (OB_Darken) shader
        // drew it inverted and multiplied: dark and see-through.
        let m = match skin0 {
            Some(s) => s.clone(),
            None => sm.materials.first().and_then(|r| lib.resolve(&o.pkg, *r))?,
        };
        Some(m.class().eq_ignore_ascii_case("Shader") && upkg::begin_object(&m.pkg, m.export).ok()?.1.byte("OutputBlending") == Some(6))
    })()
    .unwrap_or(false)
}

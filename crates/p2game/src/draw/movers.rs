//! The map's static mesh actors that script may still move, hide or destroy (movers: doors, lifts;
//! anything not `bStatic`): following them from the VM. Shared by the frontends.

use glam::{Affine3A, Mat3, Vec3};
use p2scene::scene::to_render;
use uscript::vm::{ObjId, Value, Vm};

/// Unreal angle units to radians.
const ROT: f32 = std::f32::consts::TAU / 65536.0;

/// Actor placement in render space (metres, Y up) from Unreal Location / Rotation / scale.
fn placement(loc: [f32; 3], rot: [i32; 3], scale: [f32; 3]) -> Affine3A {
    let (sp, cp) = (rot[0] as f32 * ROT).sin_cos();
    let (sy, cy) = (rot[1] as f32 * ROT).sin_cos();
    let (sr, cr) = (rot[2] as f32 * ROT).sin_cos();
    // Unreal rotation: roll about X, then pitch about Y, then yaw about Z; columns are the
    // actor's forward, right and up axes in world space.
    let fwd = Vec3::new(cp * cy, cp * sy, sp);
    let right = Vec3::new(sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp);
    let up = Vec3::new(-(cr * sp * cy + sr * sy), -(cr * sp * sy - sr * cy), cr * cp);
    let m = Mat3::from_cols(fwd * scale[0], right * scale[1], up * scale[2]);
    // Unreal (X, Y, Z) maps to render space (X, Z, Y); the swap is its own inverse.
    let swap = Mat3::from_cols(Vec3::X, Vec3::Z, Vec3::Y);
    Affine3A::from_mat3_translation(swap * m * swap, to_render(loc))
}

#[derive(Clone, Copy, PartialEq)]
struct Pose {
    loc: [f32; 3],
    rot: [i32; 3],
    scale: [f32; 3],
    hidden: bool,
}

/// Property slots read by [`pose`], resolved once per actor (an object's class never changes)
/// instead of hashing four property names per actor every frame.
#[derive(Clone, Copy)]
struct PoseSlots([Option<usize>; 6]);

impl PoseSlots {
    fn of(vm: &Vm, a: ObjId) -> Self {
        let c = &vm.classes[vm.objects[a].class];
        PoseSlots(["DrawScale", "DrawScale3D", "Location", "Rotation", "bHidden", "AttachmentBone"].map(|n| c.slot(n)))
    }
}

fn pose(vm: &Vm, a: ObjId, sl: &PoseSlots) -> Pose {
    let slots = &vm.objects[a].slots;
    let get = |i: usize| sl.0[i].and_then(|s| slots.get(s));
    let s = get(0).map(|v| v.as_float()).unwrap_or(1.0);
    let s3 = match get(1) {
        Some(Value::Vector(v)) => *v,
        _ => [1.0; 3],
    };
    Pose {
        loc: get(2).map(|v| v.as_vec()).unwrap_or_default(),
        rot: get(3).map(|v| v.as_rot()).unwrap_or_default(),
        scale: [s * s3[0], s * s3[1], s * s3[2]],
        hidden: {
            // `ai::render_hidden` with the actor's own step read through cached slots (this runs
            // for every level static mesh actor every frame): hidden if bHidden; only an actor on
            // a bone of its Base needs the Base-chain walk.
            let on_bone = matches!(get(5), Some(Value::Name(n)) if !n.is_empty() && !n.eq_ignore_ascii_case("None"));
            if get(4).is_some_and(|v| v.as_bool()) {
                true
            } else if on_bone {
                p2game::ai::render_hidden(vm, a)
            } else {
                false
            }
        },
    }
}

/// How an actor's drawables have to change.
pub(crate) struct Moved {
    /// Applied in front of each drawable's transform as loaded.
    pub delta: Affine3A,
    pub hidden: bool,
    /// `hidden` differs from before.
    pub hidden_changed: bool,
}

/// An actor followed from where its drawables were loaded.
pub(crate) struct Follow {
    pub actor: ObjId,
    slots: PoseSlots,
    inverse_initial: Affine3A,
    last: Option<Pose>,
}

impl Follow {
    /// `loaded_at`: the placement the drawables have, where that may differ from the actor's (after
    /// a save load they are the map's, the actor is where it was saved); the first
    /// [`Follow::moved`] then puts them there.
    pub(crate) fn new(vm: &Vm, actor: ObjId, loaded_at: Option<Affine3A>) -> Follow {
        let slots = PoseSlots::of(vm, actor);
        let now = pose(vm, actor, &slots);
        let inverse_initial = loaded_at.unwrap_or_else(|| placement(now.loc, now.rot, now.scale)).inverse();
        Follow { actor, slots, inverse_initial, last: loaded_at.is_none().then_some(now) }
    }

    /// Hidden from the start (script only reports changes).
    pub(crate) fn hidden_at_load(&self) -> bool {
        self.last.is_some_and(|p| p.hidden)
    }

    /// What changed since the last call.
    pub(crate) fn moved(&mut self, vm: &Vm) -> Option<Moved> {
        let now = pose(vm, self.actor, &self.slots);
        if Some(now) == self.last {
            return None;
        }
        let delta = placement(now.loc, now.rot, now.scale) * self.inverse_initial;
        let hidden_changed = self.last.is_none_or(|p| now.hidden != p.hidden);
        self.last = Some(now);
        Some(Moved { delta, hidden: now.hidden, hidden_changed })
    }
}

/// The placement a saved level's drawable was loaded with, for an actor that can have moved since:
/// the map's (see [`Follow::new`]).
pub(crate) fn map_placement(vm: &Vm, actor: ObjId, from_save: bool, instance: Option<glam::Mat4>) -> Option<Affine3A> {
    instance.filter(|m| from_save && m.determinant() != 0.0 && !vm.get_prop(actor, "bStatic").is_some_and(Value::as_bool)).map(Affine3A::from_mat4)
}

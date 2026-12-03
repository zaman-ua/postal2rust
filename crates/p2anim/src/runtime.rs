//! UE2-style skeletal animation runtime, independent of any renderer.
//!
//! One [`AnimInstance`] per animated actor implements the Actor animation natives with UE2
//! channel semantics:
//!
//! - Channel 0 is the base pose and covers the whole skeleton. Higher channels blend over it in
//!   index order with their own alpha, optionally restricted to the subtree under a blend root
//!   bone (`AnimBlendParams`). Alpha can ramp in and out automatically or be driven with
//!   `AnimBlendToAlpha`.
//! - `PlayAnim`/`LoopAnim` with a tween time blend from the channel's current pose to the first
//!   frame of the new sequence before playing it. `TweenAnim` only tweens, then stops.
//! - Frames are normalized like UE2's `AnimFrame` (0..1 over the sequence). Rates are normalized
//!   per second: `PlayAnim(Rate)` multiplies the sequence's own frames-per-second rate. A
//!   non-looping sequence ends at frame `(N-1)/N`.
//! - `tick` advances the channels and reports `AnimEnd(channel)` and notifies (decoded
//!   `AnimNotify_*` objects) through an [`AnimEventSink`], in time order within the tick.
//! - Bone controllers (`SetBoneRotation`, `SetBoneDirection`, `SetBoneLocation`, `SetBoneScale`)
//!   are applied after blending. Root motion can be locked out of the pose and read back as
//!   per-tick deltas (`LockRootMotion`, `GetRootLocationDelta`, ...).
//! - Attachments (`AttachToBone`) are tracked by host id with a relative location and rotation.
//!   [`AnimInstance::attachment_transform`] gives their actor-space matrix.
//!
//! Space conventions: everything is in Unreal space (Z up, units). "Mesh space" is the
//! skeleton's own space. "Actor space" applies the LodMesh transform (origin, rotation, scale).
//! The host multiplies by the actor's world transform.

use crate::notify::Notify;
use glam::{Mat3, Mat4, Quat, Vec3};
use std::collections::HashMap;
use uscript::vm::FastMap;
use std::sync::Arc;
use upkg::skeletal::{MeshAnimation, SkeletalMesh};

/// Pitch, yaw, roll in Unreal angle units (65536 = full turn).
pub type Rotator = [i32; 3];

const URAD: f32 = std::f32::consts::TAU / 65536.0;

/// Rotation matrix of a rotator. Columns are the rotated X (forward), Y (right) and Z (up) axes.
pub fn rotator_mat3(r: Rotator) -> Mat3 {
    let (sp, cp) = (r[0] as f32 * URAD).sin_cos();
    let (sy, cy) = (r[1] as f32 * URAD).sin_cos();
    let (sr, cr) = (r[2] as f32 * URAD).sin_cos();
    Mat3::from_cols(
        Vec3::new(cp * cy, cp * sy, sp),
        Vec3::new(sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp),
        Vec3::new(-(cr * sp * cy + sr * sy), cy * sr - cr * sp * sy, cr * cp),
    )
}

pub fn rotator_quat(r: Rotator) -> Quat {
    Quat::from_mat3(&rotator_mat3(r)).normalize()
}

/// Inverse of [`rotator_mat3`] (for orthonormal matrices).
pub fn mat3_to_rotator(m: Mat3) -> Rotator {
    let x = m.x_axis;
    let pitch = x.z.atan2((x.x * x.x + x.y * x.y).sqrt());
    let yaw = x.y.atan2(x.x);
    let roll = (-m.y_axis.z).atan2(m.z_axis.z);
    [(pitch / URAD).round() as i32, (yaw / URAD).round() as i32, (roll / URAD).round() as i32]
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoneTransform {
    pub rot: Quat,
    pub pos: Vec3,
}

impl BoneTransform {
    pub const IDENTITY: Self = Self { rot: Quat::IDENTITY, pos: Vec3::ZERO };

    pub fn mat(&self) -> Mat4 {
        Mat4::from_rotation_translation(self.rot, self.pos)
    }

    pub fn lerp(a: Self, b: Self, t: f32) -> Self {
        let b_rot = if a.rot.dot(b.rot) < 0.0 { -b.rot } else { b.rot };
        Self { rot: a.rot.slerp(b_rot, t).normalize(), pos: a.pos.lerp(b.pos, t) }
    }
}

/// UE2 `Coords`: an origin and three axes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coords {
    pub origin: Vec3,
    pub x_axis: Vec3,
    pub y_axis: Vec3,
    pub z_axis: Vec3,
}

impl Coords {
    pub fn from_mat(m: Mat4) -> Self {
        Self { origin: m.w_axis.truncate(), x_axis: m.x_axis.truncate(), y_axis: m.y_axis.truncate(), z_axis: m.z_axis.truncate() }
    }
}

/// Reference skeleton: bone hierarchy and bind pose (local transforms, true rotations).
#[derive(Debug, Clone)]
pub struct Skeleton {
    pub names: Vec<String>,
    /// Parent index per bone (root points to itself).
    pub parents: Vec<usize>,
    pub ref_pose: Vec<BoneTransform>,
    /// Mesh space to actor space (LodMesh rotation, scale and origin).
    pub mesh_xform: Mat4,
    sockets: Vec<Socket>,
    reach: std::sync::OnceLock<f32>,
}

#[derive(Debug, Clone)]
struct Socket {
    name: String,
    bone: usize,
    transform: Mat4,
}

/// Converts a stored bone quaternion to its true rotation. The root is used as stored; every
/// other bone stores the conjugate (measured in upkg's `skel_convention` example).
pub fn stored_quat(bone: usize, q: [f32; 4]) -> Quat {
    let q = Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize();
    if bone == 0 { q } else { q.conjugate() }
}

impl Skeleton {
    pub fn new(names: Vec<String>, parents: Vec<usize>, ref_pose: Vec<BoneTransform>, mesh_xform: Mat4) -> Self {
        Self { names, parents, ref_pose, mesh_xform, sockets: Vec::new(), reach: Default::default() }
    }

    pub fn from_mesh(mesh: &SkeletalMesh) -> Self {
        let mesh_xform = Mat4::from_mat3(rotator_mat3(mesh.rotation)) * Mat4::from_scale(Vec3::from(mesh.scale)) * Mat4::from_translation(-Vec3::from(mesh.origin));
        let mut skeleton = Self::new(
            mesh.bones.iter().map(|b| b.name.clone()).collect(),
            mesh.bones.iter().map(|b| b.parent as usize).collect(),
            mesh.bones.iter().enumerate().map(|(i, b)| BoneTransform { rot: stored_quat(i, b.rotation), pos: Vec3::from(b.position) }).collect(),
            mesh_xform,
        );
        skeleton.sockets = mesh.attach_aliases.iter().zip(&mesh.attach_bones).zip(&mesh.attach_coords).filter_map(|((name, bone), coords)| {
            let bone = skeleton.bone(bone)?;
            let [x, y, z] = coords.axes.map(Vec3::from);
            let transform = Mat4::from_cols(x.extend(0.0), y.extend(0.0), z.extend(0.0), Vec3::from(coords.origin).extend(1.0));
            transform.is_finite().then(|| Socket { name: name.clone(), bone, transform })
        }).collect();
        skeleton
    }

    /// How far the reference pose reaches from the actor's origin, in actor-space units.
    pub fn reach(&self) -> f32 {
        *self.reach.get_or_init(|| self.compute_reach())
    }

    fn compute_reach(&self) -> f32 {
        let mut world: Vec<Mat4> = Vec::with_capacity(self.len());
        for (b, local) in self.ref_pose.iter().enumerate() {
            let parent = self.parents[b];
            world.push(if b == 0 || parent == b { local.mat() } else { world[parent] * local.mat() });
        }
        world.iter().map(|m| (self.mesh_xform * *m).w_axis.truncate().length()).fold(0.0, f32::max)
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn bone(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.eq_ignore_ascii_case(name))
    }

    pub fn has_socket(&self, name: &str) -> bool {
        self.socket(name).is_some()
    }

    fn socket(&self, name: &str) -> Option<&Socket> {
        self.sockets.iter().find(|socket| socket.name.eq_ignore_ascii_case(name))
    }

    fn attachment_point(&self, name: &str) -> Option<(usize, Mat4)> {
        if let Some(socket) = self.socket(name) {
            return Some((socket.bone, socket.transform));
        }
        Some((self.bone(name)?, Mat4::IDENTITY))
    }

    /// True if `bone` is `root` or one of its descendants.
    pub fn in_subtree(&self, mut bone: usize, root: usize) -> bool {
        for _ in 0..self.len() {
            if bone == root {
                return true;
            }
            let p = self.parents[bone];
            if p == bone {
                return false;
            }
            bone = p;
        }
        false
    }
}

/// An animation set with its decoded notifies (shared between instances).
pub struct AnimSet {
    pub name: String,
    pub anim: Arc<MeshAnimation>,
    /// Notifies per sequence, sorted by normalized time.
    pub notifies: Vec<Vec<Notify>>,
}

impl AnimSet {
    pub fn new(anim: Arc<MeshAnimation>, notifies: Vec<Vec<Notify>>) -> Self {
        Self { name: anim.name.clone(), anim, notifies }
    }

    pub fn find(&self, seq: &str) -> Option<usize> {
        self.anim.find(seq)
    }

    /// Number of frames used for timing (at least 1).
    pub fn frames(&self, seq: usize) -> f32 {
        let s = &self.anim.sequences[seq];
        self.anim.moves.get(seq).map_or(0.0, |m| m.track_time).max(s.num_frames as f32).max(1.0)
    }
}

/// The bones a pose computation covers.
#[derive(Clone, Copy)]
enum Bones<'a> {
    All,
    /// The same bones as a membership mask and in skeleton order, including all ancestors.
    Only { mask: &'a [bool], indices: &'a [usize] },
}

impl<'a> Bones<'a> {
    #[inline]
    fn indices(self, count: usize) -> impl Iterator<Item = usize> + 'a {
        let len = match self {
            Bones::All => count,
            Bones::Only { indices, .. } => indices.len(),
        };
        (0..len).map(move |i| match self {
            Bones::All => i,
            Bones::Only { indices, .. } => indices[i],
        })
    }

    fn contains(self, bone: usize) -> bool {
        match self {
            Bones::All => true,
            Bones::Only { mask, .. } => mask[bone],
        }
    }
}

/// An animation set linked to a particular skeleton.
pub struct Linked {
    pub set: Arc<AnimSet>,
    /// Animation bone index to skeleton bone index.
    pub map: Vec<Option<usize>>,
    /// Per sequence, built on first partial sample: skeleton bone -> index of the track that
    /// drives it (the last one, as a full pass over the tracks would leave it), u32::MAX = none.
    track_of: Vec<std::sync::OnceLock<Box<[u32]>>>,
}

impl Linked {
    pub fn new(set: Arc<AnimSet>, skel: &Skeleton) -> Self {
        let map = set.anim.bones.iter().map(|b| skel.bone(&b.name)).collect();
        let track_of = set.anim.moves.iter().map(|_| std::sync::OnceLock::new()).collect();
        Self { set, map, track_of }
    }

    /// Samples a sequence at a normalized frame. Unanimated bones are None.
    pub fn sample(&self, seq: usize, frame: f32, looping: bool, out: &mut [Option<BoneTransform>]) {
        self.sample_bones(seq, frame, looping, Bones::All, out);
    }

    fn sample_bones(&self, seq: usize, frame: f32, looping: bool, bones: Bones, out: &mut [Option<BoneTransform>]) {
        let Some(m) = self.set.anim.moves.get(seq) else { return };
        let n = self.set.frames(seq);
        let f = frame * n;
        if let Bones::Only { indices, .. } = bones {
            // A few bones (attachment chains): look their tracks up instead of scanning them all.
            let table = self.track_of[seq].get_or_init(|| {
                let mut t: Vec<u32> = Vec::new();
                for i in 0..m.tracks.len() {
                    let ab = m.bone_indices.get(i).map_or(i, |&b| b as usize);
                    let Some(Some(sb)) = self.map.get(ab) else { continue };
                    if t.len() <= *sb {
                        t.resize(*sb + 1, u32::MAX);
                    }
                    t[*sb] = i as u32;
                }
                t.into_boxed_slice()
            });
            for &sb in indices {
                let Some(&i) = table.get(sb) else { continue };
                if i == u32::MAX || sb >= out.len() {
                    continue;
                }
                let (q, p) = m.tracks[i as usize].sample(f, n, looping);
                out[sb] = Some(BoneTransform { rot: stored_quat(sb, q), pos: Vec3::from(p) });
            }
            return;
        }
        for (i, t) in m.tracks.iter().enumerate() {
            let ab = m.bone_indices.get(i).map_or(i, |&b| b as usize);
            let Some(Some(sb)) = self.map.get(ab) else { continue };
            if *sb >= out.len() || !bones.contains(*sb) {
                continue;
            }
            let (q, p) = t.sample(f, n, looping);
            out[*sb] = Some(BoneTransform { rot: stored_quat(*sb, q), pos: Vec3::from(p) });
        }
    }

    /// Samples only the track driving skeleton bone 0 (root motion bookkeeping).
    pub fn sample_root(&self, seq: usize, frame: f32, looping: bool) -> Option<BoneTransform> {
        let m = self.set.anim.moves.get(seq)?;
        let n = self.set.frames(seq);
        for (i, t) in m.tracks.iter().enumerate() {
            let ab = m.bone_indices.get(i).map_or(i, |&b| b as usize);
            if self.map.get(ab).copied().flatten() == Some(0) {
                let (q, p) = t.sample(frame * n, n, looping);
                return Some(BoneTransform { rot: stored_quat(0, q), pos: Vec3::from(p) });
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
pub enum AnimEvent {
    /// The channel's sequence reached its end (every loop for looping sequences, or the end of
    /// a tween started by `TweenAnim`).
    AnimEnd { channel: usize },
    /// A notify of the playing sequence was crossed.
    Notify { channel: usize, sequence: String, notify: Notify },
}

/// Receives animation events during [`AnimInstance::tick`].
pub trait AnimEventSink {
    fn event(&mut self, e: AnimEvent);
}

impl AnimEventSink for Vec<AnimEvent> {
    fn event(&mut self, e: AnimEvent) {
        self.push(e);
    }
}

/// Discards all events.
pub struct NoEvents;

impl AnimEventSink for NoEvents {
    fn event(&mut self, _: AnimEvent) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameUnit {
    /// 0..1 over the sequence (UE2 `AnimFrame`).
    Normalized,
    /// Frame number.
    Frames,
}

#[derive(Clone)]
pub struct Channel {
    pub seq: Option<(Arc<Linked>, usize)>,
    /// Normalized frame (0..1).
    pub frame: f32,
    /// Normalized frames per second.
    pub rate: f32,
    pub looping: bool,
    pub playing: bool,
    tween_from: Option<Vec<BoneTransform>>,
    tween_t: f32,
    tween_dur: f32,
    /// Stop when the tween finishes (TweenAnim).
    tween_only: bool,
    /// Current blend alpha (channels > 0).
    pub alpha: f32,
    target_alpha: f32,
    alpha_rate: f32,
    /// Alpha set by AnimBlendParams (reached after blend-in).
    pub blend_alpha: f32,
    pub blend_in: f32,
    pub blend_out: f32,
    /// Blend root bone; None = whole skeleton.
    pub root: Option<usize>,
    pub global_pose: bool,
    pub notify_enabled: bool,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            seq: None,
            frame: 0.0,
            rate: 0.0,
            looping: false,
            playing: false,
            tween_from: None,
            tween_t: 0.0,
            tween_dur: 0.0,
            tween_only: false,
            alpha: 0.0,
            target_alpha: 0.0,
            alpha_rate: 0.0,
            blend_alpha: 0.0,
            blend_in: 0.0,
            blend_out: 0.0,
            root: None,
            global_pose: false,
            notify_enabled: true,
        }
    }
}

impl Channel {
    fn end_frame(&self) -> f32 {
        match &self.seq {
            Some((l, s)) if !self.looping => {
                let n = l.set.frames(*s);
                if n > 1.0 { (n - 1.0) / n } else { 1.0 }
            }
            _ => 1.0,
        }
    }

    pub fn sequence_name(&self) -> Option<&str> {
        self.seq.as_ref().map(|(l, s)| l.set.anim.sequences[*s].name.as_str())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum RotSpace {
    /// Added on top of the animated local rotation (UE2 Space 0).
    Local,
    /// Replaces the bone's local rotation (UE2 Space 1).
    Replace,
    /// Absolute rotation in mesh space (UE2 Space 2, also SetBoneDirection).
    Component,
}

#[derive(Clone, Copy, Debug)]
struct BoneRot {
    rot: Quat,
    space: RotSpace,
    alpha: f32,
}

#[derive(Clone, Copy, Debug)]
struct BoneLoc {
    offset: Vec3,
    alpha: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct Attachment {
    pub bone: usize,
    pub relative: Mat4,
}

struct Attached {
    transform: Attachment,
    socket: Mat4,
    /// Script inputs for the current matrix. Arbitrary matrices have no matching inputs.
    relative_input: Option<([u32; 3], Rotator)>,
}

pub struct AnimInstance {
    pub skeleton: Arc<Skeleton>,
    sets: Vec<Arc<Linked>>,
    pub channels: Vec<Channel>,
    rot_ctrl: HashMap<usize, BoneRot>,
    loc_ctrl: HashMap<usize, BoneLoc>,
    /// Scale slot -> (bone, scale).
    scale_slots: HashMap<i32, (usize, f32)>,
    attachments: FastMap<u64, Attached>,
    root_lock: i32,
    root_prev: Option<BoneTransform>,
    root_delta_pos: Vec3,
    root_delta_rot: Quat,
    root_current: BoneTransform,
    locals: Vec<BoneTransform>,
    world: Vec<Mat4>,
    dirty: bool,
    /// Per-channel sample buffer reused by `evaluate`.
    scratch_sampled: Vec<Option<BoneTransform>>,
    /// Channel 0's root transform at the end of the last tick, with what it was sampled from
    /// (set, sequence, frame bits, looping): the next tick's "before" value when the channel
    /// was not touched in between.
    /// The `Arc` keeps the set alive, so its address cannot be reused by another one.
    root_cache: Option<((Arc<Linked>, usize, u32, bool), Option<BoneTransform>)>,
    /// Buffers of the partial pose behind `attachment_transforms`.
    partial_pose: Vec<BoneTransform>,
    partial_world: Vec<Mat4>,
    partial_mask: Vec<bool>,
    partial_indices: Vec<usize>,
    /// Mesh-space bone matrices forced by physics (ragdoll); replaces the animated pose.
    physics_pose: Option<Vec<Mat4>>,
}

impl AnimInstance {
    pub fn new(skeleton: Arc<Skeleton>) -> Self {
        let n = skeleton.len();
        let mut s = Self {
            skeleton,
            sets: Vec::new(),
            channels: vec![Channel::default()],
            rot_ctrl: HashMap::new(),
            loc_ctrl: HashMap::new(),
            scale_slots: HashMap::new(),
            attachments: Default::default(),
            root_lock: 0,
            root_prev: None,
            root_delta_pos: Vec3::ZERO,
            root_delta_rot: Quat::IDENTITY,
            root_current: BoneTransform::IDENTITY,
            locals: vec![BoneTransform::IDENTITY; n],
            world: vec![Mat4::IDENTITY; n],
            dirty: true,
            scratch_sampled: Vec::new(),
            root_cache: None,
            partial_pose: Vec::new(),
            partial_world: Vec::new(),
            partial_mask: Vec::new(),
            partial_indices: Vec::new(),
            physics_pose: None,
        };
        s.evaluate();
        s
    }

    // ---- animation sets -------------------------------------------------------------------

    /// `LinkSkelAnim`: adds `set` to the instance's linked sets. Like UE2's AnimLinkups, sets are
    /// searched in link order, so the first one linked wins: a pawn links its mesh's own default
    /// set before CoreMeshAnim, and a fat pawn (default animFat) must not play animAvg's
    /// sequences of the same name (their bone offsets are the average skeleton's: shrunken upper
    /// arms, stretched forearms and shins on the fat mesh). Linking a set again keeps its place.
    pub fn link_skel_anim(&mut self, set: Arc<AnimSet>) {
        if !self.sets.iter().any(|s| Arc::ptr_eq(&s.set, &set)) {
            let l = Arc::new(Linked::new(set, &self.skeleton));
            self.sets.push(l);
        }
    }

    /// Adds an extra animation set searched after the existing ones.
    pub fn add_anim_set(&mut self, set: Arc<AnimSet>) {
        if !self.sets.iter().any(|s| Arc::ptr_eq(&s.set, &set)) {
            let l = Arc::new(Linked::new(set, &self.skeleton));
            self.sets.push(l);
        }
    }

    pub fn anim_sets(&self) -> impl Iterator<Item = &Arc<AnimSet>> {
        self.sets.iter().map(|l| &l.set)
    }

    fn find_seq(&self, name: &str) -> Option<(Arc<Linked>, usize)> {
        self.sets.iter().find_map(|l| l.set.find(name).map(|s| (l.clone(), s)))
    }

    /// `HasAnim`.
    pub fn has_anim(&self, name: &str) -> bool {
        self.find_seq(name).is_some()
    }

    fn channel_mut(&mut self, c: usize) -> &mut Channel {
        if self.channels.len() <= c {
            self.channels.resize_with(c + 1, Channel::default);
        }
        &mut self.channels[c]
    }

    /// Current pose of one channel alone (used as the tween source).
    fn channel_pose(&self, c: usize) -> Vec<BoneTransform> {
        let mut pose = if c == 0 { self.locals.clone() } else { self.skeleton.ref_pose.clone() };
        if let Some(ch) = self.channels.get(c) {
            if c > 0 {
                // Start from the blended pose so higher channels tween from what is visible.
                pose = self.locals.clone();
            }
            if let Some(src) = self.sample_channel(ch) {
                for (p, s) in pose.iter_mut().zip(src) {
                    if let Some(s) = s {
                        *p = s;
                    }
                }
            }
        }
        pose
    }

    fn sample_channel(&self, ch: &Channel) -> Option<Vec<Option<BoneTransform>>> {
        let mut out = Vec::new();
        self.sample_channel_into(ch, Bones::All, &mut out).then_some(out)
    }

    /// [`Self::sample_channel`] into a caller buffer (resized and cleared); false if the channel
    /// has no sequence.
    fn sample_channel_into(&self, ch: &Channel, bones: Bones, out: &mut Vec<Option<BoneTransform>>) -> bool {
        let Some((l, s)) = ch.seq.as_ref() else { return false };
        out.resize(self.skeleton.len(), None);
        match bones {
            Bones::All => out.fill(None),
            Bones::Only { indices, .. } => {
                for &b in indices { out[b] = None; }
            }
        }
        l.sample_bones(*s, ch.frame, ch.looping, bones, out);
        if let Some(from) = &ch.tween_from {
            let t = if ch.tween_dur > 0.0 { (ch.tween_t / ch.tween_dur).clamp(0.0, 1.0) } else { 1.0 };
            for b in bones.indices(out.len()) {
                let o = &mut out[b];
                let target = o.unwrap_or(self.skeleton.ref_pose[b]);
                *o = Some(BoneTransform::lerp(from[b], target, t));
            }
        }
        true
    }

    // ---- playback natives -----------------------------------------------------------------

    fn start(&mut self, name: &str, rate: f32, tween: f32, channel: usize, looping: bool, tween_only: bool) -> bool {
        let Some((l, s)) = self.find_seq(name) else { return false };
        if looping && !tween_only {
            if let Some(ch) = self.channels.get_mut(channel) {
                if ch.looping && ch.playing && ch.seq.as_ref().is_some_and(|(cl, cs)| Arc::ptr_eq(cl, &l) && *cs == s) {
                    // LoopAnim on the sequence already looping only updates the rate.
                    let rate = if rate > 0.0 { rate } else { 1.0 };
                    ch.rate = rate * l.set.anim.sequences[s].rate / l.set.frames(s);
                    return true;
                }
            }
        }
        if tween > 0.0 && self.dirty {
            // The tween source is the visible pose; bring it up to date first (lazy evaluation).
            self.evaluate();
        }
        let tween_from = (tween > 0.0).then(|| self.channel_pose(channel));
        let ch = self.channel_mut(channel);
        let seq_rate = l.set.anim.sequences[s].rate;
        let frames = l.set.frames(s);
        let rate = if rate > 0.0 { rate } else { 1.0 };
        ch.rate = rate * seq_rate / frames;
        ch.seq = Some((l, s));
        ch.frame = 0.0;
        ch.looping = looping;
        ch.playing = true;
        ch.tween_only = tween_only;
        ch.tween_from = tween_from;
        ch.tween_t = 0.0;
        ch.tween_dur = tween.max(0.0);
        if channel > 0 && ch.blend_in > 0.0 {
            ch.alpha = 0.0;
            ch.target_alpha = ch.blend_alpha;
            ch.alpha_rate = ch.blend_alpha / ch.blend_in;
        }
        self.dirty = true;
        true
    }

    /// `PlayAnim(Sequence, Rate, TweenTime, Channel)`. A rate of 0 means 1.
    pub fn play_anim(&mut self, name: &str, rate: f32, tween: f32, channel: usize) -> bool {
        self.start(name, rate, tween, channel, false, false)
    }

    /// `LoopAnim(Sequence, Rate, TweenTime, Channel)`.
    pub fn loop_anim(&mut self, name: &str, rate: f32, tween: f32, channel: usize) -> bool {
        self.start(name, rate, tween, channel, true, false)
    }

    /// `PlayAnimAt`: like PlayAnim but starting at a normalized frame.
    pub fn play_anim_at(&mut self, name: &str, rate: f32, tween: f32, channel: usize, at_frame: f32) -> bool {
        let ok = self.play_anim(name, rate, tween, channel);
        if ok {
            self.channels[channel].frame = at_frame.clamp(0.0, 1.0);
        }
        ok
    }

    /// `TweenAnim(Sequence, Time, Channel)`: blends to the first frame, then stops (AnimEnd).
    pub fn tween_anim(&mut self, name: &str, time: f32, channel: usize) -> bool {
        self.start(name, 0.0, time.max(1e-4), channel, false, true)
    }

    /// `StopAnimating`: freezes every channel at its current frame.
    pub fn stop_animating(&mut self) {
        for ch in &mut self.channels {
            ch.playing = false;
            ch.tween_from = None;
        }
    }

    /// `FreezeAnimAt(Time, Channel)`: normalized frame.
    pub fn freeze_anim_at(&mut self, time: f32, channel: usize) {
        let ch = self.channel_mut(channel);
        ch.frame = time.clamp(0.0, 1.0);
        ch.playing = false;
        ch.tween_from = None;
        self.dirty = true;
    }

    /// `SetAnimFrame(Time, Channel, UnitFlag)`.
    pub fn set_anim_frame(&mut self, time: f32, channel: usize, unit: FrameUnit) {
        let ch = self.channel_mut(channel);
        let n = ch.seq.as_ref().map_or(1.0, |(l, s)| l.set.frames(*s));
        ch.frame = match unit {
            FrameUnit::Normalized => time,
            FrameUnit::Frames => time / n,
        }
        .clamp(0.0, 1.0);
        self.dirty = true;
    }

    /// `IsAnimating(Channel)`: playing or tweening.
    pub fn is_animating(&self, channel: usize) -> bool {
        self.channels.get(channel).is_some_and(|c| c.playing)
    }

    /// `IsTweening(Channel)`.
    pub fn is_tweening(&self, channel: usize) -> bool {
        self.channels.get(channel).is_some_and(|c| c.tween_from.is_some())
    }

    /// `GetAnimParams(Channel)`: (sequence, normalized frame, normalized rate).
    pub fn get_anim_params(&self, channel: usize) -> Option<(String, f32, f32)> {
        let c = self.channels.get(channel)?;
        Some((c.sequence_name()?.to_string(), c.frame, if c.playing { c.rate } else { 0.0 }))
    }

    /// `AnimIsInGroup(Channel, GroupName)`.
    pub fn anim_is_in_group(&self, channel: usize, group: &str) -> bool {
        self.channels
            .get(channel)
            .and_then(|c| c.seq.as_ref())
            .is_some_and(|(l, s)| l.set.anim.sequences[*s].groups.iter().any(|g| g.eq_ignore_ascii_case(group)))
    }

    /// `EnableChannelNotify(Channel, Switch)`.
    pub fn enable_channel_notify(&mut self, channel: usize, on: bool) {
        self.channel_mut(channel).notify_enabled = on;
    }

    /// `AnimBlendParams(Stage, BlendAlpha, InTime, OutTime, BoneName, bGlobalPose)`.
    /// Returns false if the bone name is given but unknown.
    pub fn anim_blend_params(&mut self, channel: usize, alpha: f32, in_time: f32, out_time: f32, bone: Option<&str>, global_pose: bool) -> bool {
        let root = match bone {
            Some(b) if !b.is_empty() && !b.eq_ignore_ascii_case("None") => match self.skeleton.bone(b) {
                Some(i) => Some(i),
                None => return false,
            },
            _ => None,
        };
        let ch = self.channel_mut(channel);
        ch.blend_alpha = alpha.clamp(0.0, 1.0);
        ch.alpha = ch.blend_alpha;
        ch.target_alpha = ch.blend_alpha;
        ch.alpha_rate = 0.0;
        ch.blend_in = in_time.max(0.0);
        ch.blend_out = out_time.max(0.0);
        ch.root = root;
        ch.global_pose = global_pose;
        self.dirty = true;
        true
    }

    /// `AnimBlendToAlpha(Stage, TargetAlpha, TimeInterval)`.
    pub fn anim_blend_to_alpha(&mut self, channel: usize, target: f32, time: f32) {
        let ch = self.channel_mut(channel);
        ch.target_alpha = target.clamp(0.0, 1.0);
        if time <= 0.0 {
            ch.alpha = ch.target_alpha;
            ch.alpha_rate = 0.0;
        } else {
            ch.alpha_rate = (ch.target_alpha - ch.alpha).abs() / time;
        }
        self.dirty = true;
    }

    // ---- bone controllers -----------------------------------------------------------------

    /// `SetBoneRotation(BoneName, BoneTurn, Space, Alpha)`. Alpha 0 removes the controller.
    pub fn set_bone_rotation(&mut self, bone: &str, turn: Rotator, space: RotSpace, alpha: f32) -> bool {
        let Some(b) = self.skeleton.bone(bone) else { return false };
        if alpha <= 0.0 {
            self.rot_ctrl.remove(&b);
        } else {
            self.rot_ctrl.insert(b, BoneRot { rot: rotator_quat(turn), space, alpha: alpha.min(1.0) });
        }
        self.dirty = true;
        true
    }

    /// `SetBoneDirection(BoneName, BoneTurn, BoneTrans, Alpha)`: absolute mesh-space rotation
    /// plus a translation offset.
    pub fn set_bone_direction(&mut self, bone: &str, turn: Rotator, trans: Vec3, alpha: f32) -> bool {
        let ok = self.set_bone_rotation(bone, turn, RotSpace::Component, alpha);
        if ok {
            self.set_bone_location(bone, trans, alpha);
        }
        ok
    }

    /// `SetBoneLocation(BoneName, BoneTrans, Alpha)`: offset added to the local translation.
    pub fn set_bone_location(&mut self, bone: &str, trans: Vec3, alpha: f32) -> bool {
        let Some(b) = self.skeleton.bone(bone) else { return false };
        if alpha <= 0.0 || trans == Vec3::ZERO {
            self.loc_ctrl.remove(&b);
        } else {
            self.loc_ctrl.insert(b, BoneLoc { offset: trans, alpha: alpha.min(1.0) });
        }
        self.dirty = true;
        true
    }

    /// `SetBoneScale(Slot, BoneScale, BoneName)`. A scale of 1 or no bone clears the slot.
    pub fn set_bone_scale(&mut self, slot: i32, scale: f32, bone: Option<&str>) -> bool {
        let b = bone.and_then(|n| self.skeleton.bone(n));
        match b {
            Some(b) if (scale - 1.0).abs() > 1e-6 => {
                self.scale_slots.insert(slot, (b, scale));
            }
            _ => {
                self.scale_slots.remove(&slot);
            }
        }
        self.dirty = true;
        b.is_some() || bone.is_none()
    }

    // ---- root motion ----------------------------------------------------------------------

    /// `LockRootMotion(Lock)`: non-zero removes channel 0 root motion from the pose (the root
    /// stays at its first-frame position) and exposes it through the delta getters.
    pub fn lock_root_motion(&mut self, lock: i32) {
        self.root_lock = lock;
        self.root_prev = None;
        self.dirty = true;
    }

    /// `GetRootLocation`: current animated root location (actor space).
    pub fn get_root_location(&self) -> Vec3 {
        self.skeleton.mesh_xform.transform_point3(self.root_current.pos)
    }

    /// `GetRootRotation`: current animated root rotation (actor space).
    pub fn get_root_rotation(&self) -> Rotator {
        let m = Mat3::from_mat4(self.skeleton.mesh_xform) * Mat3::from_quat(self.root_current.rot);
        mat3_to_rotator(orthonormalize(m))
    }

    /// `GetRootLocationDelta`: root movement during the last tick (actor space).
    pub fn get_root_location_delta(&self) -> Vec3 {
        self.skeleton.mesh_xform.transform_vector3(self.root_delta_pos)
    }

    /// `GetRootRotationDelta`: root rotation during the last tick.
    pub fn get_root_rotation_delta(&self) -> Rotator {
        mat3_to_rotator(Mat3::from_quat(self.root_delta_rot))
    }

    // ---- attachments ----------------------------------------------------------------------

    /// `AttachToBone(Attachment, BoneName)` with the attachment's RelativeLocation/Rotation.
    pub fn attach_to_bone(&mut self, id: u64, bone: &str, rel_location: Vec3, rel_rotation: Rotator) -> bool {
        let Some((bone, socket)) = self.skeleton.attachment_point(bone) else { return false };
        self.attach_with_offset(id, bone, socket, rel_location, rel_rotation);
        true
    }

    /// Uses an authored socket from another mesh, mapped to the same bone name on this mesh.
    pub fn attach_to_socket_from(&mut self, id: u64, name: &str, source: &Skeleton, rel_location: Vec3, rel_rotation: Rotator) -> bool {
        let Some(socket) = source.socket(name) else { return false };
        let Some(bone) = self.skeleton.bone(&source.names[socket.bone]) else { return false };
        self.attach_with_offset(id, bone, socket.transform, rel_location, rel_rotation);
        true
    }

    fn attach_with_offset(&mut self, id: u64, bone: usize, socket: Mat4, rel_location: Vec3, rel_rotation: Rotator) {
        let relative = socket * Mat4::from_mat3_translation(rotator_mat3(rel_rotation), rel_location);
        let relative_input = Some((rel_location.to_array().map(f32::to_bits), rel_rotation));
        self.attachments.insert(id, Attached { transform: Attachment { bone, relative }, socket, relative_input });
    }

    /// Updates an existing attachment's relative transform (bone unchanged), without a bone-name
    /// lookup. Returns false if `id` is not attached.
    pub fn set_attachment_relative(&mut self, id: u64, rel_location: Vec3, rel_rotation: Rotator) -> bool {
        let Some(a) = self.attachments.get_mut(&id) else { return false };
        let input = Some((rel_location.to_array().map(f32::to_bits), rel_rotation));
        if a.relative_input != input {
            a.transform.relative = a.socket * Mat4::from_mat3_translation(rotator_mat3(rel_rotation), rel_location);
            a.relative_input = input;
        }
        true
    }

    /// Like [`Self::attach_to_bone`] with an arbitrary relative matrix (scale included).
    pub fn attach_with_matrix(&mut self, id: u64, bone: &str, relative: Mat4) -> bool {
        let Some((bone, socket)) = self.skeleton.attachment_point(bone) else { return false };
        self.attachments.insert(id, Attached { transform: Attachment { bone, relative: socket * relative }, socket, relative_input: None });
        true
    }

    /// `DetachFromBone(Attachment)`.
    pub fn detach_from_bone(&mut self, id: u64) -> bool {
        self.attachments.remove(&id).is_some()
    }

    pub fn attachments(&self) -> impl Iterator<Item = (&u64, &Attachment)> {
        self.attachments.iter().map(|(id, a)| (id, &a.transform))
    }

    /// Actor-space transform of an attachment.
    pub fn attachment_transform(&mut self, id: u64) -> Option<Mat4> {
        let a = self.attachments.get(&id)?.transform;
        Some(self.bone_actor_matrix(a.bone) * a.relative)
    }

    /// [`Self::attachment_transform`] of every attachment in `ids` that exists. When the pose is out
    /// of date only the bones those attachments hang from (and their ancestors) are computed, and
    /// the pose stays out of date: actors nobody draws never pay for a full one. The results are
    /// the same as from a full pose.
    pub fn attachment_transforms(&mut self, ids: &[u64]) -> Vec<(u64, Mat4)> {
        let mut out = Vec::new();
        self.attachment_transforms_into(ids, &mut out);
        out
    }

    /// Writes attachment transforms into a caller-owned buffer.
    pub fn attachment_transforms_into(&mut self, ids: &[u64], out: &mut Vec<(u64, Mat4)>) {
        out.clear();
        let matrices = if self.dirty && self.physics_pose.is_none() {
            self.evaluate_attachment_bones(ids);
            &self.partial_world
        } else {
            if self.dirty && ids.iter().any(|id| self.attachments.contains_key(id)) {
                self.evaluate();
            }
            &self.world
        };
        let x = self.skeleton.mesh_xform;
        out.extend(ids.iter().filter_map(|id| {
            let a = &self.attachments.get(id)?.transform;
            Some((*id, x * matrices[a.bone] * a.relative))
        }));
    }

    fn evaluate_attachment_bones(&mut self, ids: &[u64]) {
        let mut chain = std::mem::take(&mut self.partial_mask);
        let mut indices = std::mem::take(&mut self.partial_indices);
        chain.resize(self.skeleton.len(), false);
        for a in ids.iter().filter_map(|id| self.attachments.get(id)) {
            let mut b = a.transform.bone;
            while !std::mem::replace(&mut chain[b], true) {
                indices.push(b);
                if b == 0 { break; }
                b = self.skeleton.parents[b];
            }
        }
        if !indices.is_empty() {
            let (mut pose, mut world) = (std::mem::take(&mut self.partial_pose), std::mem::take(&mut self.partial_world));
            indices.sort_unstable();
            self.animate(Bones::Only { mask: &chain, indices: &indices }, &mut pose, &mut world);
            (self.partial_pose, self.partial_world) = (pose, world);
        }
        for b in indices.drain(..) {
            chain[b] = false;
        }
        self.partial_mask = chain;
        self.partial_indices = indices;
    }

    // ---- pose queries ---------------------------------------------------------------------

    /// Mesh-space bone matrices of the current pose.
    pub fn bone_matrices(&mut self) -> &[Mat4] {
        if self.dirty {
            self.evaluate();
        }
        &self.world
    }

    /// Mesh-space bone matrices of the animated pose without `SetBoneScale` slots (and without
    /// a physics pose): what a ragdoll is built from, so bones hidden by dismemberment (scale
    /// 0) still give it proper, invertible body frames.
    pub fn unscaled_bone_matrices(&mut self) -> Vec<Mat4> {
        if self.scale_slots.is_empty() && self.physics_pose.is_none() {
            return self.bone_matrices().to_vec();
        }
        let slots = std::mem::take(&mut self.scale_slots);
        let phys = self.physics_pose.take();
        self.evaluate();
        let out = self.world.clone();
        self.scale_slots = slots;
        self.physics_pose = phys;
        self.dirty = true;
        out
    }

    /// Local (parent-relative) bone transforms of the current pose.
    pub fn local_pose(&mut self) -> &[BoneTransform] {
        if self.dirty {
            self.evaluate();
        }
        &self.locals
    }

    pub fn bone_actor_matrix(&mut self, bone: usize) -> Mat4 {
        let x = self.skeleton.mesh_xform;
        x * self.bone_matrices()[bone]
    }

    /// `GetBoneCoords(BoneName)` in actor space (multiply by the actor's world transform).
    pub fn get_bone_coords(&mut self, bone: &str) -> Option<Coords> {
        let b = self.skeleton.bone(bone)?;
        Some(Coords::from_mat(self.bone_actor_matrix(b)))
    }

    /// `GetBoneRotation(BoneName, Space)`: Space 0 = actor space, 1 = parent-local.
    pub fn get_bone_rotation(&mut self, bone: &str, space: i32) -> Option<Rotator> {
        let b = self.skeleton.bone(bone)?;
        let m = if space == 0 { Mat3::from_mat4(self.bone_actor_matrix(b)) } else { Mat3::from_quat(self.local_pose()[b].rot) };
        Some(mat3_to_rotator(orthonormalize(m)))
    }

    // ---- time -----------------------------------------------------------------------------

    /// Advances all channels by `dt` seconds, emitting events, and updates the pose.
    pub fn tick(&mut self, dt: f32, sink: &mut dyn AnimEventSink) {
        let root_before = match self.cached_root() {
            Some(r) => r,
            None => self.channel0_root(),
        };
        let mut wrapped = None;
        let mut changed = false;
        for c in 0..self.channels.len() {
            let ch = &self.channels[c];
            let before = (ch.frame, ch.alpha, ch.tween_t, ch.tween_from.is_some(), ch.seq.as_ref().map(|(l, s)| (Arc::as_ptr(l), *s)));
            let w = advance_channel(&mut self.channels[c], c, dt, sink);
            let ch = &self.channels[c];
            let after = (ch.frame, ch.alpha, ch.tween_t, ch.tween_from.is_some(), ch.seq.as_ref().map(|(l, s)| (Arc::as_ptr(l), *s)));
            changed |= before != after;
            if c == 0 {
                wrapped = w;
            }
        }
        // Root motion (channel 0) bookkeeping.
        let root_after = self.channel0_root();
        self.store_root(root_after);
        // `GetRootLocation/Rotation` read this without evaluating the pose.
        if let Some(r) = root_after {
            self.root_current = r;
        }
        self.root_delta_pos = Vec3::ZERO;
        self.root_delta_rot = Quat::IDENTITY;
        if let (Some(a), Some(b)) = (root_before, root_after) {
            match wrapped {
                Some((end, start)) => {
                    self.root_delta_pos = (end.pos - a.pos) + (b.pos - start.pos);
                    self.root_delta_rot = (b.rot * start.rot.inverse()) * (end.rot * a.rot.inverse());
                }
                None => {
                    self.root_delta_pos = b.pos - a.pos;
                    self.root_delta_rot = b.rot * a.rot.inverse();
                }
            }
        }
        // The pose is evaluated lazily (bone queries, rig posing), so idle or unseen actors cost
        // only the channel bookkeeping above. A pose whose channels did not move keeps its
        // matrices (every other mutator marks the pose dirty itself).
        if changed {
            self.dirty = true;
        }
    }

    /// What channel 0's root sample depends on: (set, sequence, frame bits, looping).
    fn cached_root(&self) -> Option<Option<BoneTransform>> {
        let ((cl, cs, cf, clp), r) = self.root_cache.as_ref()?;
        let ch = self.channels.first()?;
        let (l, s) = ch.seq.as_ref()?;
        (Arc::ptr_eq(cl, l) && (*cs, *cf, *clp) == (*s, ch.frame.to_bits(), ch.looping)).then_some(*r)
    }

    /// Records channel 0's current root sample (reusing the cached `Arc` when the set is the same).
    fn store_root(&mut self, root: Option<BoneTransform>) {
        let Some((l, s, f, lp)) = self.channels.first().and_then(|ch| ch.seq.as_ref().map(|(l, s)| (l, *s, ch.frame.to_bits(), ch.looping))) else {
            self.root_cache = None;
            return;
        };
        match &mut self.root_cache {
            Some(((cl, cs, cf, clp), r)) if Arc::ptr_eq(cl, l) => {
                (*cs, *cf, *clp, *r) = (s, f, lp, root);
            }
            c => *c = Some(((l.clone(), s, f, lp), root)),
        }
    }

    /// Unlocked channel 0 root transform at the current frame.
    fn channel0_root(&self) -> Option<BoneTransform> {
        let ch = self.channels.first()?;
        let (l, s) = ch.seq.as_ref()?;
        l.sample_root(*s, ch.frame, ch.looping)
    }

    /// The animated pose of `bones` into `pose` (parent-relative) and `world` (mesh space); entries
    /// of other bones are left meaningless. Physics poses are not applied here.
    fn animate(&mut self, bones: Bones, pose: &mut Vec<BoneTransform>, world: &mut Vec<Mat4>) {
        let skel = self.skeleton.clone();
        let n = skel.len();
        pose.resize(n, BoneTransform::IDENTITY);
        match bones {
            Bones::All => pose.copy_from_slice(&skel.ref_pose),
            Bones::Only { indices, .. } => {
                for &b in indices { pose[b] = skel.ref_pose[b]; }
            }
        }
        let mut sampled: Vec<Option<BoneTransform>> = std::mem::take(&mut self.scratch_sampled);
        for (c, ch) in self.channels.iter().enumerate() {
            let weight = if c == 0 { 1.0 } else { ch.alpha };
            if weight <= 0.0 {
                continue;
            }
            if !self.sample_channel_into(ch, bones, &mut sampled) {
                continue;
            }
            for b in bones.indices(n) {
                let Some(s) = sampled[b] else { continue };
                if c > 0 {
                    if let Some(r) = ch.root {
                        if !skel.in_subtree(b, r) {
                            continue;
                        }
                    }
                }
                pose[b] = if weight >= 1.0 { s } else { BoneTransform::lerp(pose[b], s, weight) };
            }
        }
        // Root motion lock: pin the root to the sequence's first frame.
        if let Some(r) = self.cached_root().unwrap_or_else(|| self.channel0_root()) {
            self.root_current = r;
        } else {
            self.root_current = if n > 0 && !bones.contains(0) {
                skel.ref_pose[0]
            } else {
                pose.first().copied().unwrap_or(BoneTransform::IDENTITY)
            };
        }
        if self.root_lock != 0 && n > 0 {
            if let Some((l, s)) = self.channels.first().and_then(|c| c.seq.clone()) {
                let mut first = vec![None; n];
                l.sample_bones(s, 0.0, false, bones, &mut first);
                if let Some(f) = first[0] {
                    pose[0].pos = f.pos;
                    pose[0].rot = f.rot;
                }
            }
        }
        self.scratch_sampled = sampled;
        // Bone controllers, in bone order so parents are final before children.
        if !self.loc_ctrl.is_empty() || !self.rot_ctrl.is_empty() {
            let mut world_rot = vec![Quat::IDENTITY; n];
            for b in bones.indices(n) {
                if let Some(l) = self.loc_ctrl.get(&b) {
                    pose[b].pos += l.offset * l.alpha;
                }
                let parent_rot = if b == 0 || skel.parents[b] == b { Quat::IDENTITY } else { world_rot[skel.parents[b]] };
                if let Some(c) = self.rot_ctrl.get(&b) {
                    let target = match c.space {
                        RotSpace::Local => pose[b].rot * c.rot,
                        RotSpace::Replace => c.rot,
                        RotSpace::Component => parent_rot.inverse() * c.rot,
                    };
                    pose[b].rot = BoneTransform::lerp(pose[b], BoneTransform { rot: target, pos: pose[b].pos }, c.alpha).rot;
                }
                world_rot[b] = parent_rot * pose[b].rot;
            }
        }
        // Mesh-space matrices with bone scales.
        let scale = self.bone_scales();
        world.resize(n, Mat4::IDENTITY);
        for b in bones.indices(n) {
            let local = match scale.get(b) {
                Some(s) if *s != 1.0 => pose[b].mat() * Mat4::from_scale(Vec3::splat(*s)),
                _ => pose[b].mat(),
            };
            // A forward parent has no computed matrix in this evaluation.
            world[b] = if b == 0 || skel.parents[b] >= b { local } else { world[skel.parents[b]] * local };
        }
    }

    /// `SetBoneScale` factors by bone; empty when no slot is set.
    fn bone_scales(&self) -> Vec<f32> {
        let mut scale = vec![1.0f32; if self.scale_slots.is_empty() { 0 } else { self.skeleton.len() }];
        for (b, s) in self.scale_slots.values() {
            scale[*b] *= *s;
        }
        scale
    }

    /// Whether the next pose query has to recompute the pose.
    pub fn pose_is_stale(&self) -> bool {
        self.dirty
    }

    /// Recomputes local and mesh-space bone transforms.
    pub fn evaluate(&mut self) {
        let skel = self.skeleton.clone();
        let n = skel.len();
        // Reuse the previous pose's buffers (this runs for every posed actor every frame).
        let mut pose = std::mem::take(&mut self.locals);
        let mut world = std::mem::take(&mut self.world);
        self.animate(Bones::All, &mut pose, &mut world);
        let scale = self.bone_scales();
        self.locals = pose;
        self.world = world;
        if let Some(p) = &self.physics_pose {
            if p.len() == n {
                self.world = p.clone();
                for b in 0..n {
                    let pm = if b == 0 || skel.parents[b] == b { Mat4::IDENTITY } else { self.world[skel.parents[b]] };
                    let (_, r, t) = (pm.inverse() * self.world[b]).to_scale_rotation_translation();
                    self.locals[b] = BoneTransform { rot: r, pos: t };
                }
                // `SetBoneScale` applies to ragdolls too (UE2 scales the bone after physics
                // posed it): a dismembered corpse hides the severed limb (scale 0) and keeps a
                // stump (0.2). The scaled bone keeps its origin; it and its subtree shrink
                // towards it. Without scale slots the physics pose is used untouched.
                if scale.iter().any(|s| (*s - 1.0).abs() > 1e-6) {
                    let mut out: Vec<Mat4> = Vec::with_capacity(n);
                    for b in 0..n {
                        let s = Mat4::from_scale(Vec3::splat(scale[b]));
                        let m = if b == 0 || skel.parents[b] == b {
                            p[b] * s
                        } else {
                            let pb = skel.parents[b];
                            out[pb] * (p[pb].inverse() * p[b]) * s
                        };
                        out.push(m);
                    }
                    self.world = out;
                }
            }
        }
        self.dirty = false;
    }

    /// Drives the pose from physics: mesh-space bone matrices (None returns to animation).
    pub fn set_physics_pose(&mut self, pose: Option<Vec<Mat4>>) {
        self.physics_pose = pose;
        self.dirty = true;
    }

    pub fn has_physics_pose(&self) -> bool {
        self.physics_pose.is_some()
    }
}

fn orthonormalize(m: Mat3) -> Mat3 {
    let x = m.x_axis.normalize_or_zero();
    let y = (m.y_axis - x * x.dot(m.y_axis)).normalize_or_zero();
    let z = x.cross(y);
    // Keep the handedness of the input.
    let z = if z.dot(m.z_axis) < 0.0 { -z } else { z };
    Mat3::from_cols(x, y, z)
}

/// Advances one channel. Returns (root at end, root at start) when channel 0 wrapped a loop.
fn advance_channel(ch: &mut Channel, c: usize, dt: f32, sink: &mut dyn AnimEventSink) -> Option<(BoneTransform, BoneTransform)> {
    // Alpha ramps.
    if ch.alpha_rate > 0.0 {
        let step = ch.alpha_rate * dt;
        if ch.alpha < ch.target_alpha {
            ch.alpha = (ch.alpha + step).min(ch.target_alpha);
        } else {
            ch.alpha = (ch.alpha - step).max(ch.target_alpha);
        }
        if (ch.alpha - ch.target_alpha).abs() < 1e-6 {
            ch.alpha_rate = 0.0;
        }
    }
    if !ch.playing {
        return None;
    }
    let (l, s) = ch.seq.clone()?;
    // Tween: a short crossfade from the previous pose. TweenAnim holds the target frame and
    // ends when the blend is done; PlayAnim/LoopAnim play the new sequence during the blend
    // (UE2 skeletal blending), so the tween is not a start delay.
    if ch.tween_from.is_some() {
        ch.tween_t += dt;
        if ch.tween_only {
            if ch.tween_t < ch.tween_dur {
                return None;
            }
            ch.tween_from = None;
            ch.playing = false;
            sink.event(AnimEvent::AnimEnd { channel: c });
            return None;
        }
        if ch.tween_t >= ch.tween_dur {
            ch.tween_from = None;
        }
    }
    let notifies_from_start = ch.frame == 0.0;
    let prev = if notifies_from_start { -1.0 } else { ch.frame };
    let mut frame = ch.frame + ch.rate * dt;
    let end = ch.end_frame();
    let mut wrapped = None;
    if ch.looping {
        if frame >= 1.0 {
            fire_notifies(ch, c, &l, s, prev, 1.0, sink);
            sink.event(AnimEvent::AnimEnd { channel: c });
            if c == 0 {
                if let (Some(e), Some(st)) = (l.sample_root(s, 1.0 - 1e-6, true), l.sample_root(s, 0.0, true)) {
                    wrapped = Some((e, st));
                }
            }
            frame = frame.rem_euclid(1.0);
            fire_notifies(ch, c, &l, s, -1.0, frame, sink);
        } else {
            fire_notifies(ch, c, &l, s, prev, frame, sink);
        }
        ch.frame = frame;
    } else if frame >= end {
        ch.frame = end;
        fire_notifies(ch, c, &l, s, prev, 1.0, sink);
        ch.playing = false;
        sink.event(AnimEvent::AnimEnd { channel: c });
        if c > 0 && ch.blend_out > 0.0 {
            ch.target_alpha = 0.0;
            ch.alpha_rate = ch.alpha / ch.blend_out;
        }
    } else {
        fire_notifies(ch, c, &l, s, prev, frame, sink);
        ch.frame = frame;
    }
    wrapped
}

/// Fires notifies with time in (from, to].
fn fire_notifies(ch: &Channel, c: usize, l: &Linked, s: usize, from: f32, to: f32, sink: &mut dyn AnimEventSink) {
    if !ch.notify_enabled {
        return;
    }
    let Some(list) = l.set.notifies.get(s) else { return };
    for n in list {
        if n.time > from && n.time <= to {
            sink.event(AnimEvent::Notify { channel: c, sequence: l.set.anim.sequences[s].name.clone(), notify: n.clone() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::NotifyKind;
    use upkg::Properties;
    use upkg::skeletal::{AnalogTrack, AnimBone, AnimSeq, MotionChunk};

    /// Three-bone chain: root -> spine -> arm, each 10 units along X.
    fn skel() -> Arc<Skeleton> {
        let p = |x| BoneTransform { rot: Quat::IDENTITY, pos: Vec3::new(x, 0.0, 0.0) };
        Arc::new(Skeleton::new(vec!["root".into(), "spine".into(), "arm".into()], vec![0, 0, 1], vec![p(0.0), p(10.0), p(10.0)], Mat4::IDENTITY))
    }

    fn track(rots: Vec<[f32; 4]>, pos: Vec<[f32; 3]>, times: Vec<f32>) -> AnalogTrack {
        AnalogTrack { flags: 0, rotations: rots, positions: pos, times }
    }

    /// Stored quaternion for a true rotation (non-root bones store the conjugate).
    fn stored(bone: usize, q: Quat) -> [f32; 4] {
        let q = if bone == 0 { q } else { q.conjugate() };
        [q.x, q.y, q.z, q.w]
    }

    /// Sequence "bend": arm rotates 0 -> 90 degrees about Z over 10 frames at 10 fps, root moves
    /// 0 -> 100 along X. Sequence "still": all identity. Notify at 0.5 in "bend".
    fn set() -> Arc<AnimSet> {
        let q0 = Quat::IDENTITY;
        let q90 = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let bend = MotionChunk {
            root_speed: [0.0; 3],
            track_time: 10.0,
            start_bone: 0,
            flags: 0,
            bone_indices: vec![],
            tracks: vec![
                track(vec![stored(0, q0), stored(0, q0)], vec![[0.0; 3], [100.0, 0.0, 0.0]], vec![0.0, 10.0]),
                track(vec![stored(1, q0)], vec![[10.0, 0.0, 0.0]], vec![0.0]),
                track(vec![stored(2, q0), stored(2, q90)], vec![[10.0, 0.0, 0.0]], vec![0.0, 10.0]),
            ],
            root_track: AnalogTrack::default(),
        };
        let still = MotionChunk { track_time: 10.0, ..bend.clone() };
        let still = MotionChunk {
            tracks: vec![
                track(vec![stored(0, q0)], vec![[0.0; 3]], vec![0.0]),
                track(vec![stored(1, q0)], vec![[10.0, 0.0, 0.0]], vec![0.0]),
                track(vec![stored(2, q0)], vec![[10.0, 0.0, 0.0]], vec![0.0]),
            ],
            ..still
        };
        let seq = |name: &str| AnimSeq { extra: 0.0, name: name.into(), groups: vec!["G".into()], start_frame: 0, num_frames: 10, notifies: vec![], rate: 10.0 };
        let anim = MeshAnimation {
            name: "test".into(),
            version: 0,
            bones: ["root", "spine", "arm"].iter().map(|n| AnimBone { name: n.to_string(), flags: 0, parent: 0 }).collect(),
            moves: vec![bend, still],
            sequences: vec![seq("bend"), seq("still")],
            props: Properties::default(),
        };
        let notifies = vec![vec![Notify { time: 0.5, kind: NotifyKind::Script { notify_name: "Half".into() } }], vec![]];
        Arc::new(AnimSet::new(Arc::new(anim), notifies))
    }

    fn inst() -> AnimInstance {
        let mut i = AnimInstance::new(skel());
        i.link_skel_anim(set());
        i
    }

    fn arm_angle(i: &mut AnimInstance) -> f32 {
        let q = i.local_pose()[2].rot;
        let (axis, angle) = q.to_axis_angle();
        angle.to_degrees() * axis.z.signum()
    }

    #[test]
    fn animated_attachment_subsets_match_full_pose_across_ticks() {
        let (mut partial, mut full) = (inst(), inst());
        for actor in [&mut partial, &mut full] {
            actor.attach_to_bone(1, "root", Vec3::ZERO, [0; 3]);
            actor.attach_to_bone(2, "arm", Vec3::Y, [0; 3]);
            actor.play_anim("bend", 1.0, 0.2, 0);
        }
        for ids in [&[2, 1, 2][..], &[1], &[2]] {
            partial.tick(0.15, &mut NoEvents);
            full.tick(0.15, &mut NoEvents);
            let expected: Vec<_> = ids.iter().map(|&id| (id, full.attachment_transform(id).unwrap())).collect();
            assert_eq!(partial.attachment_transforms(ids), expected);
        }
    }

    #[test]
    fn rotator_round_trip() {
        for r in [[0, 0, 0], [1000, 2000, 3000], [-8000, 16384, -12000], [4000, -30000, 20000]] {
            let back = mat3_to_rotator(rotator_mat3(r));
            for k in 0..3 {
                assert!((back[k] - r[k]).abs() <= 2, "{r:?} -> {back:?}");
            }
        }
        // Yaw 90 turns X into Y.
        let m = rotator_mat3([0, 16384, 0]);
        assert!((m.x_axis - Vec3::Y).length() < 1e-5);
    }

    #[test]
    fn play_advances_and_ends_once_with_notify() {
        let mut i = inst();
        assert!(i.has_anim("BEND"));
        assert!(!i.has_anim("nope"));
        assert!(i.play_anim("bend", 1.0, 0.0, 0));
        let mut ev = Vec::new();
        // 10 frames at 10 fps: normalized rate 1/s; ends at 0.9.
        i.tick(0.45, &mut ev);
        assert!((arm_angle(&mut i) - 40.5).abs() < 0.5, "angle {}", arm_angle(&mut i));
        assert!(ev.is_empty());
        i.tick(0.1, &mut ev);
        assert!(matches!(&ev[..], [AnimEvent::Notify { channel: 0, notify, .. }] if notify.time == 0.5));
        ev.clear();
        i.tick(1.0, &mut ev);
        assert_eq!(ev.iter().filter(|e| matches!(e, AnimEvent::AnimEnd { channel: 0 })).count(), 1);
        assert!(!i.is_animating(0));
        let (name, frame, rate) = i.get_anim_params(0).unwrap();
        assert_eq!(name, "bend");
        assert!((frame - 0.9).abs() < 1e-6 && rate == 0.0);
        ev.clear();
        i.tick(1.0, &mut ev);
        assert!(ev.is_empty(), "no events after the end");
        assert!(i.anim_is_in_group(0, "g"));
    }

    #[test]
    fn looping_fires_end_and_notifies_every_loop() {
        let mut i = inst();
        i.loop_anim("bend", 2.0, 0.0, 0);
        let mut ev = Vec::new();
        for _ in 0..30 {
            i.tick(0.05, &mut ev);
        }
        // 1.5 s at rate 2 = 3 loops.
        let ends = ev.iter().filter(|e| matches!(e, AnimEvent::AnimEnd { .. })).count();
        let notes = ev.iter().filter(|e| matches!(e, AnimEvent::Notify { .. })).count();
        assert_eq!(ends, 3);
        assert_eq!(notes, 3);
        assert!(i.is_animating(0));
        // LoopAnim again on the same sequence keeps the frame.
        let f = i.get_anim_params(0).unwrap().1;
        i.loop_anim("bend", 1.0, 0.0, 0);
        assert_eq!(i.get_anim_params(0).unwrap().1, f);
        i.enable_channel_notify(0, false);
        ev.clear();
        for _ in 0..20 {
            i.tick(0.05, &mut ev);
        }
        assert!(!ev.iter().any(|e| matches!(e, AnimEvent::Notify { .. })));
    }

    #[test]
    fn freeze_and_set_frame() {
        let mut i = inst();
        i.play_anim("bend", 1.0, 0.0, 0);
        i.freeze_anim_at(0.5, 0);
        assert!(!i.is_animating(0));
        assert!((arm_angle(&mut i) - 45.0).abs() < 0.5);
        i.set_anim_frame(2.5, 0, FrameUnit::Frames);
        assert!((arm_angle(&mut i) - 22.5).abs() < 0.5);
        i.stop_animating();
        i.tick(1.0, &mut NoEvents);
        assert!((arm_angle(&mut i) - 22.5).abs() < 0.5);
    }

    #[test]
    fn tween_blends_from_previous_pose() {
        let mut i = inst();
        i.play_anim("bend", 1.0, 0.0, 0);
        i.freeze_anim_at(0.9, 0); // arm at 81 degrees
        i.tick(0.0, &mut NoEvents);
        assert!((arm_angle(&mut i) - 81.0).abs() < 0.5);
        let mut ev = Vec::new();
        assert!(i.tween_anim("still", 1.0, 0));
        assert!(i.is_tweening(0) && i.is_animating(0));
        i.tick(0.5, &mut ev);
        assert!((arm_angle(&mut i) - 40.5).abs() < 0.6, "half-way {}", arm_angle(&mut i));
        i.tick(0.6, &mut ev);
        assert!(arm_angle(&mut i).abs() < 0.5);
        assert!(matches!(&ev[..], [AnimEvent::AnimEnd { channel: 0 }]));
        assert!(!i.is_animating(0) && !i.is_tweening(0));
        // PlayAnim with a tween crossfades while the new sequence already plays.
        i.freeze_anim_at(0.9, 0);
        i.play_anim("bend", 1.0, 0.2, 0);
        i.tick(0.1, &mut NoEvents);
        assert!(i.is_tweening(0));
        assert!(i.channels[0].frame > 0.0, "tween must not delay playback");
        i.tick(0.15, &mut NoEvents);
        assert!(!i.is_tweening(0) && i.is_animating(0));
    }

    #[test]
    fn blend_channel_respects_root_and_alpha() {
        let mut i = inst();
        i.loop_anim("still", 1.0, 0.0, 0);
        assert!(!i.anim_blend_params(1, 0.5, 0.0, 0.0, Some("missing"), false));
        assert!(i.anim_blend_params(1, 0.5, 0.0, 0.0, Some("arm"), false));
        i.play_anim("bend", 1.0, 0.0, 1);
        i.freeze_anim_at(0.9, 1); // channel 1 wants 81 degrees and root at x=90
        i.tick(0.0, &mut NoEvents);
        assert!((arm_angle(&mut i) - 40.5).abs() < 0.6, "alpha 0.5 -> {}", arm_angle(&mut i));
        // Root is outside the blend subtree: still at 0.
        assert!(i.local_pose()[0].pos.length() < 1e-4);
        i.anim_blend_to_alpha(1, 1.0, 1.0);
        i.tick(0.5, &mut NoEvents);
        assert!((i.channels[1].alpha - 0.75).abs() < 1e-5, "ramping {}", i.channels[1].alpha);
        i.tick(0.5, &mut NoEvents);
        assert!((arm_angle(&mut i) - 81.0).abs() < 0.6);
        // Whole-skeleton blend moves the root too.
        i.anim_blend_params(1, 1.0, 0.0, 0.0, None, false);
        i.tick(0.0, &mut NoEvents);
        assert!((i.local_pose()[0].pos.x - 90.0).abs() < 1e-3);
    }

    #[test]
    fn blend_in_and_out() {
        let mut i = inst();
        i.anim_blend_params(1, 1.0, 0.2, 0.4, Some("spine"), false);
        i.play_anim("bend", 1.0, 0.0, 1);
        assert_eq!(i.channels[1].alpha, 0.0);
        i.tick(0.1, &mut NoEvents);
        assert!((i.channels[1].alpha - 0.5).abs() < 1e-5);
        i.tick(0.1, &mut NoEvents);
        assert!((i.channels[1].alpha - 1.0).abs() < 1e-5);
        i.tick(0.8, &mut NoEvents); // reaches the end (0.9)
        assert!(!i.is_animating(1));
        i.tick(0.2, &mut NoEvents);
        assert!((i.channels[1].alpha - 0.5).abs() < 0.05, "fading out {}", i.channels[1].alpha);
    }

    #[test]
    fn bone_controllers() {
        let mut i = inst();
        assert!(i.set_bone_rotation("arm", [0, 16384, 0], RotSpace::Replace, 1.0));
        assert!((arm_angle(&mut i) - 90.0).abs() < 0.1);
        i.set_bone_rotation("arm", [0, 16384, 0], RotSpace::Replace, 0.5);
        assert!((arm_angle(&mut i) - 45.0).abs() < 0.1);
        i.set_bone_rotation("arm", [0, 0, 0], RotSpace::Replace, 0.0);
        assert!(arm_angle(&mut i).abs() < 0.1);
        // Component space: spine turned 90, arm forced to world yaw 0 => local -90.
        i.set_bone_rotation("spine", [0, 16384, 0], RotSpace::Replace, 1.0);
        i.set_bone_direction("arm", [0, 0, 0], Vec3::ZERO, 1.0);
        assert!((arm_angle(&mut i) + 90.0).abs() < 0.1);
        let r = i.get_bone_rotation("arm", 0).unwrap();
        assert!(r[1].abs() < 3, "actor-space yaw {r:?}");
        // Location offset and scale.
        i.set_bone_location("arm", Vec3::new(0.0, 0.0, 5.0), 1.0);
        let c = i.get_bone_coords("arm").unwrap();
        assert!((c.origin.z - 5.0).abs() < 1e-4);
        i.set_bone_scale(0, 2.0, Some("arm"));
        let c = i.get_bone_coords("arm").unwrap();
        assert!((c.x_axis.length() - 2.0).abs() < 1e-4);
        i.set_bone_scale(0, 1.0, None);
        let c = i.get_bone_coords("arm").unwrap();
        assert!((c.x_axis.length() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn bone_scale_applies_to_physics_pose() {
        // A ragdoll drives the pose; a limb severed with SetBoneScale(.., 0) must still vanish
        // (it used to stay visible: the physics matrices replaced the scaled ones).
        let mut i = inst();
        let n = i.skeleton.len();
        let arm = i.skeleton.bone("arm").unwrap();
        let phys: Vec<Mat4> = i.bone_matrices().iter().map(|m| Mat4::from_translation(Vec3::new(0.0, 0.0, 30.0)) * *m).collect();
        i.set_physics_pose(Some(phys.clone()));
        assert!((i.bone_matrices()[arm].x_axis.length() - 1.0).abs() < 1e-4);
        i.set_bone_scale(3, 0.0, Some("arm"));
        let m = i.bone_matrices()[arm];
        assert!(m.x_axis.length() < 1e-6 && m.y_axis.length() < 1e-6, "severed bone collapses");
        assert!((m.w_axis - phys[arm].w_axis).length() < 1e-3, "it keeps its physics origin");
        // Children of the scaled bone collapse onto it as well.
        for b in 0..n {
            if b != arm && i.skeleton.in_subtree(b, arm) {
                assert!(i.bone_matrices()[b].x_axis.length() < 1e-6);
            }
        }
        // The ragdoll is built from the unscaled pose.
        assert!(i.unscaled_bone_matrices().iter().all(|m| (m.x_axis.length() - 1.0).abs() < 1e-4));
        assert!(i.bone_matrices()[arm].x_axis.length() < 1e-6, "scale still applied afterwards");
    }

    #[test]
    fn root_motion_lock_and_delta_across_loop() {
        let mut i = inst();
        i.lock_root_motion(1);
        i.loop_anim("bend", 1.0, 0.0, 0);
        i.tick(0.5, &mut NoEvents);
        assert!(i.local_pose()[0].pos.length() < 1e-4, "root pinned");
        assert!((i.get_root_location().x - 50.0).abs() < 1e-3);
        i.tick(0.3, &mut NoEvents);
        assert!((i.get_root_location_delta().x - 30.0).abs() < 1e-3);
        // Wrap: 0.8 -> 1.1. The track goes 80 -> (100 at the loop point) then 0 -> 10.
        i.tick(0.3, &mut NoEvents);
        let d = i.get_root_location_delta().x;
        assert!((d - 30.0).abs() < 0.01, "delta across wrap {d}");
        i.lock_root_motion(0);
        i.tick(0.0, &mut NoEvents);
        assert!((i.local_pose()[0].pos.x - 10.0).abs() < 1e-3);
    }

    #[test]
    fn attachments_follow_bones() {
        let mut i = inst();
        assert!(i.attach_to_bone(7, "arm", Vec3::new(1.0, 0.0, 0.0), [0, 0, 0]));
        assert!(!i.attach_to_bone(8, "nope", Vec3::ZERO, [0, 0, 0]));
        let m = i.attachment_transform(7).unwrap();
        assert!((m.w_axis.truncate() - Vec3::new(21.0, 0.0, 0.0)).length() < 1e-4);
        i.set_bone_rotation("arm", [0, 16384, 0], RotSpace::Replace, 1.0);
        let m = i.attachment_transform(7).unwrap();
        assert!((m.w_axis.truncate() - Vec3::new(20.0, 1.0, 0.0)).length() < 1e-4);
        assert!(i.detach_from_bone(7));
        assert!(i.attachment_transform(7).is_none());
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    /// root - spine - (neck - head, arm - hand), with bent bones so every matrix differs.
    fn instance() -> AnimInstance {
        let names = ["root", "spine", "neck", "head", "arm", "hand"].map(String::from).to_vec();
        let pose = (0..6).map(|i| BoneTransform { rot: Quat::from_rotation_z(0.1 * i as f32) * Quat::from_rotation_x(0.05), pos: Vec3::new(i as f32, 2.0, -1.0) }).collect();
        let mut a = AnimInstance::new(Arc::new(Skeleton::new(names, vec![0, 0, 1, 2, 1, 4], pose, Mat4::from_translation(Vec3::new(0.0, 0.0, -40.0)))));
        assert!(a.attach_to_bone(1, "head", Vec3::new(1.0, 0.0, 0.0), [0, 100, 0]));
        assert!(a.attach_to_bone(2, "hand", Vec3::new(0.0, 3.0, 0.0), [500, 0, 0]));
        a
    }

    fn pose_it(a: &mut AnimInstance) {
        assert!(a.set_bone_rotation("spine", [0, 3000, 0], RotSpace::Local, 1.0));
        assert!(a.set_bone_rotation("hand", [1000, 0, 2000], RotSpace::Component, 0.5));
        assert!(a.set_bone_location("neck", Vec3::new(0.0, 0.0, 4.0), 1.0));
        assert!(a.set_bone_scale(0, 0.5, Some("arm")));
    }

    #[test]
    fn attachment_updates_replace_custom_matrices_and_clear_reused_output() {
        let mut anim = instance();
        let relative = Mat4::from_scale(Vec3::splat(2.0));
        assert!(anim.attach_with_matrix(1, "head", relative));
        assert_eq!(anim.attachments().find(|(id, _)| **id == 1).unwrap().1.relative, relative);
        assert!(anim.set_attachment_relative(1, Vec3::ZERO, [0; 3]));

        let mut out = vec![(99, Mat4::ZERO)];
        anim.attachment_transforms_into(&[2, 99, 1], &mut out);
        assert_eq!(
            out,
            [2, 1].map(|id| (id, anim.attachment_transform(id).unwrap())),
        );
        assert_eq!(anim.attachments().find(|(id, _)| **id == 1).unwrap().1.relative, Mat4::IDENTITY);
    }

    #[test]
    fn named_socket_keeps_its_bone_local_offset_when_script_moves_the_attachment() {
        let mut anim = instance();
        let socket = Mat4::from_translation(Vec3::new(4.0, 1.0, 2.0)) * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_2);
        Arc::make_mut(&mut anim.skeleton).sockets.push(Socket { name: "Badge".into(), bone: 1, transform: socket });
        assert!(anim.attach_to_bone(3, "bAdGe", Vec3::ZERO, [0; 3]));
        assert!(anim.attachment_transform(3).unwrap().abs_diff_eq(anim.bone_actor_matrix(1) * socket, 1e-5));

        pose_it(&mut anim);
        let offset = Vec3::X * 2.0;
        assert!(anim.set_attachment_relative(3, offset, [0; 3]));
        let partial = anim.attachment_transforms(&[3])[0].1;
        let expected = anim.bone_actor_matrix(1) * socket * Mat4::from_translation(offset);
        assert!(partial.abs_diff_eq(expected, 1e-5));
    }

    #[test]
    fn partial_pose_gives_the_full_pose_result_and_leaves_the_pose_stale() {
        let (mut partial, mut full) = (instance(), instance());
        pose_it(&mut partial);
        pose_it(&mut full);
        let got = partial.attachment_transforms(&[1, 2, 99]);
        assert!(partial.dirty, "the full pose must still be computed on demand");
        let want: Vec<(u64, Mat4)> = [1, 2].iter().map(|&id| (id, full.attachment_transform(id).unwrap())).collect();
        assert_eq!(got, want);
        // Asked again once the pose is current: the same matrices.
        partial.bone_matrices();
        assert_eq!(partial.attachment_transforms(&[1, 2]), want);
    }
}

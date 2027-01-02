//! Render-time retargeting: a rig's pose with model-space targets replacing some joints, every
//! other bone keeping its animated transform relative to its parent.

use hashbrown::HashMap;
use std::{collections::BTreeMap, sync::Arc};

use super::super::{
    ActorAnimationStore, BoneTransform, PresentationRevision, RenderTextureLayer, RuntimeBone,
    SkinRenderLayer,
    pose::{quat_multiply, rotate_vector, total_scale, with_scale},
    render::LayerSkeleton,
};

/// Frames a rig's retained tick transforms survive without being retargeted.
const RETENTION_FRAMES: u64 = 2;

/// Slot of a rig's own pose in [`JavaRetargetCache`]; skin layers follow it by index.
const BODY_SLOT: usize = 0;

/// Each bone's transform relative to its parent in one tick's two poses. Every frame of the
/// tick blends these, so they are kept while the parents and both poses stay bit-identical.
#[derive(Debug, Default)]
struct TickLocals {
    revision: Option<PresentationRevision>,
    parents: Vec<Option<usize>>,
    previous: Vec<BoneTransform>,
    current: Vec<BoneTransform>,
    locals: Vec<Local>,
    #[cfg(test)]
    rebuilds: u64,
}

#[derive(Clone, Copy, Debug)]
struct Local {
    /// The previous and current transforms relative to the parent, or of a root itself; `None`
    /// when the parent lies outside the pose, which retargeting then indexes directly.
    sides: Option<[BoneTransform; 2]>,
    /// The blend of bit-identical sides. It is the same for every finite frame fraction whose
    /// sign is positive, because each lerp then adds a positive zero.
    settled: Option<BoneTransform>,
}

impl TickLocals {
    /// Recomputes the locals unless `bones`' parents and both poses match the retained inputs
    /// bit for bit. Both poses must have one transform per bone.
    fn refresh(
        &mut self,
        bones: &[RuntimeBone],
        previous: &[BoneTransform],
        current: &[BoneTransform],
    ) {
        if self.parents.len() == bones.len()
            && self
                .parents
                .iter()
                .zip(bones)
                .all(|(parent, bone)| *parent == bone.parent)
            && same_bits(&self.previous, previous)
            && same_bits(&self.current, current)
        {
            return;
        }
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        self.parents.clear();
        self.parents.extend(bones.iter().map(|bone| bone.parent));
        self.previous.clear();
        self.previous.extend_from_slice(previous);
        self.current.clear();
        self.current.extend_from_slice(current);
        self.locals.clear();
        self.locals
            .extend(bones.iter().enumerate().map(|(index, bone)| {
                let sides = match bone.parent {
                    None => Some([previous[index], current[index]]),
                    Some(parent) if parent < bones.len() => {
                        Some(relative_ends([previous, current], parent, index))
                    }
                    Some(_) => None,
                };
                let settled = sides
                    .filter(|[from, to]| bits(from) == bits(to))
                    .map(|[from, to]| blend(from, to, 0.0));
                Local { sides, settled }
            }));
    }
}

/// Bit patterns of every component, so `-0.0` and NaN payloads compare exactly.
fn bits(bone: &BoneTransform) -> [u32; 11] {
    let [r0, r1, r2, r3] = bone.rotation.map(f32::to_bits);
    let [t0, t1, t2, t3] = bone.translation_scale.map(f32::to_bits);
    let [s0, s1, s2] = bone.axis_scale.map(f32::to_bits);
    [r0, r1, r2, r3, t0, t1, t2, t3, s0, s1, s2]
}

/// Compares every transform field by float bits, including signed zero and NaN payloads.
fn same_bits(left: &[BoneTransform], right: &[BoneTransform]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| bits(a) == bits(b))
}

/// A model a controller draws beside the body, such as a hat, prepared once for retargeting.
#[derive(Debug)]
struct ModelRig {
    skeleton: Arc<LayerSkeleton>,
    biped: render_model::BipedBones,
    rest: Vec<BoneTransform>,
    locals: TickLocals,
}

impl ModelRig {
    fn new(skeleton: &Arc<LayerSkeleton>) -> Option<Self> {
        Some(Self {
            biped: render_model::BipedBones::new(&skeleton.names),
            rest: skeleton.compose(&[])?,
            locals: TickLocals::default(),
            skeleton: Arc::clone(skeleton),
        })
    }
}

/// Retargeting scratch and each rig's tick-constant transforms, kept across frames so a frame
/// between ticks only blends and composes.
#[derive(Debug, Default)]
pub struct JavaRetargetCache {
    /// By runtime id and slot: the rig's own pose, then its skin layers.
    rigs: HashMap<(u64, usize), (TickLocals, u64)>,
    /// By runtime id and geometry: the models its controllers draw beside the body.
    models: HashMap<(u64, u32), (ModelRig, u64)>,
    posed: Vec<bool>,
    output: Vec<BoneTransform>,
    targets: Vec<Option<BoneTransform>>,
    frame: u64,
}

impl JavaRetargetCache {
    /// Starts a frame, releasing rigs no recent frame retargeted.
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(RETENTION_FRAMES);
        self.rigs.retain(|_, (_, used)| *used >= oldest);
        self.models.retain(|_, (_, used)| *used >= oldest);
    }

    /// Retargets each of `layers`, a copy of `authored`, that draws a model of its own by the
    /// targets `targets` writes from the model's biped indices and rest pose. One it declines
    /// keeps its authored pose.
    pub(crate) fn retarget_models(
        &mut self,
        runtime_id: u64,
        skeletons: &BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
        authored: &[RenderTextureLayer],
        layers: &mut [RenderTextureLayer],
        alpha: f32,
        mut targets: impl FnMut(
            &render_model::BipedBones,
            &[BoneTransform],
            &mut Vec<Option<BoneTransform>>,
        ) -> Option<()>,
    ) {
        for index in 0..layers.len() {
            let (done, rest) = layers.split_at_mut(index);
            let layer = &mut rest[0];
            let Some(geometry) = layer.geometry else {
                continue;
            };
            // Layers drawing one model share its pose. One that took the model this tick has no
            // earlier pose of it to move from, so its ends differ.
            let shares = |authored: &RenderTextureLayer| {
                authored.geometry == layer.geometry
                    && Arc::ptr_eq(&authored.previous_pose, &layer.previous_pose)
                    && Arc::ptr_eq(&authored.pose, &layer.pose)
            };
            let mut finished = done.iter().zip(authored);
            if let Some((shared, _)) = finished.find(|(_, authored)| shares(authored)) {
                layer.previous_pose = Arc::clone(&shared.previous_pose);
                layer.pose = Arc::clone(&shared.pose);
                continue;
            }
            let Some(Some(skeleton)) = skeletons.get(&geometry) else {
                continue;
            };
            let poses = [&*layer.previous_pose, &*layer.pose];
            let key = (runtime_id, geometry);
            if let Some(pose) = self.model_pose(key, skeleton, poses, alpha, &mut targets) {
                layer.previous_pose = Arc::clone(&pose);
                layer.pose = pose;
            }
        }
    }

    /// One model's pose under its targets; `None` keeps the authored one.
    fn model_pose(
        &mut self,
        key: (u64, u32),
        skeleton: &Arc<LayerSkeleton>,
        poses: [&[BoneTransform]; 2],
        alpha: f32,
        targets: &mut impl FnMut(
            &render_model::BipedBones,
            &[BoneTransform],
            &mut Vec<Option<BoneTransform>>,
        ) -> Option<()>,
    ) -> Option<Arc<[BoneTransform]>> {
        let bones = &skeleton.bones;
        if poses.iter().any(|pose| pose.len() != bones.len()) {
            return None;
        }
        let retained = self.models.get(&key);
        if !retained.is_some_and(|(model, _)| Arc::ptr_eq(&model.skeleton, skeleton)) {
            self.models
                .insert(key, (ModelRig::new(skeleton)?, self.frame));
        }
        let (model, used) = self.models.get_mut(&key)?;
        *used = self.frame;
        targets(&model.biped, &model.rest, &mut self.targets)?;
        keep_scale(&mut self.targets, poses, alpha);
        // Frame-sampled poses can change between ticks, so no revision covers them.
        model.locals.refresh(bones, poses[0], poses[1]);
        retarget_with(
            bones,
            poses,
            alpha,
            &self.targets,
            &model.locals.locals,
            &mut self.posed,
            &mut self.output,
        )?;
        Some(Arc::from(self.output.as_slice()))
    }

    /// [`retarget`] through the retained locals of `key`, borrowing the result.
    fn retarget(
        &mut self,
        key: (u64, usize),
        revision: PresentationRevision,
        bones: &[RuntimeBone],
        [previous, current]: [&[BoneTransform]; 2],
        alpha: f32,
        targets: &[Option<BoneTransform>],
    ) -> Option<&[BoneTransform]> {
        if previous.len() != bones.len() || current.len() != bones.len() {
            return None;
        }
        let frame = self.frame;
        let (locals, used) = self.rigs.entry(key).or_default();
        *used = frame;
        // A stored revision covers the skeleton and both endpoints, including persona layers.
        if locals.revision != Some(revision) {
            locals.refresh(bones, previous, current);
            locals.revision = Some(revision);
        }
        retarget_with(
            bones,
            [previous, current],
            alpha,
            targets,
            &locals.locals,
            &mut self.posed,
            &mut self.output,
        )?;
        Some(&self.output)
    }
}

/// Gives each target its bone's animated scale. A pack hides a part by scaling it away, and a
/// target at full size would show it again.
fn keep_scale(
    targets: &mut [Option<BoneTransform>],
    [previous, current]: [&[BoneTransform]; 2],
    alpha: f32,
) {
    for (target, (from, to)) in targets.iter_mut().zip(previous.iter().zip(current)) {
        if let Some(target) = target {
            let (from, to) = (total_scale(from), total_scale(to));
            *target = with_scale(
                target.rotation,
                translation(*target),
                std::array::from_fn(|axis| from[axis] + (to[axis] - from[axis]) * alpha),
            );
        }
    }
}

/// The pose at `alpha` with `targets` (model-space bones by index) replacing their joints;
/// every other bone keeps its animated transform relative to its parent.
pub(crate) fn retarget(
    bones: &[RuntimeBone],
    previous: &[BoneTransform],
    current: &[BoneTransform],
    alpha: f32,
    targets: &[Option<BoneTransform>],
) -> Option<Vec<BoneTransform>> {
    if previous.len() != bones.len() || current.len() != bones.len() {
        return None;
    }
    let mut locals = TickLocals::default();
    locals.refresh(bones, previous, current);
    let mut output = Vec::with_capacity(bones.len());
    retarget_with(
        bones,
        [previous, current],
        alpha,
        targets,
        &locals.locals,
        &mut Vec::new(),
        &mut output,
    )?;
    Some(output)
}

/// Retargets every bone into `output`, reusing `posed` as the per-bone memo.
fn retarget_with(
    bones: &[RuntimeBone],
    poses: [&[BoneTransform]; 2],
    alpha: f32,
    targets: &[Option<BoneTransform>],
    locals: &[Local],
    posed: &mut Vec<bool>,
    output: &mut Vec<BoneTransform>,
) -> Option<()> {
    posed.clear();
    posed.resize(bones.len(), false);
    output.resize(bones.len(), BoneTransform::default());
    let frame = Frame {
        bones,
        poses,
        alpha,
        settled: alpha.is_finite() && alpha.is_sign_positive(),
        targets,
        locals,
    };
    for index in 0..bones.len() {
        frame.bone(index, posed, output, 0)?;
    }
    Some(())
}

/// One retargeting pass's inputs.
struct Frame<'a> {
    bones: &'a [RuntimeBone],
    poses: [&'a [BoneTransform]; 2],
    alpha: f32,
    /// Whether settled blends hold at `alpha`.
    settled: bool,
    targets: &'a [Option<BoneTransform>],
    locals: &'a [Local],
}

impl Frame<'_> {
    /// Model-space transform of bone `index`, posing its ancestors first.
    fn bone(
        &self,
        index: usize,
        posed: &mut [bool],
        output: &mut [BoneTransform],
        depth: usize,
    ) -> Option<BoneTransform> {
        if posed[index] {
            return Some(output[index]);
        }
        if depth > self.bones.len() {
            return None;
        }
        let bone = match (
            self.targets.get(index).copied().flatten(),
            self.bones[index].parent,
        ) {
            (Some(target), _) => target,
            (None, None) => self.local(index, None),
            (None, Some(parent)) => {
                let local = self.local(index, Some(parent));
                let parent = self.bone(parent, posed, output, depth + 1)?;
                compose(parent, local)
            }
        };
        output[index] = bone;
        posed[index] = true;
        Some(bone)
    }

    /// Bone `index` relative to `parent` (or itself as a root) at the frame's fraction.
    fn local(&self, index: usize, parent: Option<usize>) -> BoneTransform {
        let local = self.locals[index];
        if self.settled
            && let Some(settled) = local.settled
        {
            return settled;
        }
        let [previous, current] = self.poses;
        match (local.sides, parent) {
            (Some([from, to]), _) => blend(from, to, self.alpha),
            (None, None) => blend(previous[index], current[index], self.alpha),
            (None, Some(parent)) => {
                let [from, to] = relative_ends(self.poses, parent, index);
                blend(from, to, self.alpha)
            }
        }
    }
}

impl ActorAnimationStore {
    /// The rig's pose at `alpha` with `targets` replacing their joints in model space. Those of a
    /// pack's rig keep the scale it animates.
    pub fn retargeted_pose(
        &self,
        runtime_id: u64,
        alpha: f32,
        targets: &[Option<BoneTransform>],
    ) -> Option<Vec<BoneTransform>> {
        let state = self.rigs.get(self.runtime_to_lifetime.get(&runtime_id)?)?;
        let [previous, current] = [&*state.previous, &*state.current];
        let alpha = alpha.clamp(0.0, 1.0);
        let mut targets = targets.to_vec();
        if state.pack {
            keep_scale(&mut targets, [previous, current], alpha);
        }
        retarget(state.posed_bones(), previous, current, alpha, &targets)
    }

    /// [`Self::retargeted_pose`] reusing the rig's tick transforms retained in `cache`.
    pub fn retargeted_pose_cached<'c>(
        &self,
        runtime_id: u64,
        alpha: f32,
        targets: &[Option<BoneTransform>],
        cache: &'c mut JavaRetargetCache,
    ) -> Option<&'c [BoneTransform]> {
        let (state, revision) = self.rig_with_revision(runtime_id)?;
        let key = (runtime_id, BODY_SLOT);
        let poses = [&*state.previous, &*state.current];
        let alpha = alpha.clamp(0.0, 1.0);
        if !state.pack {
            return cache.retarget(key, revision, state.posed_bones(), poses, alpha, targets);
        }
        let mut scaled = std::mem::take(&mut cache.targets);
        scaled.clear();
        scaled.extend_from_slice(targets);
        keep_scale(&mut scaled, poses, alpha);
        let posed = cache
            .retarget(key, revision, state.posed_bones(), poses, alpha, &scaled)
            .is_some();
        cache.targets = scaled;
        posed.then_some(cache.output.as_slice())
    }

    /// The animated skin layers at `alpha`, each retargeted by the targets `targets` writes
    /// from its skeleton's biped indices and rest pose, reusing the tick transforms in `cache`.
    /// They keep a pack's scale as [`Self::retargeted_pose_cached`] does.
    pub fn retargeted_layers(
        &self,
        runtime_id: u64,
        alpha: f32,
        mut targets: impl FnMut(
            &render_model::BipedBones,
            &[BoneTransform],
            &mut Vec<Option<BoneTransform>>,
        ) -> Option<()>,
        cache: &mut JavaRetargetCache,
    ) -> Option<Vec<SkinRenderLayer>> {
        let (state, revision) = self.rig_with_revision(runtime_id)?;
        let skeletons = state
            .skin_skeleton()
            .map_or(&[][..], |skin| &skin.prepared.layers);
        let alpha = alpha.clamp(0.0, 1.0);
        // Evaluation emits an ordered subset when a layer fails composition.
        let mut skeletons = skeletons.iter();
        let mut layers = Vec::with_capacity(state.skin.layers.len());
        for (index, layer) in state.skin.layers.iter().enumerate() {
            let skeleton = skeletons.find(|skeleton| skeleton.poses(layer))?;
            let poses = [&*layer.previous, &*layer.current];
            let mut layer_targets = std::mem::take(&mut cache.targets);
            let written = targets(&skeleton.biped, &skeleton.rest, &mut layer_targets);
            let pose = written.and_then(|()| {
                if state.pack {
                    keep_scale(&mut layer_targets, poses, alpha);
                }
                cache
                    .retarget(
                        (runtime_id, BODY_SLOT + 1 + index),
                        revision,
                        &skeleton.bones,
                        poses,
                        alpha,
                        &layer_targets,
                    )
                    .map(Arc::<[BoneTransform]>::from)
            });
            cache.targets = layer_targets;
            let pose = pose?;
            layers.push(SkinRenderLayer {
                previous: Arc::clone(&pose),
                current: pose,
                ..layer.clone()
            });
        }
        Some(layers)
    }
}

/// Reads the translation component without including the packed scale.
pub(super) fn translation(bone: BoneTransform) -> [f32; 3] {
    [
        bone.translation_scale[0],
        bone.translation_scale[1],
        bone.translation_scale[2],
    ]
}

/// Whether a parent at `scale` leaves anything of its children on that axis.
fn shows(scale: f32) -> bool {
    scale.abs() > f32::EPSILON
}

/// Bone `index` relative to `parent` at both ends of a tick. A parent scaled away takes its
/// child's own offset and scale with it, so an end where only it is hidden has the other's.
fn relative_ends(poses: [&[BoneTransform]; 2], parent: usize, index: usize) -> [BoneTransform; 2] {
    let ends = poses.map(|pose| relative(pose[parent], pose[index]));
    let shown = poses.map(|pose| total_scale(&pose[parent]).map(shows));
    [0, 1].map(|end| {
        let (own, other) = (ends[end], ends[1 - end]);
        let lost: [bool; 3] = std::array::from_fn(|axis| !shown[end][axis] && shown[1 - end][axis]);
        if lost == [false; 3] {
            return own;
        }
        let restored = |own: [f32; 3], other: [f32; 3]| -> [f32; 3] {
            std::array::from_fn(|axis| if lost[axis] { other[axis] } else { own[axis] })
        };
        with_scale(
            own.rotation,
            restored(translation(own), translation(other)),
            restored(total_scale(&own), total_scale(&other)),
        )
    })
}

/// `child` in `parent`'s frame, matching the pose composer's scale handling.
fn relative(parent: BoneTransform, child: BoneTransform) -> BoneTransform {
    let inverse = conjugate(parent.rotation);
    // A parent hidden by a zero scale leaves its children's offsets unscaled.
    let parent_scale = total_scale(&parent).map(|scale| if shows(scale) { scale } else { 1.0 });
    let offset: [f32; 3] =
        std::array::from_fn(|axis| translation(child)[axis] - translation(parent)[axis]);
    let local = rotate_vector(inverse, offset);
    let child_scale = total_scale(&child);
    with_scale(
        quat_multiply(inverse, child.rotation),
        std::array::from_fn(|axis| local[axis] / parent_scale[axis]),
        std::array::from_fn(|axis| child_scale[axis] / parent_scale[axis]),
    )
}

/// Places a local transform in its parent frame, including nonuniform scale.
fn compose(parent: BoneTransform, local: BoneTransform) -> BoneTransform {
    let parent_scale = total_scale(&parent);
    let scaled = std::array::from_fn(|axis| translation(local)[axis] * parent_scale[axis]);
    let offset = rotate_vector(parent.rotation, scaled);
    let local_scale = total_scale(&local);
    with_scale(
        quat_multiply(parent.rotation, local.rotation),
        std::array::from_fn(|axis| translation(parent)[axis] + offset[axis]),
        std::array::from_fn(|axis| parent_scale[axis] * local_scale[axis]),
    )
}

/// Inverts a unit rotation quaternion.
fn conjugate([x, y, z, w]: [f32; 4]) -> [f32; 4] {
    [-x, -y, -z, w]
}

/// Interpolates translation and scale with a normalized shortest-path rotation.
fn blend(from: BoneTransform, to: BoneTransform, alpha: f32) -> BoneTransform {
    let lerp = |a: f32, b: f32| a + (b - a) * alpha;
    let mut end = to.rotation;
    let dot: f32 = (0..4).map(|i| from.rotation[i] * end[i]).sum();
    if dot < 0.0 {
        end = end.map(|value| -value);
    }
    let mixed: [f32; 4] = std::array::from_fn(|i| lerp(from.rotation[i], end[i]));
    let length = mixed.iter().map(|value| value * value).sum::<f32>().sqrt();
    let rotation = if length > f32::EPSILON {
        mixed.map(|value| value / length)
    } else {
        to.rotation
    };
    let (from_scale, to_scale) = (total_scale(&from), total_scale(&to));
    with_scale(
        rotation,
        std::array::from_fn(|axis| lerp(translation(from)[axis], translation(to)[axis])),
        std::array::from_fn(|axis| lerp(from_scale[axis], to_scale[axis])),
    )
}

#[cfg(test)]
mod tests;

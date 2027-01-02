use std::borrow::Cow;

use super::*;

pub(crate) mod cache;
pub(super) mod camera;
mod clips;
mod composition;
mod layers;
pub(super) mod motion_endpoint;
pub(super) mod motion_sampling;
mod retained;
mod rotation;
pub(super) mod sampling;
mod schedule;
mod visibility;
#[cfg(test)]
pub(crate) use visibility::{take_memo_hits, without_memo};

use motion_endpoint::{MotionEndpoint, MotionEndpointState};
pub use schedule::PacedSample;
pub use schedule::lod::{AnimationLod, AnimationWork};

/// Completed slices stay borrowed; sampled layers own only their frame's changed pose data.
#[derive(Clone, Debug)]
pub struct ActorRenderLayers<'a> {
    pub render: Cow<'a, [RenderTextureLayer]>,
    pub visibility: RenderVisibility,
    pub skin: Cow<'a, [SkinRenderLayer]>,
    /// Main-hand size evaluated with this frame's owner variables and query inputs.
    pub held_item_scale: Option<f32>,
    /// The head's own angles this frame's body poses from, when its renderer reads them.
    pub head_rotation: Option<HeadRotation>,
}

/// One actor's sample of a frame. Clones never copy poses, and a sample that only borrows its
/// completed tick never allocates.
#[derive(Clone)]
pub struct SharedRenderLayers<'a>(SharedSample<'a>);

#[derive(Clone)]
enum SharedSample<'a> {
    /// Borrowed tick layers or an unshared result for a caller-owned buffer.
    Inline(ActorRenderLayers<'a>),
    /// Mixed samples can still borrow the tick's persona.
    Sampled(Arc<ActorRenderLayers<'a>>),
    Owned(Arc<ActorRenderLayers<'static>>),
}

impl<'a> SharedRenderLayers<'a> {
    /// Only the single-consumer API needs an independently mutable copy.
    fn retained(
        layers: Arc<ActorRenderLayers<'static>>,
        state: &'a ActorRigState,
        render: Option<&mut Vec<RenderTextureLayer>>,
    ) -> Self {
        let Some(render) = render else {
            return Self(SharedSample::Owned(layers));
        };
        render.clear();
        render.extend_from_slice(&layers.render);
        Self(SharedSample::Inline(ActorRenderLayers {
            render: Cow::Owned(std::mem::take(render)),
            skin: match &layers.skin {
                Cow::Borrowed(_) => Cow::Borrowed(state.skin.layers.as_slice()),
                Cow::Owned(skin) => Cow::Owned(skin.clone()),
            },
            visibility: layers.visibility,
            held_item_scale: layers.held_item_scale,
            head_rotation: layers.head_rotation,
        }))
    }

    /// Keeps sampled persona layers alive after the frame's actor borrow ends.
    pub fn owned_skin_sample(&self) -> Option<SharedRenderLayers<'static>> {
        match &self.0 {
            SharedSample::Owned(layers) if matches!(layers.skin, Cow::Owned(_)) => {
                Some(SharedRenderLayers(SharedSample::Owned(Arc::clone(layers))))
            }
            _ => None,
        }
    }

    /// The sample itself, copied only while another consumer still shares it.
    pub(crate) fn unwrap_or_clone(self) -> ActorRenderLayers<'a> {
        match self.0 {
            SharedSample::Inline(layers) => layers,
            SharedSample::Sampled(layers) => Arc::unwrap_or_clone(layers),
            SharedSample::Owned(layers) => Arc::unwrap_or_clone(layers),
        }
    }
}

impl<'a> From<ActorRenderLayers<'a>> for SharedRenderLayers<'a> {
    fn from(layers: ActorRenderLayers<'a>) -> Self {
        Self(match layers {
            ActorRenderLayers {
                render: Cow::Owned(render),
                skin: Cow::Owned(skin),
                visibility,
                held_item_scale,
                head_rotation,
            } => SharedSample::Owned(Arc::new(ActorRenderLayers {
                render: Cow::Owned(render),
                skin: Cow::Owned(skin),
                visibility,
                held_item_scale,
                head_rotation,
            })),
            ActorRenderLayers {
                render: Cow::Borrowed(_),
                skin: Cow::Borrowed(_),
                ..
            } => SharedSample::Inline(layers),
            _ => SharedSample::Sampled(Arc::new(layers)),
        })
    }
}

impl AsRef<[SkinRenderLayer]> for SharedRenderLayers<'_> {
    fn as_ref(&self) -> &[SkinRenderLayer] {
        &self.skin
    }
}

impl<'a> std::ops::Deref for SharedRenderLayers<'a> {
    type Target = ActorRenderLayers<'a>;

    fn deref(&self) -> &Self::Target {
        match &self.0 {
            SharedSample::Inline(layers) => layers,
            SharedSample::Sampled(layers) => layers,
            SharedSample::Owned(layers) => layers,
        }
    }
}

impl<'a> std::borrow::Borrow<ActorRenderLayers<'a>> for SharedRenderLayers<'a> {
    fn borrow(&self) -> &ActorRenderLayers<'a> {
        self
    }
}

/// A bounded render-layer evaluation frame, borrowing tick-owned actor and rig state.
pub struct ActorRenderFrame<'a> {
    store: &'a ActorAnimationStore,
    actors: &'a dyn AnimatedActors,
    camera_rotation: [f32; 2],
    camera_position: [f32; 3],
    alpha: f32,
    remaining_ops: usize,
    /// One sample per actor, shared by every consumer of the frame.
    sampled_layers: HashMap<u64, Option<SharedRenderLayers<'a>>>,
    /// Controller-only samples must never answer a request for native bones.
    java_layers: HashMap<u64, Option<SharedRenderLayers<'a>>>,
    /// Absent when every actor samples exactly.
    pacing: Option<schedule::lod::Pacing>,
}

impl<'a> ActorRenderFrame<'a> {
    /// Samples `store`'s rigs for `actors` from the view `[pitch, yaw]` and position.
    pub fn new(
        store: &'a ActorAnimationStore,
        actors: &'a dyn AnimatedActors,
        camera_rotation: [f32; 2],
        camera_position: [f32; 3],
        alpha: f32,
    ) -> Self {
        Self {
            store,
            actors,
            camera_rotation,
            camera_position,
            alpha: if alpha.is_finite() {
                alpha.clamp(0.0, 1.0)
            } else {
                0.0
            },
            remaining_ops: MAX_MOLANG_OPS_PER_RENDER_FRAME,
            sampled_layers: HashMap::new(),
            java_layers: HashMap::new(),
            pacing: None,
        }
    }

    /// Makes room for `actors` samples, so sampling them does not regrow the frame's map.
    pub fn reserve_layers(&mut self, actors: usize) {
        self.sampled_layers.reserve(actors);
    }

    /// Reserves the controller samples for a frame of Java players.
    pub fn reserve_java_layers(&mut self, players: usize) {
        self.java_layers.reserve(players);
    }

    fn samples_rig_scale(&self, runtime_id: u64) -> bool {
        self.actors
            .animated_actor(runtime_id)
            .is_some_and(|actor| self.store.samples_rig_scale(actor))
    }

    /// Checks inactive material branches before spending the frame's sampling budget.
    fn may_use_occlusion_bypass_material(&self, runtime_id: u64) -> bool {
        self.actors
            .animated_actor(runtime_id)
            .is_some_and(|actor| self.store.may_use_occlusion_bypass_material(actor))
    }

    /// Whether admission can spend this actor's frame budget before its body is sampled.
    pub fn samples_during_admission(&self, runtime_id: u64) -> bool {
        self.samples_rig_scale(runtime_id) || self.may_use_occlusion_bypass_material(runtime_id)
    }

    /// Looks up the current lifetime without sampling any of its controllers.
    fn body_state(&self, runtime_id: u64) -> Option<&ActorRigState> {
        let actor = self.actors.animated_actor(runtime_id)?;
        self.store
            .runtime_to_lifetime
            .get(&runtime_id)
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| self.store.rigs.get(lifetime))
    }

    /// Returns the conservative union of all body choices, including inactive controller branches.
    pub fn body_geometry_bounds(&self, runtime_id: u64) -> Option<assets::SkinGeometryBounds> {
        let state = self
            .body_state(runtime_id)
            .filter(|state| state.initialized)?;
        let union = state.layer_models.bounds?;
        if union.rest_only
            && (!state.server_animations.is_empty()
                || state.current != state.rest
                || state.previous != state.rest)
        {
            return None;
        }
        Some(union.bounds)
    }

    /// Whether any controller branch can replace the base mesh, including frame selections.
    /// Unknown rigs fail open without spending the frame's work budget.
    pub fn may_replace_body_geometry(&self, runtime_id: u64) -> bool {
        let Some(state) = self.body_state(runtime_id) else {
            return true;
        };
        let assets = if state.pack {
            self.store.pack.as_ref().map(|pack| pack.assets.as_ref())
        } else {
            self.store.assets.as_deref()
        };
        let Some(base) =
            assets.and_then(|assets| assets.rig_geometries().get(state.geometry_binding))
        else {
            return true;
        };
        state.may_replace_geometry(base.geometry)
    }

    /// Samples one actor's layers against the frame's shared expression budget.
    fn sample(
        store: &'a ActorAnimationStore,
        actors: &'a dyn AnimatedActors,
        (camera_rotation, camera_position, alpha): ([f32; 2], [f32; 3], f32),
        runtime_id: u64,
        remaining_ops: &mut usize,
        request: layers::Request,
    ) -> Option<SharedRenderLayers<'a>> {
        store.sample_layers(
            actors.animated_actor(runtime_id)?,
            alpha,
            camera_rotation,
            camera_position,
            remaining_ops,
            true,
            request,
            None,
        )
    }

    fn cached_layers(&mut self, runtime_id: u64) -> Option<&SharedRenderLayers<'a>> {
        self.cached_layers_for(runtime_id, layers::Request::Layers)
    }

    /// Retains one body, render and persona result for every consumer of this frame.
    fn cached_layers_for(
        &mut self,
        runtime_id: u64,
        request: layers::Request,
    ) -> Option<&SharedRenderLayers<'a>> {
        let request = if self.sampled_layers.contains_key(&runtime_id) {
            request
        } else {
            self.pace(runtime_id, request)
        };
        self.sampled_layers
            .entry(runtime_id)
            .or_insert_with(|| {
                Self::sample(
                    self.store,
                    self.actors,
                    (self.camera_rotation, self.camera_position, self.alpha),
                    runtime_id,
                    &mut self.remaining_ops,
                    request,
                )
            })
            .as_ref()
    }

    /// Moves a single actor's sample to a retained consumer without a frame-map allocation.
    pub fn into_layers(
        mut self,
        runtime_id: u64,
        sample_skin: bool,
    ) -> Option<ActorRenderLayers<'a>> {
        match self.sampled_layers.remove(&runtime_id) {
            Some(sampled) => sampled.map(SharedRenderLayers::unwrap_or_clone),
            None => self.store.render_layers(
                self.actors.animated_actor(runtime_id)?,
                self.alpha,
                self.camera_rotation,
                self.camera_position,
                &mut self.remaining_ops,
                sample_skin,
            ),
        }
    }

    /// Samples into caller-owned storage, retaining vector capacity as frame inputs advance.
    /// Visibility-only consumers may receive completed artwork and scale instead of sampled poses.
    pub fn into_layers_reusing(
        mut self,
        runtime_id: u64,
        sample_skin: bool,
        visibility_only: bool,
        render: &mut Vec<RenderTextureLayer>,
    ) -> Option<ActorRenderLayers<'a>> {
        self.store.render_layers_reusing(
            self.actors.animated_actor(runtime_id)?,
            self.alpha,
            self.camera_rotation,
            self.camera_position,
            &mut self.remaining_ops,
            sample_skin,
            if visibility_only {
                layers::Request::Visibility
            } else {
                layers::Request::Layers
            },
            render,
        )
    }

    /// Samples authored scale before admission and caches its layers for the same draw.
    /// Ordinary rigs retain their tick scale without evaluating layer expressions.
    pub fn sample_rig_scale(&mut self, mut rig: ActorRigSnapshot<'a>) -> ActorRigSnapshot<'a> {
        let id = rig.actor.runtime_id;
        if self.samples_rig_scale(id)
            && let Some(scale) = self
                .cached_layers(id)
                .and_then(|layers| layers.render.iter().find_map(|layer| layer.sampled_scale))
        {
            rig.scale = scale[0];
            rig.axis_scale = [scale[1], scale[2], scale[3]];
        }
        rig
    }

    /// Shares sampled held-item scale and visibility under this frame's budget.
    pub fn sample_equipment_properties<'rig>(
        &mut self,
        mut rig: ActorRigSnapshot<'rig>,
    ) -> ActorRigSnapshot<'rig> {
        if rig.held_item_scale.is_none() && rig.visibility.hide_held_items.is_none() {
            return rig;
        }
        let id = rig.actor.runtime_id;
        let layers = match self.java_layers.get(&id) {
            Some(sample) => sample.as_ref(),
            None => self.cached_layers(id),
        };
        if let Some(layers) = layers {
            rig.held_item_scale = layers.held_item_scale;
            rig.visibility = layers.visibility;
        }
        rig
    }

    /// Copies the frame's sampled layers without committing variables, clocks or poses.
    /// Unsupported or exhausted evaluations retain the completed tick's layers.
    /// [`Self::layers_with_skin`] shares them instead.
    pub fn layers(&mut self, runtime_id: u64) -> Option<Cow<'a, [RenderTextureLayer]>> {
        self.cached_layers(runtime_id)
            .map(|layers| layers.render.clone())
    }

    /// Samples rigs that can pass behind terrain and retains their frame layers for drawing.
    /// Ordinary materials do not spend the shared frame budget during occlusion checks.
    pub fn has_occlusion_bypass_material(&mut self, runtime_id: u64) -> bool {
        self.may_use_occlusion_bypass_material(runtime_id)
            && self.cached_layers(runtime_id).is_some_and(|layers| {
                layers.render.iter().any(|layer| {
                    layer
                        .render_state
                        .is_some_and(|raster| raster.may_pass_behind_terrain())
                })
            })
    }

    /// Shares the frame's visibility without copying its pose or texture layers.
    pub fn visibility(&mut self, runtime_id: u64) -> Option<RenderVisibility> {
        Some(self.cached_layers(runtime_id)?.visibility)
    }

    /// The head angles of the pose this frame draws the actor's body with, so a layer built on the
    /// head stays with it. Absent unless the actor's renderer reads them.
    pub fn head_rotation(&mut self, runtime_id: u64) -> Option<HeadRotation> {
        self.cached_layers(runtime_id)?.head_rotation
    }

    /// Counts body samples requested this frame, including those that reused a pose.
    #[cfg(any(test, feature = "test-support"))]
    pub fn body_sample_count(&self) -> usize {
        self.sampled_layers.len()
    }

    /// Expression budget left for this frame's remaining samples.
    #[cfg(any(test, feature = "test-support"))]
    pub fn remaining_ops(&self) -> usize {
        self.remaining_ops
    }

    /// Caps the budget left for this frame's remaining samples.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_remaining_ops(&mut self, ops: usize) {
        self.remaining_ops = ops;
    }

    /// Returns controller styling and equipment properties when Java supplied all player poses.
    /// A full sample already taken during admission also supplies these values.
    pub fn java_layers(&mut self, runtime_id: u64) -> Option<SharedRenderLayers<'a>> {
        if let Some(layers) = self
            .java_layers
            .get(&runtime_id)
            .or_else(|| self.sampled_layers.get(&runtime_id))
        {
            return layers.clone();
        }
        let request = self.pace(runtime_id, layers::Request::Java);
        let layers = Self::sample(
            self.store,
            self.actors,
            (self.camera_rotation, self.camera_position, self.alpha),
            runtime_id,
            &mut self.remaining_ops,
            request,
        );
        self.java_layers.insert(runtime_id, layers.clone());
        layers
    }

    /// Poses the models a Java player's controllers draw beside its body, such as hats and wings,
    /// by the targets `targets` writes from each one's biped indices and rest pose. One it
    /// declines keeps its authored pose. The frame's later [`Self::java_layers`] share the result,
    /// and native samples keep the authored poses.
    pub fn retarget_java_models(
        &mut self,
        runtime_id: u64,
        targets: impl FnMut(
            &render_model::BipedBones,
            &[BoneTransform],
            &mut Vec<Option<BoneTransform>>,
        ) -> Option<()>,
        cache: &mut JavaRetargetCache,
    ) {
        let Some(layers) = self.java_layers(runtime_id) else {
            return;
        };
        if layers.render.iter().all(|layer| layer.geometry.is_none()) {
            return;
        }
        let Some(state) = self.body_state(runtime_id) else {
            return;
        };
        let mut render = layers.render.to_vec();
        let skeletons = &state.layer_models.skeletons;
        cache.retarget_models(
            runtime_id,
            skeletons,
            &layers.render,
            &mut render,
            self.alpha,
            targets,
        );
        let layers = SharedRenderLayers::from(ActorRenderLayers {
            render: Cow::Owned(render),
            skin: layers.skin.clone(),
            visibility: layers.visibility,
            held_item_scale: layers.held_item_scale,
            head_rotation: layers.head_rotation,
        });
        self.java_layers.insert(runtime_id, Some(layers));
    }

    /// Borrows a completed body sample without evaluating it or reserving more frame budget.
    #[must_use]
    pub fn sampled_layers(&self, runtime_id: u64) -> Option<&SharedRenderLayers<'a>> {
        self.sampled_layers.get(&runtime_id)?.as_ref()
    }

    /// Samples the native body and its persona skeletons once under the same frame budget; every
    /// caller shares that sample.
    pub fn layers_with_skin(&mut self, runtime_id: u64) -> Option<SharedRenderLayers<'a>> {
        self.cached_layers(runtime_id).cloned()
    }
}

#[derive(Debug)]
pub(super) struct FrameState {
    pub cache: std::sync::Mutex<FrameSamplingCache>,
    pub motion: MotionEndpointState,
    /// Previous simulation tick, even when that tick did not evaluate a visual pose.
    pub previous_rotation: ActorTickInput,
    /// Previous simulation tick for walk sampling, kept even where rotation is not sampled.
    pub previous_walk: ActorTickInput,
    pub samples_swing_poses: bool,
    /// Completed selection and clock writes feed independently sampled layer channels.
    pub selection_effects: evaluation::MolangEffects,
    /// Completed channel writes survive frames that retain ordinary pose endpoints.
    pub retained_pose_effects: evaluation::MolangEffects,
    pub previous_motion: Option<MotionEndpointState>,
    pub motion_poses: Option<MotionPoses>,
    pub motion_layers: BTreeMap<u32, MotionPoses>,
    /// Swell samples used by the retained motion endpoints.
    pub swelling: [f32; 2],
}

/// One frame lock protects the independent scratch streams and their sampled outputs.
#[derive(Debug, Default)]
pub(crate) struct FrameSamplingCache {
    variables: evaluation::variables::frame::FrameVariables,
    previous: evaluation::variables::frame::FrameVariables,
    current: evaluation::variables::frame::FrameVariables,
    layers: render::cache::RenderCache,
    compositions: composition::Compositions,
    mask: Vec<[u8; 3]>,
    mapped: Vec<tick::WeightedClip>,
    /// Whether completed layers read live frame inputs, indexed by idle or moving.
    layer_dependencies: [Option<bool>; 2],
    retained: Option<retained::Sample>,
    visibility: Option<visibility::Plan>,
    /// Survives ticks, so a held actor still wakes when its state changes.
    paced: Option<schedule::lod::Paced>,
}

impl FrameSamplingCache {
    /// A tick replaces frozen inputs while preserving storage and immutable expression plans.
    fn rebase(&mut self, sampling: Option<&motion_sampling::MotionSampling>) {
        self.layer_dependencies = [None; 2];
        self.variables.rebase();
        self.current.rebase();
        self.previous.rebase();
        if let Some(sampling) = sampling {
            if let Some(retained) = &mut self.retained {
                retained.rebase(sampling.frame_queries());
            }
        } else {
            self.retained = None;
        }
    }
}

impl FrameState {
    /// Both endpoints contribute until the renderer finishes blending the tick pair.
    fn samples_camera_poses(&self) -> bool {
        self.motion.samples_camera_poses
            || self
                .previous_motion
                .as_ref()
                .is_some_and(|motion| motion.samples_camera_poses)
    }

    fn samples_rig_scale(&self, actor: &dyn AnimatedActor) -> bool {
        (self.needs_swell_sampling(actor)
            || self.needs_rotation_sampling()
            || self.needs_walk_sampling())
            && self
                .motion
                .sampling
                .as_ref()
                .is_some_and(|sampling| sampling.samples_rig_scale())
    }

    fn needs_swell_sampling(&self, actor: &dyn AnimatedActor) -> bool {
        self.motion_poses.is_some()
            && std::iter::once(&self.motion)
                .chain(self.previous_motion.iter())
                .any(|motion| motion.sampling.as_ref().is_some_and(|s| s.uses_swell()))
            && (actor.creeper_swell_changes()
                || self.swelling[0] != self.swelling[1]
                || actor.creeper_swell_amount(self.motion.context.frame_alpha) != self.swelling[1])
    }

    /// A changing tick pair requires angle sampling even at partial tick zero.
    fn needs_rotation_sampling(&self) -> bool {
        self.motion
            .sampling
            .as_ref()
            .is_some_and(|sampling| sampling.uses_rotation())
            && self.previous_rotation.rotation_changed(self.motion.input)
    }

    /// Local walking can advance while the independent actor clock has no new endpoint.
    fn samples_local_walk(&self, state: &ActorRigState) -> bool {
        state.java.local_body.has_walk()
            && (self.needs_walk_sampling()
                || state
                    .java
                    .local_body
                    .walk_changed(&state.motion, self.motion.input))
            && self
                .motion
                .sampling
                .as_ref()
                .is_some_and(|sampling| sampling.uses_walk())
    }

    /// A changing stride or speed requires walk sampling between ticks.
    fn needs_walk_sampling(&self) -> bool {
        self.motion
            .sampling
            .as_ref()
            .is_some_and(|sampling| sampling.uses_walk())
            && self.previous_walk.walk_changed(self.motion.input)
    }

    pub(super) fn hold_motion(&mut self) {
        self.cache.get_mut().unwrap().retained = None;
        self.previous_rotation = self.motion.input;
        self.previous_walk = self.motion.input;
        self.swelling[0] = self.swelling[1];
        if let Some(previous) = self.previous_motion.as_mut() {
            previous.clone_from(&self.motion);
            self.cache.get_mut().unwrap().previous.rebase();
        }
        for poses in self
            .motion_poses
            .iter_mut()
            .chain(self.motion_layers.values_mut())
        {
            poses.previous.clone_from(&poses.current);
            poses.previous_mask.clone_from(&poses.mask);
        }
    }
}

#[derive(Debug)]
pub(super) struct MotionPoses {
    pub previous: Vec<pose::LocalDelta>,
    pub current: Vec<pose::LocalDelta>,
    pub mask: Vec<[u8; 3]>,
    pub previous_mask: Vec<[u8; 3]>,
}

/// Carries sampled channel endpoints across ticks and retains them during draw-only refreshes.
pub(super) fn carry_motion_history(
    previous: Option<&mut FrameState>,
    next: &mut FrameState,
    advance: bool,
) {
    /// Moves matching pose history or seeds a newly admitted skeleton from its current pose.
    fn carry(previous: Option<&mut MotionPoses>, next: &mut MotionPoses, advance: bool) {
        if let Some(previous) =
            previous.filter(|previous| previous.current.len() == next.current.len())
        {
            next.previous_mask = if advance {
                std::mem::take(&mut previous.mask)
            } else {
                std::mem::take(&mut previous.previous_mask)
            };
            next.previous = if advance {
                std::mem::take(&mut previous.current)
            } else {
                std::mem::take(&mut previous.previous)
            };
        }
        if next.previous.is_empty() {
            next.previous.clone_from(&next.current);
        }
        if next.previous_mask.is_empty() {
            next.previous_mask.clone_from(&next.mask);
        }
    }
    next.swelling[0] = previous.as_ref().map_or(next.swelling[1], |frame| {
        frame.swelling[usize::from(advance)]
    });
    if !advance && let Some(previous) = previous.as_ref() {
        next.previous_rotation = previous.previous_rotation;
        next.previous_walk = previous.previous_walk;
    }
    let mut previous = previous;
    if let Some(previous) = previous.as_deref_mut() {
        next.cache = std::mem::take(&mut previous.cache);
    }
    if next.motion_poses.is_some() {
        next.previous_motion = previous.as_deref_mut().map(|frame| {
            if advance {
                std::mem::take(&mut frame.motion)
            } else {
                frame
                    .previous_motion
                    .take()
                    .unwrap_or_else(|| frame.motion.clone())
            }
        });
    }
    if let Some(body) = next.motion_poses.as_mut() {
        carry(
            previous
                .as_deref_mut()
                .and_then(|frame| frame.motion_poses.as_mut()),
            body,
            advance,
        );
    }
    for (geometry, poses) in &mut next.motion_layers {
        carry(
            previous
                .as_deref_mut()
                .and_then(|frame| frame.motion_layers.get_mut(geometry)),
            poses,
            advance,
        );
    }
    next.cache
        .get_mut()
        .unwrap()
        .rebase(next.motion.sampling.as_deref());
}

impl MotionPoses {
    fn sample(
        &self,
        current: &mut [pose::LocalDelta],
        sampled_previous: &[pose::LocalDelta],
        mask: Option<&[[u8; 3]]>,
    ) -> pose::PoseBuffer {
        let mut previous = pose::PoseBuffer::copy_of(&self.previous);
        for (
            (((((sample, completed), previous), sampled_previous), sampled_mask), current_mask),
            previous_mask,
        ) in current
            .iter_mut()
            .zip(&self.current)
            .zip(previous.iter_mut())
            .zip(sampled_previous)
            .zip(mask.unwrap_or(&self.mask))
            .zip(&self.mask)
            .zip(&self.previous_mask)
        {
            // Both endpoints compose their newly sampled attack delta.
            previous.legacy_swing = sampled_previous.legacy_swing;
            for (axis, bits) in sampled_mask.iter().enumerate() {
                let bits = bits | current_mask[axis] | previous_mask[axis];
                if bits & motion_sampling::TRANSLATION != 0 {
                    previous.translation[axis] = sampled_previous.translation[axis];
                } else {
                    sample.translation[axis] = completed.translation[axis];
                }
                if bits & motion_sampling::ROTATION != 0 {
                    previous.rotation[axis] = sampled_previous.rotation[axis];
                } else {
                    sample.rotation[axis] = completed.rotation[axis];
                }
                if bits & motion_sampling::SCALE != 0 {
                    previous.scale[axis] = sampled_previous.scale[axis];
                } else {
                    sample.scale[axis] = completed.scale[axis];
                }
            }
            if sampled_mask
                .iter()
                .zip(current_mask)
                .zip(previous_mask)
                .any(|((sampled, current), previous)| {
                    (sampled | current | previous) & motion_sampling::ROTATION_FRAME != 0
                })
            {
                previous.rotation_relative_to_entity = sampled_previous.rotation_relative_to_entity;
            } else {
                sample.rotation_relative_to_entity = completed.rotation_relative_to_entity;
            }
        }
        previous
    }
}

impl ActorAnimationStore {
    /// Checks the resolved rig's compiled layers, including inactive controller branches.
    pub fn may_use_occlusion_bypass_material(&self, actor: &dyn AnimatedActor) -> bool {
        self.runtime_to_lifetime
            .get(&actor.runtime_id())
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| self.rigs.get(lifetime))
            .is_some_and(|state| state.may_use_occlusion_bypass_material)
    }

    /// Whether the rig's sampled visibility, read alone from a fresh [`ActorRenderFrame`], may
    /// differ between frames that share its [`PresentationRevision`] and both have a positive
    /// frame fraction, for instance with that fraction or the camera. A zero fraction may draw
    /// the completed tick's visibility instead. Unknown counts as differing; a rig proves
    /// otherwise when it never samples its frame, or once a sample has planned gates that read
    /// only its tick state and certainly finish within the rig's frame budget.
    pub fn visibility_reads_frame(&self, actor: &dyn AnimatedActor) -> bool {
        let Some(state) = self
            .runtime_to_lifetime
            .get(&actor.runtime_id())
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| self.rigs.get(lifetime))
        else {
            return true;
        };
        let assets = if state.pack {
            self.pack.as_ref().map(|pack| pack.assets.as_ref())
        } else {
            self.assets.as_deref()
        };
        let Some(assets) = assets else {
            return true;
        };
        // The budget the layer sampler gives one rig in a fresh frame.
        let budget = (FRAME_PASSES_PER_ACTOR * molang_tick_budget(assets, state.rig_binding))
            .min(MAX_MOLANG_OPS_PER_RENDER_FRAME);
        visibility::reads_frame(state, actor, budget)
    }

    /// Whether admission needs a frame scale rather than the completed tick's scale.
    pub fn samples_rig_scale(&self, actor: &dyn AnimatedActor) -> bool {
        self.runtime_to_lifetime
            .get(&actor.runtime_id())
            .filter(|lifetime| lifetime.spawn_revision == actor.spawn_revision())
            .and_then(|lifetime| self.rigs.get(lifetime))
            .and_then(|state| state.render_frame.as_ref())
            .is_some_and(|frame| frame.samples_rig_scale(actor))
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod orb_tests;

use render_api::PoseGeneration;
use std::{collections::HashMap, sync::Arc};

use actor_animation::ActorRigSnapshot;
use assets::EntityRigFallback;
use client_world::{ActorSnapshot, PlayerProfile};
use protocol::{ActorKind, PlayerSkin};
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorSkinPixels, EntityRigId, RenderBoneTransform, default_actor_skin_rgba8,
};
use {
    render_model::{
        ActorArtworkLocation, ActorArtworkPages, ActorCullView, ActorRenderIdentity,
        ActorRigRenderInput, ActorRigRoute, ActorRigSubmission, actor_bounds_are_visible,
        actor_rig_submission_is_visible,
    },
    render_scene::{ActorRenderFrame, ActorRenderScene},
};

mod locator;
pub use locator::actor_emitter_transform;
mod admission;
mod boat;
mod model_frame;
mod thrown_trident;
pub(crate) use admission::{
    actor_is_render_candidate, actor_within_entity_distance, admission_order, admit_frame_bounds,
    rig_may_replace_geometry, sample_candidate_scale,
};
pub use admission::{within_actor_candidate_cube, within_entity_distance};
use boat::boat_hurt_tilted;
pub use model_frame::ModelFrame;
pub(crate) use model_frame::RigPlacement;
mod residency;
use residency::SkinAdmission;
pub(crate) use residency::SkinReservations;
use thrown_trident::present_thrown_trident;
mod tick_cache;
pub use tick_cache::PoseConversions;
use tick_cache::TickKey;
pub(crate) use tick_cache::{convert_bones, convert_bones_with};

#[derive(Clone, Debug, PartialEq)]
pub struct ActorRigPresentation {
    pub submission: ActorRigSubmission,
    pub skin_rgba8: Option<SkinRgba8>,
    pub artwork: Option<ActorArtworkLocation>,
    /// Authored model scale alone; the eye-anchored first-person hand ignores the metadata scale.
    pub authored_scale: f32,
    /// Body yaw used by the world transform, before axis scaling and death tilt.
    pub world_yaw_degrees: f32,
    /// Head yaw minus the rendered body yaw, in degrees.
    pub head_over_body: f32,
    /// How the submission's model sits relative to its actor; converts selected geometry
    /// bounds into its culling box.
    pub model_frame: ModelFrame,
}

#[derive(Debug)]
pub struct ActorPresentationBatch {
    pub submissions: Vec<ActorRigSubmission>,
    /// One native-sized square RGBA8 skin per frame-local texture layer index.
    pub skin_layers: Vec<SkinRgba8>,
    pub artwork: HashMap<ActorRenderIdentity, ActorArtworkLocation>,
}

impl ActorPresentationBatch {
    /// The runtime-skin flag for an admitted body, or none when controllers cannot style it.
    pub(crate) fn body_render_skin(&self, body: &ActorRigSubmission) -> Option<bool> {
        let catalog_artwork = self.artwork.contains_key(&body.input.identity);
        let runtime_skin =
            !catalog_artwork && (body.texture_layer as usize) < self.skin_layers.len();
        (body.input.identity.layer == ACTOR_LAYER_BODY && (catalog_artwork || runtime_skin))
            .then_some(runtime_skin)
    }
}

/// Publishes `batch`; its frame-local skin indices become the scene's stable skin slots.
pub fn update_actor_rig_scene(
    scene: &mut ActorRenderScene,
    partial_tick: f32,
    batch: ActorPresentationBatch,
) -> &ActorRenderFrame {
    // Remote admission already checked distance and usable model bounds before capacity.
    // Rechecking base bounds here would lose controller replacements and the movement-owned
    // local reservation. The render-owned builder still validates every other field.
    scene.update_rigs_with_artwork(
        partial_tick,
        None,
        batch.submissions,
        &batch.skin_layers,
        &batch.artwork,
    )
}

/// Checks camera overlap, distance and frustum bounds before building a rig's presentation.
/// Layers that can pass behind terrain survive occlusion, using cached draw layers when available.
/// Replacement models and persona layers without an authored box defer the bounds proof.
pub fn rig_may_be_visible(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    partial_tick: f32,
    view: Option<ActorCullView>,
    frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    mut occluded: impl FnMut([f32; 3], [f32; 3]) -> bool,
) -> bool {
    if !actor_is_render_candidate(actor, partial_tick, view) {
        return false;
    }
    let (Some(view), Some(feet)) = (
        view,
        interpolated_position(actor, partial_tick.clamp(0.0, 1.0)),
    ) else {
        return true;
    };
    // Feet-based candidate and distance admission still apply above.
    let Some(authored) = admission::layered_culling_bounds(rig)
        .filter(|_| !rig_may_replace_geometry(rig, frame.as_deref()))
    else {
        return true;
    };
    // Per-axis scale and the death tilt never lengthen the up axis past the largest axis scale.
    let largest_axis = rig
        .axis_scale
        .iter()
        .fold(1.0_f32, |largest, axis| largest.max(axis.abs()));
    let scale = rig.scale * actor.render_scale() * largest_axis;
    let culling_bounds = actor_animation::actor_culling_bounds(authored, actor, scale);
    // Culling places the model frame's box at the model origin, as the drawn submission does.
    let (origin, bounds) = sampled_rig_placement(
        rig,
        actor,
        partial_tick,
        [
            rig.scale,
            rig.axis_scale[0],
            rig.axis_scale[1],
            rig.axis_scale[2],
        ],
    )
    .map_or((feet, culling_bounds), |placement| {
        (
            placement.model_origin(),
            placement.frame.culling_bounds(culling_bounds),
        )
    });
    if !actor_bounds_are_visible(origin, scale, bounds, Some(view)) {
        return false;
    }
    let (low, high) = bounds.at(origin, scale);
    !occluded(low, high)
        || frame.map_or_else(
            || {
                rig.render.iter().any(|layer| {
                    layer
                        .render_state
                        .is_some_and(|raster| raster.may_pass_behind_terrain())
                })
            },
            |frame| frame.has_occlusion_bypass_material(rig.actor.runtime_id),
        )
}

#[cfg(any(test, feature = "test-support"))]
pub fn entity_rig_presentation(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    artwork: &ActorArtworkPages,
    partial_tick: f32,
) -> Option<ActorRigPresentation> {
    entity_rig_presentation_cached(rig, actor, artwork, partial_tick, None)
}

/// [`entity_rig_presentation`] reusing each rig's tick through `poses`, so frames of one tick
/// only re-place it.
pub fn entity_rig_presentation_cached(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    artwork: &ActorArtworkPages,
    partial_tick: f32,
    poses: Option<&mut PoseConversions>,
) -> Option<ActorRigPresentation> {
    if !partial_tick.is_finite() {
        return None;
    }
    let location = matches!(actor.kind, ActorKind::Entity { .. })
        .then(|| artwork.route(EntityRigId(rig.rig.0)))
        .flatten();
    let rest_mode =
        location.is_some_and(|location| location.pose_mode() == assets::ActorPoseMode::RestPose);
    // Static artwork waits for a completed rest observation after admission or reset.
    if rest_mode && rig.rest_completed_tick == 0 {
        return None;
    }
    let selected = if rest_mode {
        ActorRigSnapshot {
            previous: rig.rest,
            current: rig.rest,
            completed_tick: rig.rest_completed_tick,
            reset_generation: rig.rest_reset_generation,
            pose_evaluated: true,
            ..*rig
        }
    } else {
        *rig
    };
    let build = |poses: Option<&mut PoseConversions>| {
        let bad_rest = rest_mode
            && (rig.rest.is_empty()
                || rig.rest.len() != rig.previous.len()
                || rig.rest.len() != rig.current.len()
                || !rig.rest.iter().all(|bone| {
                    RenderBoneTransform::from_model_space_scaled(
                        bone.rotation,
                        bone.translation_scale,
                        bone.axis_scale,
                    )
                    .is_some()
                }));
        let mut tick = tick_presentation(&selected, actor, None, bad_rest, poses)?;
        if matches!(actor.kind, ActorKind::Entity { .. })
            && let Some(location) = location
        {
            let submission = &mut tick.presentation.submission;
            submission.route = match rig.fallback {
                EntityRigFallback::Skip => ActorRigRoute::Compiled,
                EntityRigFallback::GeometryOnly => ActorRigRoute::StaticFallback,
                EntityRigFallback::Diagnostic => ActorRigRoute::NoDraw,
            };
            if rest_mode {
                submission.route = if bad_rest || rig.fallback == EntityRigFallback::Diagnostic {
                    ActorRigRoute::NoDraw
                } else {
                    ActorRigRoute::StaticFallback
                };
            }
            submission.texture_layer = location.layer();
            tick.presentation.artwork = Some(location);
        }
        Some(tick)
    };
    let tick = match poses {
        Some(poses) => {
            let key = TickKey::new(&selected, rig, actor, None, location);
            poses.tick_presentation(key, |poses| build(Some(poses)))
        }
        None => build(None),
    }?;
    place(tick, &selected, actor, partial_tick)
}

/// Converts a transient render-time pose without retaining its allocation address.
pub fn actor_rig_presentation(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    profile: Option<&PlayerProfile>,
    partial_tick: f32,
) -> Option<ActorRigPresentation> {
    if !partial_tick.is_finite() {
        return None;
    }
    let tick = tick_presentation(rig, actor, profile, false, None)?;
    place(tick, rig, actor, partial_tick)
}

/// [`actor_rig_presentation`] reusing each rig's tick through `poses`.
pub fn actor_rig_presentation_cached(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    profile: Option<&PlayerProfile>,
    partial_tick: f32,
    poses: &mut PoseConversions,
) -> Option<ActorRigPresentation> {
    if !partial_tick.is_finite() {
        return None;
    }
    let key = TickKey::new(rig, rig, actor, profile, None);
    let tick = poses.tick_presentation(key, |poses| {
        tick_presentation(rig, actor, profile, false, Some(poses))
    })?;
    place(tick, rig, actor, partial_tick)
}

/// A presentation's parts that hold for a whole tick, before its per-frame placement.
#[derive(Clone, Debug)]
struct TickPresentation {
    presentation: ActorRigPresentation,
}

/// Validates the tick's pose and builds everything but the frame placement.
fn tick_presentation(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    profile: Option<&PlayerProfile>,
    rejected_pose: bool,
    poses: Option<&mut PoseConversions>,
) -> Option<TickPresentation> {
    if rig.actor.runtime_id != actor.runtime_id
        || rig.actor.spawn_revision != actor.spawn_revision
        || rig.actor.session_id == 0
        || rig.actor.runtime_id == 0
        || rig.reset_generation == 0
        || (!rig.pose_evaluated && rig.fallback != assets::EntityRigFallback::GeometryOnly)
        || (!rejected_pose && (rig.previous.is_empty() || rig.previous.len() != rig.current.len()))
    {
        return None;
    }

    // A rejected submission retains exact ownership for observable NoDraw counts,
    // but contains no substitute pose and can never reach a GPU draw.
    let (previous_bones, current_bones) = if rejected_pose {
        (Arc::from([]), Arc::from([]))
    } else if let Some(poses) = poses {
        poses.convert(rig)?
    } else {
        (convert_bones(rig.previous)?, convert_bones(rig.current)?)
    };
    let (route, skin_rgba8) = player_route_and_skin(actor, profile, rig.fallback);
    Some(TickPresentation {
        presentation: ActorRigPresentation {
            submission: ActorRigSubmission {
                material: Default::default(),
                culling_bounds: rig.culling_bounds(),
                input: ActorRigRenderInput {
                    identity: ActorRenderIdentity {
                        session_id: rig.actor.session_id,
                        dimension: rig.actor.dimension,
                        runtime_id: rig.actor.runtime_id,
                        spawn_revision: actor.render_spawn_revision,
                        // Movement fields belong to the frame; `place` fills them.
                        ingress_sequence: 0,
                        source_tick: None,
                        movement_revision: 0,
                        // Tick zero is a valid initial pose; identity generations reserve zero.
                        pose_generation: PoseGeneration::new(rig.completed_tick.saturating_add(1)),
                        layer: render_model::ACTOR_LAYER_BODY,
                    },
                    rig: EntityRigId(rig.rig.0),
                    previous_bones,
                    current_bones,
                    completed_tick: rig.completed_tick,
                    reset_generation: rig.reset_generation,
                },
                world_from_actor: [[0.0; 4]; 3],
                position_remainder: [0.0; 3],
                texture_layer: u32::MAX,
                route,
                tint: 0,
                uv_anim: render_model::IDENTITY_UV_ANIM,
                light: 0,
                overlay_rgba8: 0,
            },
            skin_rgba8,
            artwork: None,
            authored_scale: rig.scale,
            world_yaw_degrees: 0.0,
            head_over_body: 0.0,
            model_frame: ModelFrame::Upright,
        },
    })
}

/// Places a tick's presentation at the frame's interpolated feet, facing, scale and overlay.
/// Body publication replaces the default overlay with the selected combat profile's.
fn place(
    tick: TickPresentation,
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    partial_tick: f32,
) -> Option<ActorRigPresentation> {
    let alpha = partial_tick.clamp(0.0, 1.0);
    let placement = sampled_rig_placement(
        rig,
        actor,
        alpha,
        [
            rig.scale,
            rig.axis_scale[0],
            rig.axis_scale[1],
            rig.axis_scale[2],
        ],
    )?;
    let mut presentation = tick.presentation;
    let submission = &mut presentation.submission;
    let identity = &mut submission.input.identity;
    identity.ingress_sequence = actor.spawn_revision.max(actor.movement_revision);
    identity.source_tick = actor.source_tick;
    identity.movement_revision = actor.movement_revision;
    if !identity.is_exact() {
        return None;
    }
    submission.world_from_actor = placement.world_from_model;
    submission.position_remainder = actor.interpolated_position_remainder(alpha);
    let bounds = actor_animation::actor_culling_bounds(
        submission.culling_bounds,
        actor,
        submission.culling_scale(),
    );
    submission.culling_bounds = placement.frame.culling_bounds(bounds);
    submission.overlay_rgba8 =
        crate::presentation::combat::overlay(actor, render_api::DEFAULT_COMBAT_VISUALS);
    present_thrown_trident(submission, actor);
    presentation.model_frame = placement.frame;
    presentation.world_yaw_degrees = placement.yaw;
    presentation.head_over_body = wrap_degrees(
        lerp_degrees(actor.previous_pose.head_yaw, actor.head_yaw, alpha) - placement.yaw,
    );
    Some(presentation)
}

/// Places authored frame scales with the actor's metadata scale, feet, facing and tilts in
/// the actor class's model frame.
pub(crate) fn sampled_rig_placement(
    rig: &ActorRigSnapshot<'_>,
    actor: &ActorSnapshot,
    alpha: f32,
    authored: [f32; 4],
) -> Option<RigPlacement> {
    let alpha = alpha.clamp(0.0, 1.0);
    let position = interpolated_position(actor, alpha)?;
    let yaw = if rig.placement_frame.placement() == Some(assets::placement::ActorYawFrame::Absolute)
    {
        0.0
    } else {
        actor
            .status
            .predicted_render_yaw
            .unwrap_or_else(|| lerp_degrees(rig.previous_body_yaw, rig.body_yaw, alpha))
    };
    let scale = authored[0] * actor.render_scale();
    if !yaw.is_finite()
        || !scale.is_finite()
        || scale <= 0.0
        || authored.iter().any(|x| !x.is_finite())
    {
        return None;
    }
    let frame = ModelFrame::of(actor);
    let world_from_model = glide_tilted(
        death_tilted(
            scaled_axes(
                boat_hurt_tilted(
                    frame.world_from_model(actor, alpha, position, yaw, scale, authored[2]),
                    actor,
                    alpha,
                ),
                [authored[1], authored[2], authored[3]],
            ),
            actor.death_rotation_progress(alpha),
        ),
        spin_rotation(actor, alpha).or_else(|| glide_rotation(actor, alpha)),
    );
    Some(RigPlacement {
        world_from_model,
        position,
        yaw,
        frame,
    })
}

pub fn local_diagnostic_presentation(
    actor_session_id: u64,
    dimension: i32,
    runtime_id: u64,
    pose_generation: PoseGeneration,
    position: [f32; 3],
    yaw_degrees: f32,
    pitch_degrees: f32,
) -> Option<ActorRigPresentation> {
    if actor_session_id == 0
        || runtime_id == 0
        || pose_generation.get() == 0
        || position.iter().any(|value| !value.is_finite())
        || !yaw_degrees.is_finite()
        || !pitch_degrees.is_finite()
    {
        return None;
    }
    let head_rotation = quaternion_from_euler_degrees([pitch_degrees, 0.0, 0.0]);
    let pivots = [
        [0.0, 1.75, 0.0],
        [0.0, 1.5, 0.0],
        [-0.3125, 1.375, 0.0],
        [-0.11875, 0.75, 0.0],
        [0.3125, 1.375, 0.0],
        [0.11875, 0.75, 0.0],
    ];
    let mut bones = pivots.map(|pivot| RenderBoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [pivot[0], pivot[1], pivot[2], 1.0],
        axis_scale: render_model::UNIT_AXIS_SCALE,
    });
    bones[0].rotation = head_rotation;
    Some(ActorRigPresentation {
        submission: ActorRigSubmission {
            material: Default::default(),
            culling_bounds: Default::default(),
            input: ActorRigRenderInput {
                identity: ActorRenderIdentity {
                    session_id: actor_session_id,
                    dimension,
                    runtime_id,
                    spawn_revision: std::num::NonZeroU64::new(actor_session_id)?,
                    ingress_sequence: pose_generation.get(),
                    source_tick: None,
                    movement_revision: pose_generation.get(),
                    pose_generation,
                    layer: render_model::ACTOR_LAYER_BODY,
                },
                rig: EntityRigId(u32::MAX),
                previous_bones: Arc::from(bones),
                current_bones: Arc::from(bones),
                completed_tick: pose_generation.get(),
                reset_generation: actor_session_id,
            },
            // Same facing convention as the driven rig so the pre-rig fallback and the rig agree.
            world_from_actor: rig_world_from_actor(position, yaw_degrees, 1.0),
            position_remainder: [0.0; 3],
            texture_layer: u32::MAX,
            route: ActorRigRoute::Diagnostic,
            tint: 0,
            uv_anim: render_model::IDENTITY_UV_ANIM,
            light: 0,
            overlay_rgba8: 0,
        },
        skin_rgba8: Some(default_actor_skin_rgba8()),
        artwork: None,
        authored_scale: 1.0,
        world_yaw_degrees: yaw_degrees,
        head_over_body: 0.0,
        model_frame: ModelFrame::Upright,
    })
}

pub fn local_actor_presentation_for_visibility(
    local_runtime_id: u64,
    visibility_runtime_id: u64,
    canonical: Option<ActorRigPresentation>,
    diagnostic: Option<ActorRigPresentation>,
    yaw_degrees: f32,
) -> Option<ActorRigPresentation> {
    if local_runtime_id == 0 || visibility_runtime_id != local_runtime_id {
        return None;
    }
    let diagnostic = diagnostic.filter(|presentation| {
        presentation.submission.input.identity.runtime_id == local_runtime_id
    })?;
    match canonical {
        Some(mut canonical)
            if canonical.submission.input.identity.runtime_id == local_runtime_id =>
        {
            // The body lags the view yaw as the rig's head does, so the head faces the view.
            let feet = diagnostic.submission.world_from_actor.map(|row| row[3]);
            let yaw = yaw_degrees - canonical.head_over_body;
            let (sine, cosine) = (yaw - canonical.world_yaw_degrees).to_radians().sin_cos();
            let old = canonical.submission.world_from_actor;
            let rows = &mut canonical.submission.world_from_actor;
            for axis in 0..3 {
                rows[0][axis] = cosine * old[0][axis] - sine * old[2][axis];
                rows[2][axis] = sine * old[0][axis] + cosine * old[2][axis];
                rows[axis][3] = feet[axis];
            }
            canonical.world_yaw_degrees = yaw;
            Some(canonical)
        }
        Some(_) => None,
        None => Some(diagnostic),
    }
}

/// Selects already-admitted bodies in the caller's priority order, nearest first, reserving the
/// local skin before bounded remote skins.
pub fn select_actor_presentations(
    local_runtime_id: u64,
    local_visible: bool,
    local: Option<ActorRigPresentation>,
    remotes: impl IntoIterator<Item = ActorRigPresentation>,
) -> ActorPresentationBatch {
    select_actor_presentations_for_view(local_runtime_id, local_visible, local, remotes, None)
}

pub fn select_actor_presentations_for_view(
    local_runtime_id: u64,
    local_visible: bool,
    local: Option<ActorRigPresentation>,
    remotes: impl IntoIterator<Item = ActorRigPresentation>,
    view: Option<ActorCullView>,
) -> ActorPresentationBatch {
    // The newest identity of each remote actor wins; equal identities keep the first.
    let remotes = remotes.into_iter();
    let capacity = remotes.size_hint().0;
    let mut latest = Vec::<ActorRigPresentation>::with_capacity(capacity);
    let mut index_of = bevy::platform::collections::HashMap::<u64, usize>::with_capacity(capacity);
    for remote in remotes {
        let identity = remote.submission.input.identity;
        if identity.runtime_id == 0 || identity.runtime_id == local_runtime_id {
            continue;
        }
        let index = *index_of.entry(identity.runtime_id).or_insert(latest.len());
        match latest.get_mut(index) {
            Some(known) if identity > known.submission.input.identity => *known = remote,
            Some(_) => {}
            None => latest.push(remote),
        }
    }

    let local = local_visible
        .then_some(local)
        .flatten()
        .filter(|local| local.submission.input.identity.runtime_id == local_runtime_id);
    let mut selected = Vec::with_capacity(latest.len() + usize::from(local.is_some()));
    if let Some(local) = local {
        selected.push(local);
    }
    for remote in latest {
        if remote.submission.route == ActorRigRoute::NoDraw {
            selected.push(remote);
            continue;
        }
        if !actor_rig_submission_is_visible(&remote.submission, view) {
            continue;
        }
        selected.push(remote);
    }

    let mut artwork = HashMap::with_capacity(selected.len());
    let mut skins = SkinAdmission::for_bodies(&selected);
    let mut submissions = Vec::with_capacity(selected.len());
    for mut presentation in selected {
        if presentation.submission.route == ActorRigRoute::NoDraw {
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        }
        if let Some(location) = presentation.artwork {
            artwork.insert(presentation.submission.input.identity, location);
            submissions.push(presentation.submission);
            continue;
        }
        let Some(skin) = presentation.skin_rgba8 else {
            presentation.submission.route = ActorRigRoute::NoDraw;
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        };
        let Some(layer) = skins.admit(&skin) else {
            presentation.submission.route = ActorRigRoute::NoDraw;
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        };
        presentation.submission.texture_layer = layer;
        submissions.push(presentation.submission);
    }
    ActorPresentationBatch {
        submissions,
        skin_layers: skins.layers,
        artwork,
    }
}

/// Appends the layers `layers_for` builds on each body already in the batch, reading the bodies
/// in place rather than from a copy. The callback also receives its runtime-skin admission.
pub fn attach_layers<Context>(
    batch: &mut ActorPresentationBatch,
    context: &mut Context,
    mut layers_for: impl for<'a> FnMut(
        &'a mut Context,
        &ActorRigSubmission,
        Option<bool>,
    ) -> &'a mut [crate::presentation::equipment::EquipmentPresentation],
) {
    for index in 0..batch.submissions.len() {
        let body = &batch.submissions[index];
        for layer in layers_for(context, body, batch.body_render_skin(body)) {
            batch
                .artwork
                .insert(layer.submission.input.identity, layer.location);
            batch.submissions.push(layer.submission.clone());
        }
    }
}

/// Lights each body at its collision-box endpoints; a body without solved light yet
/// keeps drawing unlit rather than black.
pub fn light_bodies(batch: &mut ActorPresentationBatch, stream: &chunk_pipeline::WorldStream) {
    for submission in &mut batch.submissions {
        if let Some((block, sky)) = body_light(submission, stream) {
            submission.light = render_model::pack_actor_light(block, sky);
        }
    }
}

/// The `(block, sky)` light a body draws with: its actor's collision-box endpoints at the
/// placed feet, or the feet alone without an actor. `None` while light is unsolved.
pub fn body_light(
    submission: &ActorRigSubmission,
    stream: &chunk_pipeline::WorldStream,
) -> Option<(u8, u8)> {
    let feet = submission.world_from_actor.map(|row| row[3]);
    stream
        .authority()
        .actor(submission.input.identity.runtime_id)
        .map_or_else(
            || stream.solved_light_at(feet),
            |actor| {
                let position = ModelFrame::of(actor).actor_position(&submission.world_from_actor);
                stream.actor_light_at(actor, position)
            },
        )
}

/// Places a rig-frame model, which faces -Z with its right side at +X, so it faces the
/// Minecraft `yaw_degrees` direction at `position`, scaled about the feet.
pub fn rig_world_from_actor(position: [f32; 3], yaw_degrees: f32, scale: f32) -> [[f32; 4]; 3] {
    let (sine, cosine) = yaw_degrees.to_radians().sin_cos();
    [
        [-cosine * scale, 0.0, sine * scale, position[0]],
        [0.0, scale, 0.0, position[1]],
        [-sine * scale, 0.0, -cosine * scale, position[2]],
    ]
}

/// Scales the model's own axes (`scaleX`, `scaleY`, `scaleZ`) about its feet.
fn scaled_axes(mut rows: [[f32; 4]; 3], axis_scale: [f32; 3]) -> [[f32; 4]; 3] {
    for row in &mut rows {
        for (value, scale) in row.iter_mut().zip(axis_scale) {
            *value *= scale;
        }
    }
    rows
}

/// Tips the rig sideways about its feet by `progress` of a right angle.
pub fn death_tilted(mut rows: [[f32; 4]; 3], progress: Option<f32>) -> [[f32; 4]; 3] {
    let Some(progress) = progress else {
        return rows;
    };
    let angle = progress.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    let (sine, cosine) = angle.sin_cos();
    for row in &mut rows {
        let (x, y) = (row[0], row[1]);
        row[0] = x * cosine + y * sine;
        row[1] = -x * sine + y * cosine;
    }
    rows
}

/// Vanilla's single-precision degree/radian factors for the glide tilt.
const DEGREES_TO_RADIANS: f32 = 0.017_453_292;
const RADIANS_TO_DEGREES: f32 = 57.295_776;
/// Cross products below this leave the gliding body unturned.
const GLIDE_TURN_DEAD_ZONE: f32 = 0.0625;

/// A spin pitches immediately along the view and rotates around the actor's own up axis.
pub fn spin_rotation(actor: &ActorSnapshot, alpha: f32) -> Option<[f32; 2]> {
    actor.is_spinning().then_some([
        -90.0 - actor.pitch,
        (actor.status.age_ticks as f32 + alpha) * -75.0,
    ])
}

/// A gliding actor's `[pitch, yaw]` body tilt in degrees: pitch eases in over its first ten
/// gliding ticks, and yaw turns it toward its horizontal motion.
#[must_use]
pub fn glide_rotation(actor: &ActorSnapshot, alpha: f32) -> Option<[f32; 2]> {
    if !actor.is_gliding() {
        return None;
    }
    let ticks = actor.status.fall_fly_ticks as f32 + alpha;
    let ease = ticks * ticks / 100.0;
    let ease = if ease > 1.0 { 1.0 } else { ease.max(0.0) };
    Some([(-90.0 - actor.pitch) * ease, glide_turn(actor, alpha)])
}

/// Signed angle from the interpolated view to the horizontal motion, without normalising the
/// view's own horizontal length, as vanilla measures it.
fn glide_turn(actor: &ActorSnapshot, alpha: f32) -> f32 {
    let lerp = |previous: f32, current: f32| {
        let wrapped = (current - previous + 180.0) % 360.0;
        let wrapped = if wrapped < 0.0 {
            wrapped + 360.0
        } else {
            wrapped
        };
        (wrapped - 180.0) * alpha + previous
    };
    let yaw = lerp(actor.previous_pose.yaw, actor.yaw);
    let pitch = lerp(actor.previous_pose.pitch, actor.pitch);
    let yaw_angle = f64::from(-std::f32::consts::PI - yaw * DEGREES_TO_RADIANS);
    let horizontal = -(sim::minecraft_cos(f64::from(-(pitch * DEGREES_TO_RADIANS))) as f32);
    let view_z = sim::minecraft_cos(yaw_angle) as f32 * horizontal;
    let view_x = horizontal * sim::minecraft_sin(yaw_angle) as f32;
    let [delta_x, _, delta_z] = actor.native_velocity();
    let motion = delta_z * delta_z + delta_x * delta_x;
    if view_z * view_z + view_x * view_x <= 0.0 || motion <= 0.0 {
        return 0.0;
    }
    let cross = view_z * delta_x - view_x * delta_z;
    let side = if cross.abs() < GLIDE_TURN_DEAD_ZONE {
        0.0
    } else {
        cross.signum()
    };
    let turn = ((view_z * delta_z + view_x * delta_x) / motion.sqrt()).acos() * side;
    // Rounding can push the cosine just past one; that frame keeps the body unturned.
    if turn.is_finite() {
        turn * RADIANS_TO_DEGREES
    } else {
        0.0
    }
}

/// Pitches the rig about its feet, then turns it about its own up axis.
pub fn glide_tilted(mut rows: [[f32; 4]; 3], rotation: Option<[f32; 2]>) -> [[f32; 4]; 3] {
    let Some([pitch, yaw]) = rotation else {
        return rows;
    };
    let (sine, cosine) = (pitch * DEGREES_TO_RADIANS).sin_cos();
    for row in &mut rows {
        let (y, z) = (row[1], row[2]);
        row[1] = y * cosine + z * sine;
        row[2] = -y * sine + z * cosine;
    }
    let (sine, cosine) = (yaw * DEGREES_TO_RADIANS).sin_cos();
    for row in &mut rows {
        let (x, z) = (row[0], row[2]);
        row[0] = x * cosine - z * sine;
        row[2] = x * sine + z * cosine;
    }
    rows
}

fn interpolated_position(actor: &ActorSnapshot, partial_tick: f32) -> Option<[f32; 3]> {
    Some(actor.interpolated_position(partial_tick)?.into_inner())
}

pub(crate) fn lerp_degrees(start: f32, end: f32, alpha: f32) -> f32 {
    wrap_degrees(start + wrap_degrees(end - start) * alpha)
}

pub(crate) fn wrap_degrees(degrees: f32) -> f32 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

fn quaternion_from_euler_degrees(rotation: [f32; 3]) -> [f32; 4] {
    let [x, y, z] = rotation.map(|value| value.to_radians() * 0.5);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    [
        sx * cy * cz - cx * sy * sz,
        cx * sy * cz + sx * cy * sz,
        cx * cy * sz - sx * sy * cz,
        cx * cy * cz + sx * sy * sz,
    ]
}

fn player_route_and_skin(
    actor: &ActorSnapshot,
    profile: Option<&PlayerProfile>,
    fallback: EntityRigFallback,
) -> (ActorRigRoute, Option<SkinRgba8>) {
    let ActorKind::Player { .. } = &actor.kind else {
        return (ActorRigRoute::NoDraw, None);
    };
    let route = match fallback {
        EntityRigFallback::Skip => ActorRigRoute::Compiled,
        EntityRigFallback::GeometryOnly => ActorRigRoute::StaticFallback,
        EntityRigFallback::Diagnostic => ActorRigRoute::Diagnostic,
    };
    (route, Some(player_skin(actor, profile)))
}

/// The native-sized skin a player's body draws with.
pub(crate) fn player_skin(actor: &ActorSnapshot, profile: Option<&PlayerProfile>) -> SkinRgba8 {
    profile
        .filter(|profile| profile.unique_id == actor.unique_id)
        .and_then(|profile| match &profile.skin {
            PlayerSkin::Standard(skin) => {
                render_model::prepare_actor_skin_cached(&ActorSkinPixels {
                    width: skin.width,
                    height: skin.height,
                    rgba8: skin.rgba8.clone(),
                })
            }
            PlayerSkin::Unavailable(_) => None,
        })
        .unwrap_or_else(default_actor_skin_rgba8)
}

#[cfg(test)]
mod glide_tests;

#[cfg(test)]
mod selection_tests;

#[cfg(test)]
mod sampled_scale_tests;

#[cfg(test)]
mod death_tests;

#[cfg(test)]
mod skin_dedupe_tests {
    use super::*;

    fn remote(runtime_id: u64, skin: SkinRgba8) -> ActorRigPresentation {
        let mut presentation = local_diagnostic_presentation(
            7,
            0,
            runtime_id,
            render_api::PoseGeneration::new(5),
            [0.0, 64.0, 0.0],
            0.0,
            0.0,
        )
        .expect("finite carrier converts");
        presentation.skin_rgba8 = Some(skin);
        presentation
    }

    /// Equal texels in distinct allocations share one layer; different texels never do.
    #[test]
    fn skins_share_a_layer_only_when_their_texels_match() {
        let texels = |value: u8| vec![value; 4096];
        let batch = select_actor_presentations(
            99,
            false,
            None,
            [1, 2, 1, 2, 3]
                .into_iter()
                .enumerate()
                .map(|(index, value)| remote(index as u64 + 1, texels(value).into())),
        );
        let layers = batch
            .submissions
            .iter()
            .map(|submission| submission.texture_layer)
            .collect::<Vec<_>>();
        assert_eq!(layers, [0, 1, 0, 1, 2]);
        assert_eq!(batch.skin_layers.len(), 3);
        for (layer, value) in batch.skin_layers.iter().zip([1, 2, 3]) {
            assert_eq!(&**layer, texels(value).as_slice());
        }
    }
}

#[cfg(test)]
mod layer_pass_tests {
    use super::*;

    /// Layer builders read the batch's own bodies: a copied body would hold a second reference
    /// to its bone allocations.
    #[test]
    fn attach_layers_never_copies_a_body() {
        let mut batch = select_actor_presentations(
            99,
            false,
            None,
            (1..=3).map(|runtime_id| {
                local_diagnostic_presentation(
                    7,
                    0,
                    runtime_id,
                    render_api::PoseGeneration::new(5),
                    [0.0, 64.0, 0.0],
                    0.0,
                    0.0,
                )
                .expect("finite carrier converts")
            }),
        );
        let mut visited = Vec::new();
        attach_layers(&mut batch, &mut visited, |visited, body, _| {
            visited.push((
                body.input.identity.runtime_id,
                Arc::strong_count(&body.input.previous_bones),
                Arc::strong_count(&body.input.current_bones),
            ));
            &mut []
        });
        assert_eq!(visited, [(1, 1, 1), (2, 1, 1), (3, 1, 1)]);
    }
}

#[cfg(test)]
#[path = "actors/native_skin_tests.rs"]
mod native_skin_tests;

#[cfg(test)]
#[path = "actors/placement_frame_tests.rs"]
mod placement_frame_tests;

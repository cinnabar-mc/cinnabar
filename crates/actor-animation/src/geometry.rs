mod checkpoint;
pub(super) use checkpoint::GeometryCheckpoint;

use super::{evaluation::Evaluator, *};
use assets::{EntityControllerAnimationTarget, EntityGeometryBone};

impl<'a> ActorRigSnapshot<'a> {
    /// Resolves the rig's geometry in its owning vanilla or session-pack catalog.
    pub fn geometry_source(&self) -> Option<(&'a RuntimeEntityAssets, usize)> {
        let assets = self.animation_variables.asset_catalog()?;
        let binding = self
            .rig
            .0
            .checked_sub(assets::PACK_RIG_ID_BASE)
            .unwrap_or(self.rig.0);
        let geometry = assets.rig_geometries().get(binding as usize)?.geometry;
        Some((assets, geometry as usize))
    }
}

#[cfg(test)]
#[path = "geometry/fixtures.rs"]
mod fixtures;
#[cfg(test)]
#[path = "geometry/horse_tests.rs"]
mod horse_tests;
#[cfg(test)]
#[path = "geometry/inherited_cubes_tests.rs"]
mod inherited_cubes_tests;
#[cfg(test)]
#[path = "geometry/large_rig_tests.rs"]
mod large_rig_tests;
#[cfg(test)]
#[path = "geometry/pig_tests.rs"]
mod pig_tests;
#[cfg(test)]
#[path = "geometry/pinned_baby_tests.rs"]
mod pinned_baby_tests;

pub(super) fn resolve_binding(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    actor: &dyn AnimatedActor,
    completed_tick: u64,
    rig_binding: usize,
) -> Option<ActorRigState> {
    let rig = &assets.rig_bindings()[rig_binding];
    let first = rig.first_geometry as usize;
    let end = first.checked_add(rig.geometry_count as usize)?;
    let candidates = assets.rig_geometries().get(first..end)?;
    candidates.first()?;
    let mut world_left = MAX_MOLANG_OPS_PER_ACTOR_TICK;
    let mut budget = EvalBudget {
        actor_left: MAX_MOLANG_OPS_PER_ACTOR_TICK,
        world_left: &mut world_left,
        work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
        used: 0,
        stack: OperandStack::lease(),
        static_draw: None,
    };
    let placement_frame = match actor.entity_fact().placement {
        assets::placement::EntityPlacementFrame::Unresolved => rig.placement_frame,
        resolved => resolved,
    };
    let mut candidate_offset = 0;
    let input = ActorTickInput {
        placement_frame,
        position: actor.position(),
        velocity: actor.velocity(),
        on_ground: actor.on_ground(),
        body_yaw: actor.body_yaw(),
        yaw: actor.yaw(),
        head_yaw: actor.head_yaw(),
        pitch: actor.pitch(),
        ..ActorTickInput::default()
    };
    let context = ActorTickContext::default();
    let evaluator = Evaluator {
        assets,
        pack: false,
        layout,
        program: None,
        actor,
        input: &input,
        context: &context,
        anim_tick: 0,
        anim_time: None,
        swell_amount: None,
        frame: None,
        presentation_alpha: None,
        query_history: None,
        life_tick: 0,
        finished: (false, false),
        state_time: 0.0,
        rest_pivots: None,
        bones: &[],
        bone_names: &[],
        camera_read: None,
    };
    let random_seed = actor.runtime_id() ^ actor.spawn_revision().rotate_left(32);
    let mut variables = layout.fresh(random_seed);
    let selectable = if keeps_default_geometry(assets, rig_binding, actor) {
        0
    } else {
        candidates.len()
    };
    for (offset, candidate) in candidates.iter().enumerate().take(selectable).skip(1) {
        let selected = evaluator
            .run(
                candidate.condition? as usize,
                &mut variables,
                0.0,
                &mut budget,
            )
            .ok()?;
        if selected.truthy() {
            candidate_offset = offset;
            break;
        }
    }
    let geometry_binding = first + candidate_offset;
    let plan = layout.rig_plan(assets, rig_binding, geometry_binding)?;
    let bones = plan.bones.to_vec();
    let bone_names = plan.names.to_vec();
    let current = plan.rest.to_vec();
    let head_rotation = HeadRotation::rest(actor, &bones, &bone_names);
    let controllers = plan.controllers.to_vec();
    let mut motion = MotionState::spawn(actor.body_yaw(), actor.head_yaw());
    motion.horse = super::horse::AnimationState::new(random_seed);
    let may_sample_camera = plan.camera;
    let samples_swing_poses = plan.swing;
    // Live camera, swing and authored motion inputs need retained tick endpoints.
    let motion_sampling = (may_sample_camera
        || samples_swing_poses
        || render_frame::sampling::needs_motion_sampling(assets, rig_binding)
        || actor.is_creeper()
        || matches!(actor.kind(), ActorKind::Player { .. }))
    .then(|| layout.motion_plan(assets, rig_binding, geometry_binding, &controllers, &[]));
    Some(ActorRigState {
        scratch: Default::default(),
        parent_setups: None,
        placement_frame,
        pack: false,
        // The renderer needs the resolved geometry candidate, not only the
        // entity-level binding that may contain several candidates.
        rig: EntityRigId(geometry_binding as u32),
        rig_binding,
        geometry_binding,
        bones,
        composition: Arc::clone(&plan.composition),
        bone_names,
        attachment_bindings: Arc::clone(&plan.attachments),
        channel_bindings: Arc::clone(&plan.channels),
        render: Vec::new(),
        visibility: RenderVisibility::default(),
        may_use_occlusion_bypass_material: plan.occlusion_bypass,
        scale: None,
        held_item_scale: None,
        layer_models: rest_pivots::LayerModels {
            catalog: layout.plans.identity(),
            bounds: plan.bounds,
            skeletons: plan.skeletons.iter().cloned().collect(),
            rest_pivots: Arc::clone(&plan.rest_pivots),
        },
        controllers,
        server_animations: Vec::new(),
        previous: current.clone(),
        ui_pose: None,
        ui_animation: None,
        paper_doll_animation: None,
        view_context: None,
        rest: current.clone(),
        rest_completed_tick: 0,
        rest_reset_generation: 0,
        rest_reset_pending: false,
        current,
        head_rotation,
        reset_generation: 0,
        reset_pending: false,
        lifetime_epoch: completed_tick,
        animation_epoch: completed_tick,
        completed_tick,
        fallback: rig.fallback,
        history: VecDeque::with_capacity(MAX_ACTOR_ACTION_HISTORY),
        presentation_seeded: false,
        presentation_revision: Default::default(),
        query_context: ActorTickContext::default(),
        equipped_main: Default::default(),
        equipped_off: Default::default(),
        // Vanilla starts both offhand observations at zero.
        off_hand_animation: [ItemAnimationState {
            attack_time: 0.0,
            arm_height: 0.0,
        }; 2],
        skin: Default::default(),
        variables,
        replay: None,
        complete_spear_variables: super::spear::needs_completion(
            assets,
            rig_binding,
            actor.entity_fact().native_class,
        ),
        samples_render_frames: plan.frames,
        may_sample_camera,
        presentation_expressions: plan.presentation,
        samples_swing_poses,
        motion_sampling,
        render_frame: None,
        clips: Default::default(),
        initialized: false,
        culled: false,
        java: super::java::JavaMotionState::spawn(actor.body_yaw()),
        local_swing: None,
        motion,
    })
}

/// Whether a rig stays on its description's default geometry instead of following the geometry
/// one render controller selects. A player's skin replaces that default model, so the player's
/// own rig keeps it; every controller that selects another model draws it as its own layer,
/// posed by bone name, as vanilla draws each passing controller's geometry.
fn keeps_default_geometry(
    assets: &RuntimeEntityAssets,
    rig_binding: usize,
    actor: &dyn AnimatedActor,
) -> bool {
    matches!(actor.kind(), ActorKind::Player { .. })
        && assets
            .rig_bindings()
            .get(rig_binding)
            .and_then(|rig| assets.symbols().get(rig.entity_symbol as usize))
            .is_some_and(|symbol| symbol.kind == EntityAssetKind::Entity)
}

/// Adds one runtime state per controller reachable from a rig root, each once.
pub(super) fn collect_controllers(
    assets: &RuntimeEntityAssets,
    controller: usize,
    depth: usize,
    output: &mut Vec<ControllerState>,
) -> Option<()> {
    if depth >= assets::MAX_ENTITY_CONTROLLER_NESTING {
        return None;
    }
    if output
        .iter()
        .any(|runtime| runtime.controller == controller)
    {
        return Some(());
    }
    let compiled = assets.controllers().get(controller)?;
    output.push(ControllerState {
        controller,
        state: compiled.initial_state,
        active: false,
        entered_tick: 0,
        blend_from: None,
    });
    let states = assets.controller_states().get(
        compiled.first_state as usize
            ..compiled.first_state as usize + compiled.state_count as usize,
    )?;
    for state in states {
        let animations = assets.controller_animations().get(
            state.first_animation as usize
                ..state.first_animation as usize + state.animation_count as usize,
        )?;
        for animation in animations {
            if let EntityControllerAnimationTarget::Controller(nested) = animation.target {
                collect_controllers(assets, nested as usize, depth + 1, output)?;
            }
        }
    }
    Some(())
}

pub(super) fn resolve_bones(
    assets: &RuntimeEntityAssets,
    geometry_index: usize,
) -> Option<(Vec<RuntimeBone>, Vec<Box<str>>)> {
    skeleton(&merged_bones(assets, geometry_index)?)
}

/// Bone defaults of a geometry and its ancestors, in skeleton order.
pub(super) fn merged_bones(
    assets: &RuntimeEntityAssets,
    geometry_index: usize,
) -> Option<Vec<EntityGeometryBone>> {
    let parents = assets.geometry_parents();
    let mut chain = Vec::new();
    let mut current = geometry_index;
    for _ in 0..=parents.len() {
        chain.push(current);
        let Some(parent) = parents.get(current).copied().flatten() else {
            break;
        };
        current = parent;
    }
    if chain
        .last()
        .and_then(|index| parents.get(*index))
        .copied()
        .flatten()
        .is_some()
    {
        return None;
    }
    chain.reverse();
    let mut merged: Vec<EntityGeometryBone> = Vec::new();
    for index in chain {
        for child in assets.geometries().get(index)?.bones.iter() {
            if let Some(existing) = merged
                .iter_mut()
                .find(|bone| bone.name.eq_ignore_ascii_case(&child.name))
            {
                overlay_bone(existing, child);
            } else {
                if merged.len() >= MAX_RUNTIME_BONES_PER_RIG {
                    return None;
                }
                merged.push(bone_metadata(child));
            }
        }
    }
    Some(merged)
}

#[cfg(test)]
thread_local! {
    static MERGED_BONE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Position of bone `name` in the skeleton [`resolve_bones`] builds for `geometry`: ancestors'
/// bones first, each name once, ignoring ASCII case. Reads the catalog in place, so per-frame
/// lookups allocate nothing.
pub(crate) fn merged_bone_index(
    assets: &RuntimeEntityAssets,
    geometry: usize,
    name: &str,
) -> Option<usize> {
    #[cfg(test)]
    MERGED_BONE_LOOKUPS.set(MERGED_BONE_LOOKUPS.get() + 1);
    let parents = assets.geometry_parents();
    let ancestor = |steps: usize| {
        (0..steps).try_fold(geometry, |index, _| parents.get(index).copied().flatten())
    };
    let mut depth = 0;
    while ancestor(depth + 1).is_some() {
        depth += 1;
        if depth > parents.len() {
            return None;
        }
    }
    let bones = |level: usize| {
        ancestor(depth - level)
            .and_then(|index| assets.geometries().get(index))
            .map(|geometry| geometry.bones.as_ref())
            .unwrap_or_default()
    };
    let mut next = 0;
    for level in 0..=depth {
        let current = bones(level);
        for (position, bone) in current.iter().enumerate() {
            let same = |other: &EntityGeometryBone| other.name.eq_ignore_ascii_case(&bone.name);
            if (0..level).any(|earlier| bones(earlier).iter().any(same))
                || current[..position].iter().any(same)
            {
                continue;
            }
            if next >= MAX_RUNTIME_BONES_PER_RIG {
                return None;
            }
            if bone.name.eq_ignore_ascii_case(name) {
                return Some(next);
            }
            next += 1;
        }
    }
    None
}

/// Runtime bones and lowercase names of a merged bone list; parents must resolve by name.
pub(super) fn skeleton(merged: &[EntityGeometryBone]) -> Option<(Vec<RuntimeBone>, Vec<Box<str>>)> {
    if merged.len() > MAX_RUNTIME_BONES_PER_RIG {
        return None;
    }
    let names = merged
        .iter()
        .map(|bone| bone.name.to_ascii_lowercase().into_boxed_str())
        .collect();
    let bones = merged
        .iter()
        .map(|bone| {
            let parent = bone.parent.as_ref().map(|name| {
                merged
                    .iter()
                    .position(|candidate| candidate.name.eq_ignore_ascii_case(name))
            });
            Some(RuntimeBone {
                parent: match parent {
                    Some(Some(index)) => Some(index),
                    Some(None) => return None,
                    None => None,
                },
                pivot: mirror_x(scalars(bone.pivot.as_ref())),
                rotation: scalars(bone.rotation.as_ref()),
                has_binding_expression: bone.binding.is_some(),
                attachable_root: AttachableRootFrame::Actor,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some((bones, names))
}

// A skeleton consumes only bone defaults. Never copy or accumulate mesh payloads while
// following an inheritance chain; mesh resolution has its own cumulative cube budget.
fn bone_metadata(bone: &EntityGeometryBone) -> EntityGeometryBone {
    EntityGeometryBone {
        locators: bone.locators.clone(),
        name: bone.name.clone(),
        parent: bone.parent.clone(),
        pivot: bone.pivot,
        rotation: bone.rotation,
        bind_pose_rotation: bone.bind_pose_rotation,
        mirror: bone.mirror,
        inflate: bone.inflate,
        never_render: bone.never_render,
        reset: bone.reset,
        binding: bone.binding.clone(),
        texture_meshes: Box::default(),
        poly_mesh: None,
        cubes: Box::default(),
    }
}

fn overlay_bone(base: &mut EntityGeometryBone, child: &EntityGeometryBone) {
    if child.binding.is_some() {
        base.binding.clone_from(&child.binding);
    }
    if child.parent.is_some() {
        base.parent.clone_from(&child.parent);
    }
    if child.pivot.is_some() {
        base.pivot = child.pivot;
    }
    if child.rotation.is_some() {
        base.rotation = child.rotation;
    }
    if child.bind_pose_rotation.is_some() {
        base.bind_pose_rotation = child.bind_pose_rotation;
    }
    if child.mirror.is_some() {
        base.mirror = child.mirror;
    }
    if child.inflate.is_some() {
        base.inflate = child.inflate;
    }
    if child.never_render.is_some() {
        base.never_render = child.never_render;
    }
    if child.reset.is_some() {
        base.reset = child.reset;
    }
}

/// Maps authored geometry coordinates into the rig frame, whose X axis is mirrored.
fn mirror_x(point: [f32; 3]) -> [f32; 3] {
    [-point[0], point[1], point[2]]
}

fn scalars(values: Option<&[assets::EntityGeometryScalar; 3]>) -> [f32; 3] {
    values.map_or([0.0; 3], |values| values.map(|value| value.get()))
}

/// Re-evaluates a multi-geometry rig's candidate conditions and, when another candidate now
/// holds (a baby grows up, a sheep is sheared), swaps the rig's bones and controllers to it.
pub(super) fn reselect_geometry(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    state: &mut ActorRigState,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    budget: &mut EvalBudget<'_>,
) {
    let _ = reselect_geometry_with_checkpoint(
        assets,
        layout,
        state,
        actor,
        context,
        budget,
        GeometrySelectionMode::Live,
    );
}

/// Retains replaced geometry buffers only when a provisional attachable selects another model.
pub(super) fn reselect_geometry_preview(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    state: &mut ActorRigState,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    budget: &mut EvalBudget<'_>,
) -> Option<GeometryCheckpoint> {
    reselect_geometry_with_checkpoint(
        assets,
        layout,
        state,
        actor,
        context,
        budget,
        GeometrySelectionMode::Preview,
    )
}

/// Reselects late local geometry from the original authored variables of this completed tick.
pub(super) fn reselect_geometry_replay(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    state: &mut ActorRigState,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    budget: &mut EvalBudget<'_>,
    tick: u64,
) {
    let _ = reselect_geometry_with_checkpoint(
        assets,
        layout,
        state,
        actor,
        context,
        budget,
        GeometrySelectionMode::Replay(tick),
    );
}

#[derive(Clone, Copy)]
enum GeometrySelectionMode {
    Live,
    Preview,
    Replay(u64),
}

/// Shares normal geometry selection while optionally preserving its replaced state.
fn reselect_geometry_with_checkpoint(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    state: &mut ActorRigState,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    budget: &mut EvalBudget<'_>,
    mode: GeometrySelectionMode,
) -> Option<GeometryCheckpoint> {
    let rig = assets.rig_bindings().get(state.rig_binding)?;
    if rig.geometry_count < 2 || keeps_default_geometry(assets, state.rig_binding, actor) {
        return None;
    }
    let first = rig.first_geometry as usize;
    let candidates = assets
        .rig_geometries()
        .get(first..first + usize::from(rig.geometry_count))?;
    let input = state.history.back().copied()?;
    let evaluator = Evaluator {
        assets,
        pack: state.pack,
        layout,
        program: None,
        actor,
        input: &input,
        context,
        anim_tick: 0,
        anim_time: None,
        swell_amount: None,
        frame: None,
        presentation_alpha: None,
        query_history: None,
        life_tick: 0,
        finished: (false, false),
        state_time: 0.0,
        rest_pivots: Some(&state.layer_models.rest_pivots),
        bones: state.posed_bones(),
        bone_names: state.posed_bone_names(),
        camera_read: None,
    };
    let replay = match mode {
        GeometrySelectionMode::Replay(tick) => state.replay_at(tick),
        GeometrySelectionMode::Live | GeometrySelectionMode::Preview => None,
    };
    let mut variables = replay
        .map_or(&state.variables, |replay| &replay.variables)
        .clone();
    let mut selected = first;
    for (offset, candidate) in candidates.iter().enumerate().skip(1) {
        let condition = candidate.condition?;
        match evaluator.run(condition as usize, &mut variables, 0.0, budget) {
            Ok(value) if value.truthy() => {
                selected = first + offset;
                break;
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    if selected == state.geometry_binding {
        return None;
    }
    let plan = layout.rig_plan(assets, state.rig_binding, selected)?;
    let bones = plan.bones.to_vec();
    let bone_names = plan.names.to_vec();
    let pose = plan.rest.to_vec();
    let controllers = plan.controllers.to_vec();
    let rig_id = if state.pack {
        assets::PACK_RIG_ID_BASE.checked_add(selected as u32)
    } else {
        Some(selected as u32)
    };
    let rig_id = rig_id?;
    let checkpoint =
        matches!(mode, GeometrySelectionMode::Preview).then(|| GeometryCheckpoint::capture(state));
    state.rig = EntityRigId(rig_id);
    state.may_sample_camera = plan.camera;
    state.presentation_expressions = plan.presentation;
    state.samples_swing_poses = plan.swing;
    state.motion_sampling = (state.may_sample_camera
        || state.samples_swing_poses
        || render_frame::sampling::needs_motion_sampling(assets, state.rig_binding)
        || actor.is_creeper()
        || matches!(actor.kind(), ActorKind::Player { .. }))
    .then(|| {
        layout.motion_plan(
            assets,
            state.rig_binding,
            selected,
            &controllers,
            &super::server_animation::dependency_clips(assets, selected, &state.server_animations),
        )
    });
    state.samples_render_frames = plan.frames;
    state.geometry_binding = selected;
    state.bones = bones;
    state.composition = Arc::clone(&plan.composition);
    state.bone_names = bone_names;
    state.channel_bindings = Arc::clone(&plan.channels);
    state.attachment_bindings = Arc::clone(&plan.attachments);
    state.layer_models.rest_pivots = Arc::clone(&plan.rest_pivots);
    state.controllers = controllers;
    state.head_rotation = HeadRotation::rest(actor, &state.bones, &state.bone_names);
    state.reset_to_skeleton(pose);
    checkpoint
}

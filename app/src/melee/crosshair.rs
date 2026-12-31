use actor_animation::ActorLifetimeId;
use bevy::{
    platform::{collections::HashMap, hash::RandomState},
    prelude::Quat,
};
use client_presentation::{
    aim_assist::{AimAssistTarget, TargetKind},
    local_player::InteractionOriginSnapshot,
};
use client_world::Observed;
use gameplay::melee::{
    ActorHit, Crosshair, TargetRange, classify, pick_distance, pick_observed_actors,
};
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::{ops::Range, sync::Arc};

use super::MeleeContext;
use crate::interaction_override::{block_pick_reach, effective_reach};
use gameplay::mining::{
    creative_reach, hand_interaction_selection, protocol_input_mode, survival_reach,
};
use session_world::interaction_authority::{
    BlockRayUnavailable, observe_nearest_block_ray, ray_is_current,
};

/// Attaches a frozen pick only to actor attacks built from that pick.
pub(crate) fn capture_packets(
    mut packets: Vec<protocol::Packet>,
    state: Option<protocol::capture::PickState>,
) -> Vec<protocol::Packet> {
    if let Some(state) = state {
        for packet in &mut packets {
            if protocol::is_actor_attack(packet) {
                packet.capture_pick(state);
            }
        }
    }
    packets
}

/// Numeric input identity at the transaction or publication boundary.
pub(super) fn capture_identity(context: &MeleeContext) -> [u64; 2] {
    context.input.snapshot().map_or([0; 2], |input| {
        [
            input.authority_generation.get().get(),
            input.frame_sequence.get(),
        ]
    })
}

/// One actor's identity and its ordered boxes in the frame's geometry buffer.
#[derive(Clone)]
struct FrameActor {
    identity: ActorLifetimeId,
    pick_radius: f32,
    boxes: Range<usize>,
}

/// The store stamps snapshot mutations and changes to iteration order, including bulk motion.
#[derive(Clone, Copy, PartialEq, Eq)]
struct GeometryKey {
    revision: u64,
    session: u64,
    dimension: i32,
    local: u64,
}

/// Only a ray that intersected no published box can bypass live admission.
#[derive(Clone, Copy, PartialEq, Eq)]
struct EmptyRay {
    origin: [u32; 3],
    direction: [u32; 3],
    reach: u64,
}

impl EmptyRay {
    /// Exact input bits keep even signed zero distinct at the slab boundary.
    fn new(origin: [f32; 3], direction: [f32; 3], reach: f64) -> Self {
        Self {
            origin: origin.map(f32::to_bits),
            direction: direction.map(f32::to_bits),
            reach: reach.to_bits(),
        }
    }
}

/// Published picking inputs contain no hit, classification or admission result.
#[derive(Default, Clone)]
struct Frame {
    origin: InteractionOriginSnapshot,
    pick_position: Option<[f32; 3]>,
    action_rotation: Option<Quat>,
    position_authority: PositionAuthorityGeneration,
    completed: bool,
    geometry: Option<GeometryKey>,
    empty_ray: std::sync::OnceLock<EmptyRay>,
    actors: Vec<FrameActor>,
    /// Indexed like `actors` only while tracing. Ordinary picks never copy diagnostic payloads.
    actor_captures: Vec<protocol::capture::PickState>,
    index: HashMap<u64, usize, RandomState>,
    boxes: Vec<Observed<([f32; 3], [f32; 3])>>,
    assisted: Option<AimAssistTarget>,
    capture: Option<protocol::capture::PickState>,
}

impl Frame {
    /// The picker calls lookup after intersection, before live eligibility. A rejected
    /// candidate still forces the next scan because eligibility can change independently.
    fn scan_boxes(
        &self,
        key: EmptyRay,
        scan: impl FnOnce(&std::cell::Cell<bool>) -> Option<ActorHit>,
    ) -> Option<ActorHit> {
        if self.empty_ray.get() == Some(&key) {
            return None;
        }
        let intersected = std::cell::Cell::new(false);
        let hit = scan(&intersected);
        if hit.is_none() && !intersected.get() {
            let _ = self.empty_ray.set(key);
        }
        hit
    }

    /// Retains the action ray independently of the remote actor step.
    fn publish_ray(
        &mut self,
        context: &MeleeContext,
        position_authority: PositionAuthorityGeneration,
    ) {
        self.completed = false;
        self.origin.clone_from(&context.origin);
        if let Some(saved) = self.empty_ray.get()
            && let Some(ray) = self.origin.outbound_ray()
            && (saved.origin != ray.origin().to_array().map(f32::to_bits)
                || saved.direction != ray.direction().to_array().map(f32::to_bits))
        {
            self.empty_ray.take();
        }
        self.pick_position = context
            .physics
            .as_deref()
            .and_then(|physics| physics.network_position());
        // A finger aims past the assisted target, so nothing turns or picks toward it.
        let finger = self
            .origin
            .outbound_ray()
            .is_some_and(client_presentation::local_player::FrozenInteractionOrigin::freeform);
        self.action_rotation = (!finger)
            .then(|| {
                client_interaction::camera::aim_assist::action_rotation(
                    &context.aim,
                    &context.camera,
                )
            })
            .flatten();
        self.position_authority = position_authority;
        self.assisted = context.aim.target.filter(|_| !finger);
        let trace = context.network.pick_trace().map(AsRef::as_ref);
        self.capture = trace.map(|_| protocol::capture::PickState {
            pick_frame: capture_identity(context),
            ..Default::default()
        });
    }

    /// Supplies immediate geometry when a pick cannot use a completed frame.
    fn publish_current_actors(&mut self, context: &MeleeContext) {
        if let Some(stream) = context.client_world.stream() {
            self.publish_actors(stream, context.network.pick_trace().map(AsRef::as_ref));
        } else {
            self.geometry = None;
            self.actors.clear();
            self.actor_captures.clear();
            self.index.clear();
            self.boxes.clear();
        }
    }

    /// Retains completed actor geometry and its diagnostics without changing the camera ray.
    fn publish_actors(
        &mut self,
        stream: &chunk_pipeline::WorldStream,
        trace: Option<&protocol::capture::PickTrace>,
    ) {
        self.capture = self.capture.and_then(|mut state| {
            let trace = trace?;
            (state.remote_tick, state.frame_alpha) = trace.clock();
            state.applied_sequence = trace.packet_sequence(stream.committed_sequence());
            Some(state)
        });
        self.actor_captures.clear();
        let world = stream.authority();
        let key = GeometryKey {
            revision: world.actor_store_revision(),
            session: world.actor_session_id(),
            dimension: stream.current_dimension(),
            local: stream.local_player_runtime_id(),
        };
        // Tracing also publishes per-frame clock and packet diagnostics.
        if trace.is_none() && self.geometry == Some(key) {
            return;
        }
        self.empty_ray.take();
        self.geometry = Some(key);
        self.boxes.clear();
        let mut count = 0;
        let mut changed = false;
        for actor in world.remote_actors() {
            let start = self.boxes.len();
            self.boxes.extend(world.pick_hit_boxes(actor));
            let retained = FrameActor {
                identity: ActorLifetimeId {
                    session_id: key.session,
                    dimension: key.dimension,
                    runtime_id: actor.runtime_id,
                    spawn_revision: actor.spawn_revision,
                },
                pick_radius: actor.entity_fact.pick_radius,
                boxes: start..self.boxes.len(),
            };
            // Only the runtime ID order determines the index. Refresh even a reused ID's
            // lifetime, boxes and motion when rebuilding.
            if let Some(slot) = self.actors.get_mut(count) {
                changed |= slot.identity.runtime_id != actor.runtime_id;
                *slot = retained;
            } else {
                self.actors.push(retained);
                changed = true;
            }
            count += 1;
            if let Some(mut state) = self.capture {
                let trace = trace.expect("capture publication");
                state.target = actor.runtime_id;
                state.last_movement_sequence = trace.packet_sequence(actor.movement_revision);
                (
                    state.previous_position,
                    state.current_position,
                    state.interpolation_steps,
                ) = world.pick_motion(actor);
                self.actor_captures.push(state);
            }
        }
        if let Some(trace) = trace {
            trace.retire(stream.committed_sequence());
        }
        if !changed && count == self.actors.len() {
            return;
        }
        self.actors.truncate(count);
        self.index.clear();
        self.index.extend(
            self.actors
                .iter()
                .enumerate()
                .map(|(index, actor)| (actor.identity.runtime_id, index)),
        );
    }

    /// Borrows the actor's ordered published boxes through the index derived from this frame.
    fn hit_boxes(&self, runtime_id: u64) -> impl Iterator<Item = Observed<([f32; 3], [f32; 3])>> {
        let actor = &self.actors[self.index[&runtime_id]];
        self.boxes[actor.boxes.clone()].iter().copied()
    }
}

/// Reusable buffers keep publication history and late dispatch geometry independent.
#[derive(Default)]
pub(crate) struct FrameInputs {
    previous: Arc<Frame>,
    current: Arc<Frame>,
    late: Arc<Frame>,
}

impl FrameInputs {
    /// Updates next frame's retained geometry after the remote actor step completes.
    pub(super) fn complete_actor_frame(
        &mut self,
        stream: &chunk_pipeline::WorldStream,
        trace: Option<&protocol::capture::PickTrace>,
    ) {
        let current = Arc::make_mut(&mut self.current);
        current.publish_actors(stream, trace);
        current.completed = true;
    }

    /// Identifies a complete published frame without advancing the two frame buffers.
    pub(super) fn has_current(&self, position: PositionAuthorityGeneration) -> bool {
        self.current.position_authority == position && self.current.origin.outbound_ray().is_some()
    }

    /// A pick using completed geometry needs the new boxes only after remote motion.
    /// Tracing also consumes packet diagnostics at the early boundary.
    pub(super) fn prepare(
        &mut self,
        player: &client_state::PlayerRuntime,
        context: &MeleeContext,
        position_authority: PositionAuthorityGeneration,
    ) -> Option<ResolvedTarget> {
        let defer = self.current.completed
            && self.has_current(position_authority)
            && context.network.pick_trace().is_none();
        std::mem::swap(&mut self.previous, &mut self.current);
        if Arc::get_mut(&mut self.current).is_none() {
            self.current = Arc::default();
        }
        let current = Arc::get_mut(&mut self.current).expect("unshared publication buffer");
        current.publish_ray(context, position_authority);
        if !defer {
            current.publish_current_actors(context);
        }
        let picked = resolve_crosshair(player, context, self, position_authority);
        // A deferred hand can still dispatch ordered input against the current ray.
        if defer && picked.is_none() {
            Arc::get_mut(&mut self.current)
                .expect("unshared publication buffer")
                .publish_current_actors(context);
        }
        picked
    }

    /// Captures late actions without advancing the regular two-frame publication history.
    pub(super) fn capture_current(
        &mut self,
        context: &MeleeContext,
        position_authority: PositionAuthorityGeneration,
    ) -> CapturedInputs {
        let frame = Arc::make_mut(&mut self.late);
        frame.publish_ray(context, position_authority);
        frame.publish_current_actors(context);
        CapturedInputs(Arc::clone(&self.late))
    }

    /// Moves the last published frame to a ray the server re-aimed since, leaving the target that
    /// assisted it. Without a ray the server moved the player, and the frame cannot be picked from.
    pub(super) fn follow(&mut self, origin: &InteractionOriginSnapshot) {
        let current = Arc::make_mut(&mut self.current);
        current.origin.clone_from(origin);
        current.assisted = None;
        current.action_rotation = None;
    }

    /// The ray this frame's ticks report, once a frame has published one. Held mining picks along
    /// it too: this frame's own ray is drawn after the ticks it would mine on.
    pub(super) fn tick_ray(
        &self,
        position_authority: PositionAuthorityGeneration,
    ) -> Option<&InteractionOriginSnapshot> {
        let origin = &self.published(position_authority).origin;
        origin.outbound_ray().is_some().then_some(origin)
    }

    /// A first-frame press or position reset uses the current complete input snapshot.
    fn published(&self, position_authority: PositionAuthorityGeneration) -> &Frame {
        if self.previous.position_authority == position_authority
            && self.previous.origin.outbound_ray().is_some()
        {
            &self.previous
        } else {
            &self.current
        }
    }
}

/// One frame's resolved press and its action-facing decision travel together.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ResolvedTarget {
    pub(crate) crosshair: Crosshair,
    pub(crate) hover: Option<gameplay::entity_hover::HoveredActor>,
    pub(crate) direction: [f32; 3],
    pub(crate) action_rotation: Option<Quat>,
    pub(super) reach: AttackReach,
    pub(crate) capture: Option<protocol::capture::PickState>,
}

/// Effective picking and attack distances that authorize one frozen actor action.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct AttackReach {
    block: f64,
    actor: f64,
    attack: f64,
}

/// Resolves the current mode, input profile and local reach override in one place.
pub(super) fn attack_reach(
    player: &client_state::PlayerRuntime,
    context: &MeleeContext,
    mode: semantic_input::InputMode,
) -> AttackReach {
    let caps = player.facts.game_mode_capabilities();
    let block = if caps.is_some_and(|caps| caps.creative_reach) {
        creative_reach(protocol_input_mode(mode))
    } else {
        survival_reach(protocol_input_mode(mode))
    };
    AttackReach {
        block,
        actor: effective_reach(block, context.mod_interaction.as_deref()),
        attack: effective_reach(
            caps.map_or(
                client_world::game_mode_capabilities::SURVIVAL_ATTACK_REACH,
                |caps| caps.attack_reach,
            ),
            context.mod_interaction.as_deref(),
        ),
    }
}

/// Picks once against published camera and actor geometry, using current admission policy.
pub(super) fn resolve_crosshair(
    player: &client_state::PlayerRuntime,
    context: &MeleeContext,
    frames: &FrameInputs,
    position_authority: PositionAuthorityGeneration,
) -> Option<ResolvedTarget> {
    context.origin.outbound_ray()?;
    let input = context.input.snapshot()?;
    resolve_frame(
        player,
        context,
        frames.published(position_authority),
        input.input_mode,
        (input.authority_generation, input.frame_sequence),
    )
    .map(|(resolved, _)| resolved)
}

/// Immutable published geometry shared by a batch, with no cached hit or admission decision.
#[derive(Clone)]
pub(crate) struct CapturedInputs(Arc<Frame>);

impl CapturedInputs {
    /// Keeps block mining on the same camera ray and ticked position as attack classification.
    pub(crate) fn block_pick(&self) -> (&InteractionOriginSnapshot, Option<[f32; 3]>) {
        (&self.0.origin, self.0.pick_position)
    }
}

/// Captures the early dispatch boundary from the normal published-frame history.
pub(super) fn capture_ordered_inputs(
    frames: &FrameInputs,
    position: PositionAuthorityGeneration,
    prepared_this_frame: bool,
) -> CapturedInputs {
    let frame = if prepared_this_frame
        && frames.previous.position_authority == position
        && frames.previous.origin.outbound_ray().is_some()
    {
        &frames.previous
    } else {
        &frames.current
    };
    CapturedInputs(Arc::clone(frame))
}

/// Resolves each ordered press separately against its published inputs and current policy.
pub(super) fn resolve_captured(
    player: &client_state::PlayerRuntime,
    context: &MeleeContext,
    captured: &CapturedInputs,
    input: &crate::ordered_interactions::InteractionInput,
) -> Option<(ResolvedTarget, Option<sim::WorldCollisionIdentity>)> {
    input.context.origin.outbound_ray()?;
    resolve_frame(
        player,
        context,
        &captured.0,
        input.context.mode,
        input.context.identity,
    )
}

/// Applies current admission policy to one coherent published camera and actor frame.
/// Defers hover and attack together while the selected hand awaits transport.
fn resolve_frame(
    player: &client_state::PlayerRuntime,
    context: &MeleeContext,
    frame: &Frame,
    mode: semantic_input::InputMode,
    identity: (
        semantic_input::identity::InputAuthorityGeneration,
        semantic_input::identity::InputSequence,
    ),
) -> Option<(ResolvedTarget, Option<sim::WorldCollisionIdentity>)> {
    let ray = frame.origin.outbound_ray()?;
    let stream = context.client_world.stream()?;
    if !ray_is_current(ray, SessionGeneration::new(context.ui.session_id()), stream) {
        return None;
    }
    let world = stream.authority();
    let selection = hand_interaction_selection(player)?;
    let input_mode = protocol_input_mode(mode);
    let reach = attack_reach(player, context, mode);
    let actor_reach = reach.actor;
    let attack_reach = reach.attack;
    let origin = ray.origin().to_array();
    let eligible = |actor: &client_world::ActorSnapshot, identity: ActorLifetimeId| {
        world.actor_lifetime(identity.runtime_id) == Some(identity)
            && !actor.status.dead
            && identity.runtime_id != stream.local_player_runtime_id()
            && world.ride_allows_pick(actor)
    };
    let normal = || {
        let admit = |actor: &client_world::ActorSnapshot| {
            eligible(actor, frame.actors[frame.index[&actor.runtime_id]].identity)
        };
        // Boxes belong to the published frame. Inflation belongs to the live actor,
        // so only an unchanged store can supply it without a lookup.
        if frame
            .geometry
            .is_some_and(|key| key.revision == world.actor_store_revision())
        {
            if frame.boxes.is_empty() {
                return None;
            }
            let key = EmptyRay::new(origin, ray.direction().to_array(), actor_reach);
            return frame.scan_boxes(key, |intersected| {
                gameplay::melee::pick_observed_geometry(
                    frame.actors.iter().map(|saved| {
                        (
                            saved.identity.runtime_id,
                            saved.pick_radius,
                            frame.boxes[saved.boxes.clone()].iter().copied(),
                        )
                    }),
                    |id| {
                        intersected.set(true);
                        world.actor(id)
                    },
                    admit,
                    origin,
                    ray.direction().to_array(),
                    actor_reach,
                )
            });
        }
        pick_observed_actors(
            frame.actors.iter().filter_map(|saved| {
                let actor = world.actor(saved.identity.runtime_id)?;
                Some((actor, frame.boxes[saved.boxes.clone()].iter().copied()))
            }),
            admit,
            origin,
            ray.direction().to_array(),
            actor_reach,
        )
    };
    let mut obstruction_origin = frame.origin.clone();
    let mut assisted_actor = false;
    let actor = match frame.assisted {
        Some(target) => match target.kind {
            TargetKind::Actor(identity) => world
                .actor(identity.runtime_id)
                .filter(|actor| {
                    eligible(actor, identity)
                        && gameplay::melee::actor_is_pickable(actor)
                        && world.camera_aim_assist_eligible(actor) == Some(true)
                        && frame
                            .index
                            .get(&identity.runtime_id)
                            .is_some_and(|&index| frame.actors[index].identity == identity)
                        && target.within_pick_range(ray.origin(), actor_reach as f32)
                        && frame
                            .hit_boxes(actor.runtime_id)
                            .map(Observed::into_inner)
                            .any(|(minimum, maximum)| {
                                (0..3).all(|axis| {
                                    target.point[axis]
                                        >= minimum[axis] - actor.entity_fact.pick_radius
                                        && target.point[axis]
                                            <= maximum[axis] + actor.entity_fact.pick_radius
                                })
                            })
                })
                .map(|_| {
                    assisted_actor = true;
                    obstruction_origin.assist_direction(target.point - ray.origin());
                    ActorHit {
                        runtime_id: identity.runtime_id,
                        distance: f64::from(pick_distance(origin, target.point.to_array())),
                        point: target.point.to_array(),
                    }
                })
                .or_else(normal),
            TargetKind::Block { .. } => None,
        },
        None => normal(),
    };
    let observed = match observe_nearest_block_ray(
        &obstruction_origin,
        &context.ui,
        &context.client_world,
        &context.collisions,
        selection,
        player.facts.player_game_mode(),
        (
            input_mode,
            block_pick_reach(reach.block, actor_reach),
            identity,
            frame.position_authority,
        ),
    ) {
        Ok(observed) => Some(observed),
        Err(BlockRayUnavailable) => {
            gameplay::movement::note_click_drop("attack", "block_ray_unreadable_treated_as_clear");
            None
        }
    };
    let block_distance = observed
        .as_ref()
        .and_then(|observed| observed.value.as_ref())
        .map(|block| block.hit_distance());
    // Hover, attack and interaction share one target.
    let creative = player
        .facts
        .game_mode_capabilities()
        .is_some_and(|caps| caps.creative_reach);
    // An assisted actor was admitted by its box, so its selected point may lie past the pick range.
    let pick = if assisted_actor {
        attack_reach
    } else {
        actor_reach
    };
    let range = TargetRange::new(pick, attack_reach, creative);
    let mut crosshair = classify(actor, block_distance, range);
    // The longer ray checks actor obstructions without extending block targeting.
    if actor_reach > reach.block
        && crosshair == Crosshair::Block
        && block_distance.is_some_and(|distance| distance > reach.block)
    {
        crosshair = Crosshair::Miss;
    }
    if !assisted_actor && let Some(position) = frame.pick_position {
        crosshair = gameplay::melee::trim_actor_pick(crosshair, position, actor_reach);
    }
    if crosshair == Crosshair::Block
        && observed
            .as_ref()
            .and_then(|observed| observed.value.as_ref())
            .is_some_and(|block| {
                !block.in_pick_range(frame.pick_position.unwrap_or(origin), reach.block)
            })
    {
        crosshair = Crosshair::Miss;
    }
    let hover = match crosshair {
        Crosshair::Actor(hit) => {
            let actor = world.actor(hit.runtime_id)?;
            Some(gameplay::entity_hover::HoveredActor {
                unique_id: actor.unique_id,
                identity: frame.actors[frame.index[&hit.runtime_id]].identity,
                point: hit.point,
                metadata_revision: actor.metadata_revision,
            })
        }
        _ => None,
    };
    let capture = frame
        .capture
        .filter(|_| context.network.pick_trace().is_some())
        .map(|mut state| {
            state.press_frame = [identity.0.get().get(), identity.1.get()];
            state.transaction_frame = capture_identity(context);
            state.eye = origin;
            state.direction = ray.direction().to_array();
            state.assisted = assisted_actor;
            if let Crosshair::Actor(hit) = crosshair {
                let actor_state = &frame.actor_captures[frame.index[&hit.runtime_id]];
                state.target = actor_state.target;
                state.previous_position = actor_state.previous_position;
                state.current_position = actor_state.current_position;
                state.interpolation_steps = actor_state.interpolation_steps;
                state.last_movement_sequence = actor_state.last_movement_sequence;
                state.applied_sequence = actor_state.applied_sequence;
                state.hit = hit.point;
                if !assisted_actor {
                    let actor = world.actor(hit.runtime_id).expect("eligible actor");
                    state.pick_box = gameplay::melee::pick_box(
                        frame.hit_boxes(hit.runtime_id),
                        actor.entity_fact.pick_radius,
                        origin,
                        ray.direction().to_array(),
                        actor_reach,
                    )
                    .map(|(_, bounds)| bounds);
                }
            }
            state
        });
    let value = ResolvedTarget {
        capture,
        hover,
        crosshair,
        action_rotation: frame.action_rotation,
        direction: ray.direction().to_array(),
        reach,
    };
    Some((value, observed.map(|observed| observed.identity)))
}

#[cfg(test)]
#[path = "crosshair/index_tests.rs"]
mod index_tests;
#[cfg(test)]
#[path = "crosshair/interaction_traits_tests.rs"]
mod interaction_traits_tests;

#[cfg(test)]
mod ray_tests {
    use super::{EmptyRay, Frame};

    #[test]
    fn rejected_candidates_are_rechecked_but_empty_space_is_reused() {
        let frame = Frame::default();
        let key = EmptyRay::new([0.; 3], [0., 0., 1.], 4.);
        let scans = std::cell::Cell::new(0);
        for intersects in [true, false, false] {
            let _ = frame.scan_boxes(key, |found| {
                scans.set(scans.get() + 1);
                found.set(intersects);
                None
            });
        }
        assert_eq!(scans.get(), 2);
        let _ = frame.scan_boxes(EmptyRay::new([0.; 3], [1., 0., 0.], 4.), |_| {
            scans.set(scans.get() + 1);
            None
        });
        assert_eq!(scans.get(), 3);
    }

    #[test]
    fn empty_ray_requires_identical_aim_position_and_reach() {
        let key = EmptyRay::new([0.; 3], [0., 0., 1.], 4.);
        assert!(key == EmptyRay::new([0.; 3], [0., 0., 1.], 4.));
        assert!(key != EmptyRay::new([0.; 3], [0., f32::EPSILON, 1.], 4.));
        assert!(key != EmptyRay::new([f32::EPSILON; 3], [0., 0., 1.], 4.));
        assert!(key != EmptyRay::new([0.; 3], [0., 0., 1.], 5.));
    }
}

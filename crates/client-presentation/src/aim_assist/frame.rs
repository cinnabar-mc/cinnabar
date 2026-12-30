use protocol_ids::ActorDataKey;
use std::{collections::HashSet, sync::Arc};

use bevy::prelude::{Resource, Vec3};
use client_world::{ActorSnapshot, WorldAuthority};
use protocol::{ActorMetadataValue, CameraAimAssistTargetMode};
use session_scope::SessionScoped;
use sim::PaletteWorld;

use super::blocks::BlockKey;
use super::{AimAssistCandidate, AimAssistFrustum, AimAssistTarget, ServerAimAssist, TargetKind};

/// Vanilla bounds actor admission before visibility and ranking.
const MAX_ENTITY_CANDIDATES: usize = 101;
/// Finite hostile view parameters cannot create unbounded ray work.
pub(super) const MAX_BLOCK_SAMPLE_RAYS: usize = 4096;

/// Reusable two-tick candidate cache; capacity grows only for larger admitted geometry.
#[derive(Resource, Debug)]
pub struct AimAssistFrame {
    pub target: Option<AimAssistTarget>,
    pub skipped_queries: u64,
    pub visibility_queries: u64,
    pub(super) entities: Vec<AimAssistCandidate>,
    pub(super) ranked: Vec<(usize, AimAssistTarget)>,
    pub(super) block_priorities: bevy::platform::collections::HashMap<u32, Option<i32>>,
    pub(super) blocks: Vec<sim::CameraBlockHit>,
    pub(super) seen_blocks: HashSet<BlockKey>,
    frustum: Option<AimAssistFrustum>,
    held_item: Option<Arc<str>>,
    last_tick: Option<u64>,
    aim_tick: u32,
    revision: u64,
    pub(super) target_liquids: bool,
    pub(super) max_steps: u32,
}

impl Default for AimAssistFrame {
    /// Reserves the usual candidate capacity before frames are evaluated.
    fn default() -> Self {
        Self {
            target: None,
            skipped_queries: 0,
            visibility_queries: 0,
            entities: Vec::with_capacity(MAX_ENTITY_CANDIDATES),
            ranked: Vec::with_capacity(MAX_ENTITY_CANDIDATES),
            blocks: Vec::with_capacity(MAX_BLOCK_SAMPLE_RAYS),
            seen_blocks: HashSet::new(),
            block_priorities: bevy::platform::collections::HashMap::with_capacity(32),
            frustum: None,
            held_item: None,
            last_tick: None,
            aim_tick: 0,
            revision: 0,
            target_liquids: false,
            max_steps: 0,
        }
    }
}

impl SessionScoped for AimAssistFrame {
    /// Ticks and candidate identities belong to the world that supplied them.
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl AimAssistFrame {
    /// The last completed simulation tick lets adapters consume catch-up poses in order.
    pub fn last_tick(&self) -> Option<u64> {
        self.last_tick
    }

    /// Interaction and action rotation share the target direction from the cached tick eye.
    #[must_use]
    pub fn interaction_direction(&self) -> Option<Vec3> {
        (self.target?.point - self.frustum?.origin).try_normalize()
    }

    /// Clear and policy replacement invalidate targets before the next simulation tick.
    pub fn synchronize(&mut self, state: &ServerAimAssist) {
        if self.revision != state.revision() || state.settings().is_none() {
            self.forget_target();
            self.revision = state.revision();
        }
    }

    /// Drops the target and restarts the search, as when a server move leaves its geometry behind.
    pub fn forget_target(&mut self) {
        self.target = None;
        self.frustum = None;
        self.entities.clear();
        self.blocks.clear();
        self.seen_blocks.clear();
        self.last_tick = None;
        self.aim_tick = 0;
    }

    /// Evaluates each observed simulation tick once and retains the result between ticks.
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate<'a>(
        &mut self,
        state: &ServerAimAssist,
        world: &WorldAuthority,
        blocks: &PaletteWorld<'_>,
        tick: u64,
        origin: Vec3,
        forward: Vec3,
        local_actor: Option<&ActorSnapshot>,
        held_item: Option<&Arc<str>>,
        block_identifier: impl Fn(u32) -> Option<&'a str>,
        block_tags: impl Fn(u32) -> &'a [Arc<str>],
    ) {
        self.synchronize(state);
        let Some(settings) = state.settings() else {
            return;
        };
        if self.last_tick == Some(tick) {
            return;
        }
        self.last_tick = Some(tick);
        self.aim_tick = self.aim_tick.wrapping_add(1);
        let odd = self.aim_tick & 1 != 0;
        if odd {
            self.frustum =
                AimAssistFrustum::new(origin, forward, settings.view_angle, settings.distance);
            self.held_item = held_item.cloned();
            self.max_steps = settings.distance as u32;
            self.target_liquids = state.category(self.held_item.as_deref()).target_liquids
                && match blocks.camera_eye_in_liquid(vector(origin)) {
                    Ok(in_liquid) => !in_liquid,
                    Err(_) => {
                        self.skipped_queries += 1;
                        false
                    }
                };
            self.blocks.clear();
            self.seen_blocks.clear();
            self.entities.clear();
            self.capture_entities(state, world, local_actor);
            if self.target.is_some_and(|target| matches!(target.kind, TargetKind::Actor(lifetime) if world.actor(lifetime.runtime_id).is_none_or(|actor| actor.status.dead))) {
                self.target = None;
            }
        }
        let Some(frustum) = self.frustum else {
            self.skipped_queries += 1;
            return;
        };
        self.capture_blocks(blocks, frustum, settings.distance, odd);
        if odd {
            return;
        }
        self.target = None;
        let preset_index = metadata_index(
            local_actor,
            ActorDataKey::AimAssistPriorityPresetID.wire_value(),
        );
        let category_index = metadata_index(
            local_actor,
            ActorDataKey::AimAssistPriorityCategoryID.wire_value(),
        );
        self.ranked.clear();
        for (index, mut candidate) in self.entities.iter().copied().enumerate() {
            if let TargetKind::Actor(lifetime) = candidate.kind {
                candidate.priority = state.player_priority(
                    preset_index,
                    category_index,
                    metadata_index(
                        world.actor(lifetime.runtime_id),
                        ActorDataKey::AimAssistPriorityActorID.wire_value(),
                    ),
                );
            }
            if let Some(target) = frustum.select(settings.target_mode, [candidate]) {
                self.ranked.push((index, target));
            }
        }
        self.select_entity(blocks, frustum, settings.target_mode);
        let held_item = self.held_item.clone();
        self.select_blocks(
            blocks,
            frustum,
            settings.target_mode,
            state.category(held_item.as_deref()),
            block_identifier,
            block_tags,
        );
        if self.target.is_some_and(|target| {
            matches!(target.kind,
            TargetKind::Actor(lifetime) if world.actor(lifetime.runtime_id).is_none())
        }) {
            self.target = None;
        }
    }

    /// Captures visible actor geometry once for each two-tick search.
    fn capture_entities(
        &mut self,
        state: &ServerAimAssist,
        world: &WorldAuthority,
        local_actor: Option<&ActorSnapshot>,
    ) {
        let Some(frustum) = self.frustum else {
            return;
        };
        let preset_index = metadata_index(
            local_actor,
            ActorDataKey::AimAssistPriorityPresetID.wire_value(),
        );
        let category_index = metadata_index(
            local_actor,
            ActorDataKey::AimAssistPriorityCategoryID.wire_value(),
        );
        for actor in world.pick_candidates() {
            // The threshold admits whole actors, including all of their custom boxes.
            if self.entities.len() >= MAX_ENTITY_CANDIDATES {
                break;
            }
            if actor.status.dead {
                continue;
            }
            match world.camera_aim_assist_eligible(actor) {
                Some(true) => {}
                Some(false) => continue,
                None => {
                    self.skipped_queries += 1;
                    continue;
                }
            }
            let actor_index = metadata_index(
                Some(actor),
                ActorDataKey::AimAssistPriorityActorID.wire_value(),
            );
            let priority = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
                Some(state.player_priority(preset_index, category_index, actor_index))
            } else {
                state.actor_priority(preset_index, category_index, actor_index)
            };
            let Some(priority) = priority else {
                continue;
            };
            for (minimum, maximum) in world.pick_hit_boxes(actor).into_inner() {
                let minimum = Vec3::from_array(minimum);
                let maximum = Vec3::from_array(maximum);
                if !frustum.contains_box(minimum, maximum) {
                    continue;
                }
                self.entities.push(AimAssistCandidate {
                    kind: TargetKind::Actor(world.actor_lifetime(actor.runtime_id).unwrap()),
                    minimum,
                    maximum,
                    point: (minimum + maximum) * 0.5,
                    priority,
                    obstructed: false,
                });
            }
        }
    }

    /// Equal finite scores, including signed zeros, keep admission order.
    pub(super) fn rank_targets(&mut self) {
        self.ranked.sort_unstable_by(|(a, left), (b, right)| {
            left.score.partial_cmp(&right.score).unwrap().then(a.cmp(b))
        });
    }

    /// Equal finite scores keep admission order. All admitted boxes still occlude the winner.
    fn select_entity(
        &mut self,
        blocks: &PaletteWorld<'_>,
        frustum: AimAssistFrustum,
        mode: CameraAimAssistTargetMode,
    ) {
        self.rank_targets();
        for index in 0..self.ranked.len() {
            let (_, target) = self.ranked[index];
            let delta = target.point - frustum.origin;
            let visibility_end = target.point
                + if self.target_liquids {
                    Vec3::Y * 0.2
                } else {
                    Vec3::ZERO
                };
            if self.obstructed(blocks, frustum.origin, visibility_end) {
                continue;
            }
            if mode == CameraAimAssistTargetMode::Distance
                && self.entities.iter().any(|other| {
                    other.kind != target.kind
                        && segment_intersects(frustum.origin, delta, other.minimum, other.maximum)
                })
            {
                continue;
            }
            self.target = Some(target);
            break;
        }
    }

    /// Missing collision evidence suppresses only the affected candidate.
    pub(super) fn obstructed(&mut self, world: &PaletteWorld<'_>, origin: Vec3, end: Vec3) -> bool {
        let delta = end - origin;
        self.visibility_queries += 1;
        if delta.length_squared() == 0.0 {
            return false;
        }
        match world.camera_aim_ray(
            vector(origin),
            vector(end),
            self.max_steps,
            true,
            self.target_liquids,
        ) {
            Ok(hit) => hit.is_some(),
            Err(_) => {
                self.skipped_queries += 1;
                true
            }
        }
    }
}

/// Missing or differently typed metadata uses the native zero table index.
fn metadata_index(actor: Option<&ActorSnapshot>, key: u32) -> i32 {
    match actor.and_then(|actor| actor.metadata.get(&key)) {
        Some(ActorMetadataValue::Int(value)) => *value,
        _ => 0,
    }
}

/// Converts camera coordinates for the shared collision query.
pub(super) fn vector(value: Vec3) -> sim::Vec3 {
    sim::Vec3::new(f64::from(value.x), f64::from(value.y), f64::from(value.z))
}

/// Segment-box clipping excludes intersections beyond the target center.
fn segment_intersects(origin: Vec3, delta: Vec3, minimum: Vec3, maximum: Vec3) -> bool {
    let mut near = 0.0_f32;
    let mut far = 1.0_f32;
    for axis in 0..3 {
        if delta[axis] == 0.0 {
            if origin[axis] < minimum[axis] || origin[axis] > maximum[axis] {
                return false;
            }
        } else {
            let first = (minimum[axis] - origin[axis]) / delta[axis];
            let second = (maximum[axis] - origin[axis]) / delta[axis];
            near = near.max(first.min(second));
            far = far.min(first.max(second));
            if near > far {
                return false;
            }
        }
    }
    near < 1.0 && far > 0.0
}

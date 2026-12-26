//! Retained block-use picks and placement observations.
use bevy::prelude::Resource;
use client_presentation::local_player::{InteractionOriginSnapshot, LocalViewPose};
use client_ui::ui_runtime::UiRuntime;
use gameplay::{
    block_use::PickResult,
    mining::{FrozenMiningSelection, verified_selection},
};
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::sync::{Arc, OnceLock};

mod prediction_frames;

/// Bevy resource adapter for the gameplay block_use owner.
#[derive(Resource, Debug, Default)]
pub struct BlockUseRuntime {
    owner: gameplay::block_use::BlockUseRuntime,
    previous_pick: Option<FramePick>,
    pending_picks: Vec<FramePick>,
    last_actor_use: Option<(u64, u64, std::time::Duration)>,
    pub prediction_frames: prediction_frames::PredictionFrames,
}
impl std::ops::Deref for BlockUseRuntime {
    type Target = gameplay::block_use::BlockUseRuntime;
    /// Borrows the gameplay owner at the existing ordered system boundary.
    fn deref(&self) -> &Self::Target {
        &self.owner
    }
}
impl std::ops::DerefMut for BlockUseRuntime {
    /// Mutates the gameplay owner without duplicating its state.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.owner
    }
}

/// One frame's eye ray; vanilla builds from the picks of the frames before each tick.
#[derive(Debug, Clone, PartialEq)]
pub struct FramePick {
    /// Position authority when the pick was taken; any correction or reanchor retires it.
    authority: (SessionGeneration, PositionAuthorityGeneration),
    pub session_generation: SessionGeneration,
    pub actor_session_id: u64,
    pub origin: bevy::prelude::Vec3,
    pub direction: bevy::prelude::Vec3,
    pub hits: FrameHits,
    deferred: Option<DeferredLiquid>,
}

/// The press and held queue share the same frozen query and its first result.
#[derive(Clone)]
struct DeferredLiquid(Arc<dyn Fn() -> Option<PickResult> + Send + Sync>);

impl std::fmt::Debug for DeferredLiquid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeferredLiquid")
    }
}

impl PartialEq for DeferredLiquid {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl FramePick {
    /// Resolves a liquid use against the original frame even after an item change.
    pub fn liquid_hit(&self) -> Option<PickResult> {
        self.hits.liquid.or_else(|| (self.deferred.as_ref()?.0)())
    }
}

/// Eager results only. Use `FramePick::liquid_hit` for a possibly deferred liquid pick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameHits {
    /// Full float segment endpoint captured before choosing or trimming either hit.
    pub endpoint: [f32; 3],
    pub ordinary: Option<gameplay::block_use::PickResult>,
    pub liquid: Option<gameplay::block_use::PickResult>,
}

impl BlockUseRuntime {
    /// Records an actor interaction only after its packet was admitted.
    pub fn record_actor_use(&mut self, session: u64, actor: u64, now: std::time::Duration) {
        self.last_actor_use = Some((session, actor, now));
    }

    /// Returns a recent interaction from this session for a newly opened screen.
    pub fn recent_actor_use(&self, session: u64, now: std::time::Duration) -> Option<u64> {
        let (saved_session, actor, at) = self.last_actor_use?;
        (saved_session == session
            && now
                .checked_sub(at)
                .is_some_and(|age| age <= std::time::Duration::from_secs(5)))
        .then_some(actor)
    }
    /// Keeps this frame's published pick for the build actions before the next tick.
    pub fn retain_pick(
        &mut self,
        origin: &InteractionOriginSnapshot,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        hits: FrameHits,
    ) {
        self.retain(origin, authority, hits, None);
    }

    /// Keeps the alternate query alive only as long as its frame can still be used.
    pub fn retain_with_deferred_liquid(
        &mut self,
        origin: &InteractionOriginSnapshot,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        hits: FrameHits,
        capture: impl Fn() -> Option<PickResult> + Send + Sync + 'static,
    ) {
        let result = OnceLock::new();
        let deferred = DeferredLiquid(Arc::new(move || *result.get_or_init(&capture)));
        self.retain(origin, authority, hits, Some(deferred));
    }

    /// Retires the previous authority before enqueuing either kind of pick.
    fn retain(
        &mut self,
        origin: &InteractionOriginSnapshot,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        hits: FrameHits,
        deferred: Option<DeferredLiquid>,
    ) {
        if self
            .pending_picks
            .last()
            .is_some_and(|pick| pick.authority != authority)
        {
            self.pending_picks.clear();
        }
        self.previous_pick = origin.outbound_ray().map(|ray| FramePick {
            authority,
            session_generation: ray.session_generation(),
            actor_session_id: ray.actor_session_id(),
            origin: ray.origin(),
            direction: ray.direction(),
            hits,
            deferred,
        });
        if let Some(pick) = self.previous_pick.clone() {
            self.pending_picks.push(pick);
        }
    }

    /// Consumes the accumulated frame picks once, retiring observations from older authority.
    pub fn take_picks(&mut self, movement: &gameplay::movement::MovementTicker) -> Vec<FramePick> {
        let authority = movement.position_authority_identity();
        std::mem::take(&mut self.pending_picks)
            .into_iter()
            .filter(|pick| pick.authority == authority)
            .collect()
    }

    /// Retires only the tick's buffered observations, preserving the latest pick for presses.
    pub fn discard_pending_picks(&mut self) {
        self.pending_picks.clear();
    }

    /// Marks a failed frame query without discarding the earlier observations awaiting a tick.
    pub fn unavailable_pick(&mut self) {
        self.previous_pick = None;
    }

    /// Drops observations when a frame has no usable interaction origin or world.
    pub fn clear_picks(&mut self) {
        self.previous_pick = None;
        self.pending_picks.clear();
    }

    /// The retained pick, unless any reanchor (a replayed correction included) moved the
    /// player since it was taken.
    pub fn pick(&self, movement: &gameplay::movement::MovementTicker) -> Option<FramePick> {
        self.previous_pick
            .clone()
            .filter(|previous| previous.authority == movement.position_authority_identity())
    }
}

/// Freezes player backing unless its local mutation or hotbar change still awaits transport.
pub fn verified_use_selection(
    player_runtime: &client_state::PlayerRuntime,
    ui: &UiRuntime,
) -> Option<FrozenMiningSelection> {
    let ledger = ui.inventory_ledger(player_runtime);
    let selection = verified_selection(player_runtime)?;
    if ledger.slot_backing_transport_pending(selection.slot)
        || player_runtime
            .inventory
            .pending_hotbar_selection()
            .is_some()
    {
        return None;
    }
    Some(selection)
}

#[cfg(test)]
mod pick_tests;
#[cfg(test)]
mod tests;

/// The player's pitch and yaw in vanilla's convention: degrees, yaw clockwise from south.
pub fn player_rotation(view: LocalViewPose) -> [f32; 2] {
    let (yaw, pitch, _) = view.rotation().to_euler(bevy::math::EulerRot::YXZ);
    [
        -pitch.to_degrees(),
        sim::wrap_degrees(180.0 - yaw.to_degrees()),
    ]
}

/// Resolves an item block through the production gameplay boundary.
pub fn held_block_store_id(stream: &chunk_pipeline::WorldStream, item_block: i32) -> Option<u32> {
    gameplay::block_use::held_block_store_id(stream.authority(), item_block)
}

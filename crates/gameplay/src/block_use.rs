//! Block-use classification, held-repeat state and ordered packet production.
use crate::{interaction_authority::FrozenBlockObservation, movement::PhysicsCollisionRegistries};
use assets::{
    facts::{BlockFact, BlockProperty as P, ItemTraits, PlacementRule as R, SupportKind},
    registry::{BlockTraits as T, ModelFamily},
};
use client_world::{ActorUseOutcome, game_mode_capabilities::GameModeCapabilities};
use protocol::{BlockUseRequest, ItemUseTrigger, SwingSource, VerifiedNetworkItemStack};
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use std::{collections::HashSet, time::Duration};

// Held repeats are checked on simulation ticks against a monotonic deadline.
const SLOW_REPEAT_MILLIS: u64 = 300;
const STILL_REPEAT_MILLIS: u64 = 200;
const MOVING_REPEAT_MAX_MILLIS: u64 = 180;
/// Moving repeats wait this many milliseconds per block/second of speed.
const MOVING_REPEAT_BLOCK_MILLIS: f32 = 900.0;
const SURVIVAL_REPEAT_FLOOR_MILLIS: u64 = 100;
/// How far behind now a moving repeat's schedule may lag.
const REPEAT_MAX_LAG: Duration = Duration::from_millis(180);
/// Placement boxes shrink by this much per side before the actor test.
const PLACEMENT_ACTOR_EPSILON: f32 = 1.0e-5;

/// Which ability a block's own use needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Interaction {
    /// Doors, trapdoors, fence gates, buttons and levers.
    Switch,
    Container,
    /// Uses no ability gates.
    Other,
}

/// Selects the ability gate from the compiled interaction traits.
fn interaction(fact: BlockFact) -> Option<Interaction> {
    if fact.traits.contains(T::TOGGLES_BY_HAND) {
        Some(Interaction::Switch)
    } else if fact.traits.contains(T::OPENS_CONTAINER) {
        Some(Interaction::Container)
    } else if fact.traits.contains(T::USES_LOCALLY) {
        Some(Interaction::Other)
    } else {
        None
    }
}

/// Whether a use press aimed at `clicked` belongs to the block rather than the held
/// item's own use, such as opening a held book or throwing a snowball. Vanilla gives an
/// interactive block the press unless the player sneaks, whatever the player's abilities
/// allow and whether or not the block's own use succeeds.
pub fn block_takes_use_press(clicked: BlockFact, sneaking: bool) -> bool {
    !sneaking && clicked.traits.contains(T::INTERACTIVE)
}

impl Interaction {
    const fn permitted(self, caps: &GameModeCapabilities) -> bool {
        match self {
            Self::Switch => caps.can_use_switches,
            Self::Container => caps.can_open_containers,
            Self::Other => true,
        }
    }
}

/// Milliseconds until the next held-use repeat.
///
/// `slow` covers an interactive use and a placement before its line is established.
pub fn repeat_interval_millis(sneaking: bool, slow: bool, speed: f32, survival: bool) -> u64 {
    let interval = if sneaking || slow {
        SLOW_REPEAT_MILLIS
    } else if speed.is_finite() && speed > 0.0 {
        ((MOVING_REPEAT_BLOCK_MILLIS / speed) as u64).min(MOVING_REPEAT_MAX_MILLIS)
    } else {
        STILL_REPEAT_MILLIS
    };
    if survival {
        interval.max(SURVIVAL_REPEAT_FLOOR_MILLIS)
    } else {
        interval
    }
}

/// The cell a block placed against `face` of `clicked` would occupy.
pub const fn placement_cell(clicked: [i32; 3], face: u8) -> [i32; 3] {
    let [x, y, z] = clicked;
    match face {
        0 => [x, y - 1, z],
        1 => [x, y + 1, z],
        2 => [x, y, z - 1],
        3 => [x, y, z + 1],
        4 => [x - 1, y, z],
        _ => [x + 1, y, z],
    }
}

/// A feet-anchored box, as `(min, max)`.
pub type BoxBounds = ([f64; 3], [f64; 3]);

/// Whether a block-local box placed in `cell` overlaps an actor box.
pub(crate) fn overlaps(
    cell: [i32; 3],
    (local_min, local_max): BoxBounds,
    (min, max): BoxBounds,
) -> bool {
    (0..3).all(|axis| {
        let low = cell[axis] as f32 + local_min[axis] as f32 + PLACEMENT_ACTOR_EPSILON;
        let high = cell[axis] as f32 + local_max[axis] as f32 - PLACEMENT_ACTOR_EPSILON;
        low < max[axis] as f32 && (min[axis] as f32) < high
    })
}

const FULL_CELL: BoxBounds = ([0.0; 3], [1.0; 3]);

/// Items that use liquid sources pick them without making liquids selectable for mining.
/// Vanilla boats and rafts pick the source they are placed on and ignore flowing liquid.
pub fn uses_liquid_pick(item: &VerifiedNetworkItemStack, identifier: Option<&str>) -> bool {
    !item.is_empty()
        && identifier.is_some_and(|identifier| {
            assets::facts::is_boat_item(identifier)
                || item.metadata() == 0
                    && [
                        assets::facts::EMPTY_BUCKET_IDENTIFIER,
                        assets::facts::FROG_SPAWN_IDENTIFIER,
                        assets::facts::GLASS_BOTTLE_IDENTIFIER,
                        assets::facts::LILY_PAD_IDENTIFIER,
                    ]
                    .contains(&identifier)
        })
}

/// World facts one local use depends on.
#[derive(Debug, Clone, PartialEq)]
pub struct UseSurroundings {
    pub clicked: BlockFact,
    /// Canonical block state used to classify state-dependent block interactions.
    pub clicked_canonical_state: Option<String>,
    /// The selected block item's resolved block type, including server remaps.
    pub held: BlockFact,
    /// Facts for the cell across the clicked face; unresolved when unreadable.
    pub neighbor: BlockFact,
    pub player_box: BoxBounds,
    /// Boxes of actors that obstruct placement.
    pub actor_boxes: Vec<BoxBounds>,
    pub sneaking: bool,
    /// Block-local collision boxes of the held block; `None` when unknown, which
    /// tests the whole cell.
    pub placed_boxes: Option<Vec<BoxBounds>>,
}

impl UseSurroundings {
    /// Samples the held block's collision boxes in the resolved placement cell.
    pub fn set_placed_collision_shapes(
        &mut self,
        registry: &sim::CollisionRegistry,
        held: u32,
        clicked: [i32; 3],
        face: u8,
    ) {
        self.placed_boxes =
            placed_collision_boxes(registry, held, self.destination(clicked, face).0);
    }

    /// Whether the held candle has no room left in the clicked candles.
    fn stands_on_full_candles(&self) -> bool {
        let count = || {
            let states = serde_json::from_str(self.clicked_canonical_state.as_deref()?).ok()?;
            crate::placement_state::value(&states, P::Candles.name())?.as_u64()
        };
        self.held.placement == R::Candle
            && self.held.identity.is_some()
            && self.held.identity == self.clicked.identity
            && count().is_some_and(|count| {
                crate::placement_state::maximum(self.clicked, P::Candles)
                    .is_some_and(|most| count >= most)
            })
    }

    /// The cell a placement fills: the clicked block when it is replaceable,
    /// otherwise the neighbor across the clicked face.
    pub fn destination(&self, clicked: [i32; 3], face: u8) -> ([i32; 3], bool) {
        // Frogspawn and lily pads need the air cell above a water source.
        if self.held.placement == R::WaterSurface
            && self.clicked.traits.intersects(T::WATER | T::LAVA)
        {
            if face == 1 && self.clicked.support == SupportKind::WaterSource {
                let cell = placement_cell(clicked, face);
                return (cell, self.neighbor.traits.contains(T::AIR));
            }
            return (clicked, false);
        }
        if self.clicked.traits.contains(T::REPLACEABLE) {
            (clicked, true)
        } else {
            let cell = placement_cell(clicked, face);
            (cell, self.neighbor.traits.contains(T::REPLACEABLE))
        }
    }
}

/// Block-local collision bounds sampled for a placement at `position`.
pub(crate) fn placed_collision_boxes(
    registry: &sim::CollisionRegistry,
    block: u32,
    position: [i32; 3],
) -> Option<Vec<BoxBounds>> {
    let world_offset = registry.block_shape_offset(block, position)?;
    let offset = world_offset
        - sim::Vec3::new(
            f64::from(position[0]),
            f64::from(position[1]),
            f64::from(position[2]),
        );
    Some(
        registry
            .collision_shapes(block)?
            .iter()
            .map(|shape| {
                let min = shape.min + offset;
                let max = shape.max + offset;
                ([min.x, min.y, min.z], [max.x, max.y, max.z])
            })
            .collect(),
    )
}

/// The local outcome of one click, which sets the prediction flag and swing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalUse {
    Interact,
    Place,
    /// The held item's own use on the block succeeded without placing anything, as
    /// vanilla's brush does; it starts a held use and does not swing.
    UseItem,
    Nothing,
}

impl LocalUse {
    /// Whether the clicked block's own use succeeds before the held item's use on it.
    /// `held` and `clicked_state` carry the values of [`UseSurroundings::held`] and
    /// [`UseSurroundings::clicked_canonical_state`].
    pub fn block_takes_use(
        item: &VerifiedNetworkItemStack,
        clicked: BlockFact,
        clicked_state: Option<&str>,
        held: BlockFact,
        sneaking: bool,
        caps: &GameModeCapabilities,
    ) -> bool {
        let holding = item.network_id() != 0 && item.count() > 0;
        // Sneaking with an item uses the item instead of the block.
        let block_interaction = if clicked.traits.contains(T::RESPAWN_ANCHOR) {
            respawn_anchor::uses_block(held, clicked_state).then_some(Interaction::Other)
        } else {
            interaction(clicked)
        };
        block_interaction.is_some_and(|interaction| interaction.permitted(caps))
            && !(sneaking && holding)
    }

    /// A block use the capabilities deny falls through to item use, as vanilla's does.
    pub fn resolve(
        item: &VerifiedNetworkItemStack,
        clicked: [i32; 3],
        face: u8,
        surroundings: &UseSurroundings,
        caps: &GameModeCapabilities,
    ) -> Self {
        if Self::block_takes_use(
            item,
            surroundings.clicked,
            surroundings.clicked_canonical_state.as_deref(),
            surroundings.held,
            surroundings.sneaking,
            caps,
        ) {
            return Self::Interact;
        }
        if !caps.can_build || item.block_runtime_id() == 0 || item.count() == 0 {
            return Self::Nothing;
        }
        // Ladders require a side face even if the destination is free.
        if surroundings.held.traits.contains(T::LADDER) && face < 2 {
            return Self::Nothing;
        }
        if face == 1 && surroundings.stands_on_full_candles() {
            return Self::Nothing;
        }
        let (cell, free) = surroundings.destination(clicked, face);
        let placed = surroundings
            .placed_boxes
            .as_deref()
            .unwrap_or(std::slice::from_ref(&FULL_CELL));
        let blocked = std::iter::once(&surroundings.player_box)
            .chain(&surroundings.actor_boxes)
            .any(|bounds| placed.iter().any(|local| overlaps(cell, *local, *bounds)));
        if free && !blocked {
            Self::Place
        } else {
            Self::Nothing
        }
    }

    /// The local outcome of a use on an actor; whether the press goes on to the held item is
    /// [`ActorUseOutcome::takes_press`].
    pub const fn for_actor(outcome: ActorUseOutcome) -> Self {
        match outcome {
            ActorUseOutcome::Interacts => Self::Interact,
            ActorUseOutcome::UsesItem | ActorUseOutcome::Blocked => Self::Nothing,
        }
    }

    /// A brush can use any non-air block if the player can build and neither interaction
    /// nor placement consumed the press.
    pub fn or_brush(
        self,
        brush: bool,
        clicked_air: bool,
        item: &VerifiedNetworkItemStack,
        caps: &GameModeCapabilities,
    ) -> Self {
        if self == Self::Nothing && brush && !clicked_air && caps.can_build && item.count() > 0 {
            Self::UseItem
        } else {
            self
        }
    }

    const fn swing(self) -> Option<SwingSource> {
        match self {
            Self::Interact => Some(SwingSource::Interact),
            Self::Place => Some(SwingSource::Build),
            // Vanilla swings only for a use result carrying its swing bit; the brush's has none.
            Self::UseItem | Self::Nothing => None,
        }
    }
}

/// What the latest press has done so far, for the uses that may still follow it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum PressResult {
    #[default]
    Nothing,
    /// The main hand's click may have acted in a way only the server knows.
    ServerDecides,
    /// A held repeat used a block.
    RepeatUsedBlock,
    /// A block interaction or placement consumed the press.
    Consumed,
}

/// Press latch and the held-repeat schedule.
#[derive(Debug, Default)]
pub struct BlockUseRuntime {
    stopping: bool,
    stop_repress: bool,
    pub inventory: HeldPlacementInventory,
    latched_press: bool,
    /// Position and runtime id of the block whose latched press waits for an owed server release.
    deferred_target: Option<([i32; 3], u32)>,
    waiting_for_authority: bool,
    last_use: Option<Duration>,
    /// The last success was a block interaction.
    slow_repeat: bool,
    /// Tick whose block interaction consumes the item-use press.
    interacted_tick: Option<u64>,
    press_result: PressResult,
    /// A target's claim on the pose survives a screen interrupting the hold.
    held_pose_suppressed: bool,
    position_authority: Option<(SessionGeneration, PositionAuthorityGeneration)>,
    pub intention: BuildIntention,
    selected_item: Option<(u8, i32, i32)>,
    rejected_tick: Option<u64>,
    /// Failed held targets already sent in one tick, retained across transport retries.
    failed_repeats: Option<(u64, HashSet<PlacementTarget>)>,
}

/// One held-use repeat's timing inputs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RepeatClock {
    /// Monotonic elapsed time, retaining the caller's sub-millisecond precision.
    pub now: Duration,
    pub sneaking: bool,
    /// Full 3D speed in blocks per second.
    pub speed: f32,
    pub survival: bool,
}

impl RepeatClock {
    /// Noncreative modes share the survival repeat floor and pick reach.
    pub fn for_game_mode(
        now: Duration,
        sneaking: bool,
        speed: f32,
        game_mode: Option<protocol::PlayerGameMode>,
    ) -> Self {
        Self {
            now,
            sneaking,
            speed,
            survival: game_mode != Some(protocol::PlayerGameMode::Creative),
        }
    }

    /// Times a build action from the tick-end state it observes.
    pub fn for_state(
        now: Duration,
        state: &crate::movement::UnsentSampleView,
        game_mode: Option<protocol::PlayerGameMode>,
    ) -> Self {
        let speed = state
            .displacement
            .map(|axis| axis * simulation_clock::TICKS_PER_SECOND as f32)
            .into_iter()
            .map(|axis| axis * axis)
            .sum::<f32>()
            .sqrt();
        Self::for_game_mode(now, state.sneaking, speed, game_mode)
    }
}

impl BlockUseRuntime {
    /// Returns the successful destination retained until the held action stops.
    pub fn last_success_destination(&self) -> Option<[i32; 3]> {
        self.intention.last_success_destination()
    }

    /// A slot or item-type change revokes a refused attempt while preserving the held action.
    pub fn selection_changed(&mut self, selection: &crate::mining::FrozenMiningSelection) -> bool {
        let identity = (
            selection.slot,
            selection.item.network_id(),
            selection.item.block_runtime_id(),
        );
        let changed = self
            .selected_item
            .is_some_and(|previous| previous != identity);
        self.selected_item = Some(identity);
        if changed {
            self.rejected_tick = None;
            if self.deferred_target().is_some() {
                self.clear_press();
            }
        }
        changed
    }

    /// Keeps the latched press on `block` until an owed server release is out or the selection
    /// changes.
    pub fn defer_press(&mut self, block: ([i32; 3], u32)) {
        self.deferred_target = Some(block);
    }

    /// Position and runtime id of the only block a press waiting for a server release may act on.
    pub fn deferred_target(&self) -> Option<([i32; 3], u32)> {
        self.deferred_target.filter(|_| self.latched_press)
    }

    /// Cancels pending presses without dropping the repeat schedule or a stop destination.
    pub fn clear_press(&mut self) {
        self.rejected_tick = None;
        self.latched_press = false;
        self.deferred_target = None;
        self.stop_repress = false;
    }

    pub fn clear(&mut self) {
        self.rejected_tick = None;
        self.stopping = false;
        self.stop_repress = false;
        self.latched_press = false;
        self.deferred_target = None;
        self.slow_repeat = false;
        self.intention = BuildIntention::default();
    }

    /// Latches eligible input and suspends attempts until movement authority is ready.
    pub fn observe_use(
        &mut self,
        held: bool,
        pressed: bool,
        attacking: bool,
        authority_ready: bool,
    ) -> bool {
        self.waiting_for_authority = !authority_ready;
        if attacking || !(held || pressed || self.latched_press) {
            self.clear();
            return false;
        }
        if pressed {
            self.clear();
        }
        self.latched_press |= pressed;
        true
    }

    /// Commits the use schedule after transport admission, retaining refused presses for retry.
    /// `takes_press` says whether the target's own use owns the press, so the held item's
    /// use skips it.
    #[allow(clippy::too_many_arguments)]
    pub fn admit(
        &mut self,
        trigger: ItemUseTrigger,
        due: Duration,
        tick: u64,
        local_use: LocalUse,
        takes_press: bool,
        clock: RepeatClock,
        admitted: bool,
    ) -> bool {
        if admitted {
            self.record(trigger, due, tick, local_use, takes_press, clock);
        } else if trigger == ItemUseTrigger::PlayerInput {
            self.latched_press = true;
        }
        admitted
    }

    /// Position corrections revoke pending presses while retaining admitted holds and inventory.
    pub fn synchronize(&mut self, authority: (SessionGeneration, PositionAuthorityGeneration)) {
        if let Some(previous) = self.position_authority
            && previous != authority
        {
            self.rejected_tick = None;
            if previous.0 == authority.0 {
                self.latched_press = false;
            } else {
                *self = Self::default();
            }
        }
        self.position_authority = Some(authority);
    }

    /// The trigger due now; each buffered pick may use an elapsed repeat deadline.
    pub fn due(
        &self,
        held: bool,
        _tick: u64,
        clock: RepeatClock,
    ) -> Option<(ItemUseTrigger, Duration)> {
        if self.waiting_for_authority {
            return None;
        }
        if self.latched_press {
            return Some((ItemUseTrigger::PlayerInput, clock.now));
        }
        if !held {
            return None;
        }
        let interval = repeat_interval_millis(
            clock.sneaking,
            self.slow_repeat || self.intention.unlined(),
            clock.speed,
            clock.survival,
        );
        let due = self.last_use.map_or(Duration::ZERO, |last| {
            last.saturating_add(Duration::from_millis(interval))
        });
        (clock.now > due).then_some((ItemUseTrigger::SimulationTick, due))
    }

    /// Whether the use press resolved on `tick` interacted with a block.
    pub fn interacted_at(&self, tick: u64) -> bool {
        self.interacted_tick == Some(tick)
    }

    /// A press block use has latched but not yet resolved; item use waits for it.
    pub const fn press_pending(&self) -> bool {
        self.latched_press
    }

    /// Whether the latest press went to the target's own use or placed something, so the held
    /// item's use skips it.
    pub const fn press_consumed(&self) -> bool {
        matches!(self.press_result, PressResult::Consumed)
    }

    /// Whether the off hand's air use must wait for a new press.
    pub fn holds_off_offhand(&self) -> bool {
        self.press_result != PressResult::Nothing
    }

    /// Leaves the press to the main hand's click, unless the press is already consumed.
    pub fn leave_press_to_server(&mut self) {
        if self.press_result == PressResult::Nothing {
            self.press_result = PressResult::ServerDecides;
        }
    }

    /// Whether the off hand stays off blocks too for the rest of the hold. The server's answer
    /// can change the clicked block so that the main hand's item no longer acts on it.
    pub fn server_decides_press(&self) -> bool {
        self.press_result == PressResult::ServerDecides
    }

    /// Withhold the held-item pose until the press resolves, and for the rest of
    /// the hold if the target took the press or a repeat interacted.
    pub const fn suppresses_held_pose(&self) -> bool {
        self.latched_press || self.stop_repress || self.held_pose_suppressed
    }

    /// Suppresses the pose when a target takes Use, independently of packet admission.
    pub fn suppress_held_pose_for_interaction(&mut self) {
        self.held_pose_suppressed = true;
    }

    /// A new press expired unsent: its hold keeps neither the previous pose suppression nor an
    /// idle off hand. A consumed press still skips item use.
    pub fn expire_press(&mut self) {
        self.held_pose_suppressed = false;
        if !self.press_consumed() {
            self.press_result = PressResult::Nothing;
        }
    }

    /// A new press edge starts without the previous press's resolution.
    pub fn forget_press_resolution(&mut self) {
        self.press_result = PressResult::Nothing;
        self.held_pose_suppressed = false;
    }

    /// Records an attempt. As in vanilla, a failed repeat keeps its schedule, so it
    /// remains eligible for the next buffered pick. `takes_press` is whether the target's
    /// own use owns a press, whether or not that use succeeds.
    pub fn record(
        &mut self,
        trigger: ItemUseTrigger,
        due: Duration,
        tick: u64,
        local_use: LocalUse,
        takes_press: bool,
        clock: RepeatClock,
    ) {
        self.rejected_tick = None;
        self.latched_press = false;
        if trigger == ItemUseTrigger::PlayerInput {
            self.press_result = if takes_press || local_use != LocalUse::Nothing {
                PressResult::Consumed
            } else {
                PressResult::Nothing
            };
            self.held_pose_suppressed |= self.press_consumed();
            if local_use == LocalUse::Interact {
                self.interacted_tick = Some(tick);
            }
        } else if local_use == LocalUse::Interact {
            self.suppress_held_pose_for_interaction();
        }
        if local_use == LocalUse::Nothing {
            return;
        }
        if self.press_result == PressResult::Nothing {
            self.press_result = PressResult::RepeatUsedBlock;
        }
        let moving = clock.speed.is_finite() && clock.speed > 0.0;
        self.last_use = Some(match trigger {
            ItemUseTrigger::SimulationTick if moving => {
                due.max(clock.now.saturating_sub(REPEAT_MAX_LAG))
            }
            ItemUseTrigger::SimulationTick | ItemUseTrigger::PlayerInput => clock.now,
        });
        self.slow_repeat = local_use == LocalUse::Interact;
    }
}

/// Allows failed crop attempts with empty hands, hoes and pickaxes. Other non-block
/// uses need a predicted interaction, seed planting or item use on the block, such as a
/// brush's, until their successful-use timing is modeled. Buckets refuse repeats.
pub fn repeats_while_held(
    item: &VerifiedNetworkItemStack,
    bucket: bool,
    local_use: LocalUse,
    clicked: BlockFact,
    traits: ItemTraits,
) -> bool {
    let passive_crop_use = clicked.family == ModelFamily::Crop
        && (item.is_empty()
            || traits.contains(ItemTraits::HOE)
            || traits.contains(ItemTraits::PICKAXE));
    item.block_runtime_id() != 0
        || (!bucket && (local_use != LocalUse::Nothing || passive_crop_use))
}

/// The cell and state a switch use predicts within the observed world for a player facing `yaw`.
pub fn predicted_toggle(
    collisions: &PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
    world: &sim::PaletteWorld<'_>,
    position: [i32; 3],
    clicked: u32,
    yaw: f32,
) -> Option<([i32; 3], u32)> {
    if world.primary_runtime_id(position).ok()? != clicked {
        return None;
    }
    let fact = collisions.block_facts(mode, clicked);
    if fact.family == ModelFamily::Door {
        return predicted_door_toggle(collisions, mode, world, position, clicked);
    }
    if fact.family == ModelFamily::Gate {
        return clicked::toggled_gate(collisions, mode, clicked, yaw).map(|gate| (position, gate));
    }
    let states = toggled_states(fact, collisions.block_canonical_state(mode, clicked)?)?;
    let block = collisions.block_state_runtime_id(
        mode,
        assets::facts::BlockStateIdentity::Compiled(
            collisions.block_facts(mode, clicked).identity?,
        ),
        &states,
    )?;
    Some((position, block))
}

/// Resolves both door cells and changes only the lower half's effective open state.
fn predicted_door_toggle(
    collisions: &PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
    world: &sim::PaletteWorld<'_>,
    position: [i32; 3],
    clicked: u32,
) -> Option<([i32; 3], u32)> {
    let fact = collisions.block_facts(mode, clicked);
    if !fact.traits.contains(T::TOGGLES_BY_HAND) {
        return None;
    }
    let clicked_states =
        serde_json::from_str(collisions.block_canonical_state(mode, clicked)?).ok()?;
    let upper = toggle_bit(fact, &clicked_states, P::UpperBlockBit)?;
    let mut neighbor = position;
    neighbor[1] = neighbor[1].checked_add(if upper { -1 } else { 1 })?;
    let partner = world.primary_runtime_id(neighbor).ok()?;
    if collisions.block_facts(mode, partner).identity != fact.identity {
        return None;
    }
    let (lower_position, lower) = if upper {
        (neighbor, partner)
    } else {
        (position, clicked)
    };
    let mut states = serde_json::from_str(collisions.block_canonical_state(mode, lower)?).ok()?;
    let open = toggle_bit(fact, &states, P::OpenBit)?;
    crate::placement_state::set_bit(&mut states, P::OpenBit.name(), !open)?;
    let block = collisions.block_state_runtime_id(
        mode,
        assets::facts::BlockStateIdentity::Compiled(fact.identity?),
        &states,
    )?;
    Some((lower_position, block))
}

/// Reads a generated boolean domain without changing its canonical representation.
fn toggle_bit(
    fact: BlockFact,
    states: &serde_json::Map<String, serde_json::Value>,
    property: P,
) -> Option<bool> {
    crate::placement_state::valid_property(fact, states, property)?;
    let value = crate::placement_state::value(states, property.name())?;
    value
        .as_bool()
        .or_else(|| value.as_u64().map(|bit| bit != 0))
}

/// Trapdoors and levers flip `open_bit`; an unpressed button presses.
/// Door use needs the paired world cells and is resolved by `predicted_toggle`.
/// Fence gates may turn toward the player and are resolved there too.
pub fn toggled_states(
    fact: BlockFact,
    canonical_state: &str,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    if !fact.traits.contains(T::TOGGLES_BY_HAND) {
        return None;
    }
    let (property, press_only) = match fact.family {
        ModelFamily::Lever | ModelFamily::Trapdoor => (P::OpenBit.name(), false),
        ModelFamily::Button => (P::ButtonPressedBit.name(), true),
        _ => return None,
    };
    let mut states =
        serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(canonical_state).ok()?;
    let entry = states.get_mut(property)?;
    // Typed values carry the bit in `value`.
    let bit = match entry {
        serde_json::Value::Object(typed) => typed.get_mut("value")?,
        plain => plain,
    };
    let set = match bit {
        serde_json::Value::Bool(value) => *value,
        serde_json::Value::Number(value) => value.as_u64()? != 0,
        _ => return None,
    };
    if press_only && set {
        return None;
    }
    *bit = match bit {
        serde_json::Value::Bool(_) => serde_json::Value::Bool(!set),
        _ => serde_json::Value::from(u8::from(!set)),
    };
    Some(states)
}

pub use crate::placement_prediction::{PlacementContext, PredictedPlacement, predicted_placement};

pub fn held_block_store_id(stream: &impl crate::GameplayWorld, item_block: i32) -> Option<u32> {
    // Vanilla block-item descriptors preserve all runtime-id bits.
    // Our signed retained field is not a negative-id validity check: hashes may set bit 31.
    let block = u32::from_ne_bytes(item_block.to_ne_bytes());
    if block == 0 || block == u32::MAX {
        return None;
    }
    let resolved = stream.resolve_block_network_id(block);
    (resolved != stream.air_block_id()).then_some(resolved)
}

/// Resolves the block to place without changing the stack sent back to the server.
/// A valid palette ID can name a different block item. Only substitute a vanilla
/// cube when its item name determines the state and the registry does not declare
/// a different block.
pub fn held_placement_block(
    world: &client_world::WorldAuthority,
    collisions: &PhysicsCollisionRegistries,
    item: &VerifiedNetworkItemStack,
) -> Option<u32> {
    let block = held_block_store_id(world, item.block_runtime_id())?;
    let mode = world.network_id_mode();
    if item.metadata() == 0
        && let Some(name) = world.item_identifier(item.network_id())
        && let Some(carried) = collisions.block_identifier(mode, block)
        && carried != name.as_ref()
        && collisions.custom_placement_state(mode, block).is_none()
        && world
            .item_block_placer(item.network_id())
            .is_none_or(|declared| declared == name.as_ref())
        && let Some(cube) = collisions.block_state_runtime_id(
            mode,
            assets::facts::BlockStateIdentity::Named(&name),
            &Default::default(),
        )
        && collisions.block_is_full_cube(mode, cube)
        && world.block_network_id(cube).is_some()
    {
        return Some(cube);
    }
    Some(block)
}

/// A successful hold starts once, then swings before its transaction and inventory delta.
#[allow(clippy::too_many_arguments)]
pub fn use_packets(
    (observed, block_network_id): (&FrozenBlockObservation, u32),
    main_miss: Option<&MainMiss>,
    player_position: [f32; 3],
    trigger: ItemUseTrigger,
    local_use: LocalUse,
    start_destination: Option<[i32; 3]>,
    change: Option<protocol::PredictedSlotChange>,
    local_runtime_id: u64,
    mut try_swing: impl FnMut(u64) -> bool,
    tick: u64,
) -> Vec<protocol::Packet> {
    let request =
        |hand, (observed, block_network_id): (&FrozenBlockObservation, u32)| BlockUseRequest {
            hand,
            block_position: observed.target.position,
            face: observed.target.face,
            selected_slot: observed.selection.slot,
            selected_item: observed.selection.item.clone(),
            player_position,
            relative_hit: observed.target.relative_hit,
            block_runtime_id: u64::from(block_network_id),
        };
    // Server-only interactions still get the first chance to consume the click. Both
    // transactions retain their own hit and enter the transport as one ordered batch.
    let mut packets = Vec::with_capacity(3 + usize::from(main_miss.is_some()));
    let hand = match main_miss {
        None => protocol::ItemUseHand::Mainhand,
        Some(miss) => {
            let miss = match miss {
                MainMiss::Block(hit, block) => Some(protocol::click_block_transaction_packet(
                    request(protocol::ItemUseHand::Mainhand, (hit, *block)),
                    trigger,
                    false,
                    None,
                )),
                // Like the air path, an empty hand or a held repeat clicks nothing.
                MainMiss::Air(main) => {
                    (trigger == ItemUseTrigger::PlayerInput && !main.item.is_empty()).then(|| {
                        protocol::click_air_packet(
                            protocol::HeldItemRequest {
                                hand: protocol::ItemUseHand::Mainhand,
                                selected_slot: main.slot,
                                selected_item: main.item.clone(),
                                player_position,
                            },
                            None,
                        )
                    })
                }
            };
            match miss.transpose() {
                Ok(miss) => packets.extend(miss),
                Err(_) => return Vec::new(),
            }
            protocol::ItemUseHand::Offhand
        }
    };
    let Ok(packet) = protocol::click_block_transaction_packet(
        request(hand, (observed, block_network_id)),
        trigger,
        local_use != LocalUse::Nothing,
        change,
    ) else {
        return Vec::new();
    };
    if local_use != LocalUse::Nothing
        && let Some(destination) = start_destination
    {
        packets.push(protocol::start_item_use_on_packet(
            local_runtime_id,
            observed.target.position,
            destination,
            observed.target.face,
        ));
    }
    if let Some(source) = local_use.swing().filter(|_| try_swing(tick)) {
        packets.push(protocol::swing_arm_packet(local_runtime_id, source));
    }
    packets.push(packet);
    packets
}

#[cfg(test)]
mod tests;

mod respawn_anchor;

mod admission;
mod intention;
pub use intention::{BuildIntention, PlacementTarget, orientation_sensitive};

mod packets;
pub use packets::{HeldPlacementInventory, MainMiss, UseTargets};

mod stopping;

mod surroundings;
pub use surroundings::UsePose;

mod pick;
pub use pick::{BlockPick, PickResult};

mod clicked;
mod vessel;
pub(crate) use clicked::{candle_cake, eaten_cake};
pub(crate) use vessel::{VesselUse, VesselWorld};

mod seed;
pub use seed::item_seed;
use seed::{seed_for_stack, seed_planting_cell};

mod paired_item;
use paired_item::{paired_item_block, paired_item_fits};

mod plan;
pub use plan::{UseFacts, UsePlan, UseScene};

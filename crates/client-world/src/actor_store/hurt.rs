use assets::facts::entity::NativeEntityClass;
use std::sync::Arc;

use protocol::{
    ActorKind, ActorMetadataValue, ActorStatusEvent, ActorStatusKind, ActorTakeItemEvent,
};
use protocol_ids::{ActorDataKey, ActorFlag, Attribute};

use super::{ActorApplyResult, ActorSnapshot, ActorStore};

/// Completed actor ticks the hurt tint and damage animations stay active.
pub const HURT_DURATION_TICKS: u8 = render_api::BEDROCK_112.hurt_ticks;
/// Alpha of the red damage overlay while hurt or dying; needs independent measurement.
pub const HURT_OVERLAY_ALPHA: f32 = 0.4;
/// Ticks a dying actor takes to tip fully over; needs independent measurement.
pub const DEATH_DURATION_TICKS: u8 = 20;
/// Squared tip-over fraction gained per death tick after the first.
const DEATH_TIP_RATE: f32 = 0.08;

/// Ticks a derived `velocity` stays readable after the last applied movement before it
/// decays to zero; moving actors receive move updates every tick.
const VELOCITY_IDLE_TICKS: u32 = 10;

/// Ticks a picked-up item presentation takes to reach its collector.
pub const PICKUP_DURATION_TICKS: u8 = 3;

/// Sequences a knockback impulse stays attributable to a hurt event; needs measurement.
const KNOCKBACK_FRESH_SEQUENCES: u64 = 32;

/// Most undrained status notices retained; further ones are dropped.
pub const MAX_STATUS_NOTICES: usize = 256;

/// A decoded actor status event with the actor's pose at the time, for particle and sound consumers.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorStatusNotice {
    pub runtime_id: u64,
    pub kind: ActorStatusKind,
    pub data: i32,
    /// Actor feet position.
    pub position: [f32; 3],
    /// Bounding-box height, when the actor streams one.
    pub height: Option<f32>,
    /// Eating attachment for Feed; actor feet for other kinds.
    pub eating_position: [f32; 3],
    /// The hook's state for fishing events on a fishing hook; `None` otherwise.
    pub fishing: Option<FishingHookPose>,
}

/// A dropped item flying to the actor that collected it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorPickup {
    pub collector_runtime_id: u64,
    /// Ticks elapsed, saturating at [`PICKUP_DURATION_TICKS`].
    pub ticks: u8,
}

/// Previous health and the independent actor countdown consumed by the heart renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorDamageState {
    pub previous_health: f32,
    pub remaining_ticks: u8,
}

impl Default for ActorDamageState {
    fn default() -> Self {
        Self {
            previous_health: super::DEFAULT_PLAYER_HEALTH,
            remaining_ticks: 0,
        }
    }
}

impl ActorDamageState {
    /// Whether the previous-health and blinking-background layers draw on this tick.
    #[must_use]
    pub fn flash_active(self) -> bool {
        self.remaining_ticks > 9 && (self.remaining_ticks / 3) % 2 == 1
    }
}

/// Client-derived damage and death presentation state, advanced per tick.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ActorStatus {
    pub(crate) creeper_swell: super::creeper::CreeperSwell,
    /// A shulker's lid-open fraction as its box shows it.
    pub(super) shulker_peek: f32,
    pub(super) terrain_interlock: super::terrain_interlock::TerrainInterlock,
    pub(super) movement_interpolation: super::movement_interpolation::MovementInterpolation,
    /// Teleports applied over this lifetime; later ordinary moves never hide one.
    pub teleports: u64,
    /// Vanilla velocity per tick, distinct from query-derived movement speed.
    pub(crate) native_velocity: [f32; 3],
    /// Completed ticks since the last applied movement update.
    pub(crate) motion_idle_ticks: u32,
    /// Consecutive gliding ticks; vanilla advances them only for the input-driven local player.
    pub fall_fly_ticks: u32,
    /// Ticks of hurt state remaining.
    pub hurt_time: u8,
    pub damage: ActorDamageState,
    /// Signed native shake countdown, set verbatim by ActorEvent::Shake.
    pub shake_time: i32,
    /// Completed ticks since a server-confirmed kinetic hit in the current item use.
    pub(crate) kinetic_hit_ticks: Option<u32>,
    /// The current hurt came without damage, so it shows no red flash.
    pub skip_red_flash: bool,
    /// Damage direction in degrees; network hurt events reset it to zero.
    pub hurt_direction: Option<f32>,
    /// Ticks elapsed since death, saturating at [`DEATH_DURATION_TICKS`].
    pub death_time: u8,
    /// Full duration since death, including time before the native class was known.
    pub(super) elapsed_death_ticks: u32,
    /// Whether this death has completed its one-time player visibility transition.
    pub(super) player_death_completed: bool,
    pub(crate) boss_death_time: u16,
    pub(crate) cloud_start_tick: Option<u32>,
    pub(crate) cloud_particles_expired: bool,
    pub dead: bool,
    /// Commit sequence of the latest death observed in this lifetime; zero before any.
    pub(crate) death_revision: u64,
    /// `age_ticks` when the fuse metadata was last received.
    pub fuse_age_ticks: u32,
    /// Ticks since the actor spawned; drives dropped-item spin and bob phase.
    pub age_ticks: u32,
    /// A thrown trident's ticks with its return flag set, which lengthen its loyalty rope.
    pub(super) loyalty_return_ticks: u32,
    pub(super) fire: super::fire::FireAnimation,
    /// Runtime ID and spawn revision of the dragon's last selected healing crystal.
    pub(crate) healing_crystal: Option<(u64, u64)>,
    pub pickup: Option<ActorPickup>,
    /// The body yaw the client predicts this frame for a vehicle it steers, which the rig
    /// draws instead of easing between its ticks.
    pub predicted_render_yaw: Option<f32>,
    /// Body water/lava contact; `None` before the first successful world sample.
    pub fluid: Option<(bool, bool)>,
    /// Breathing point below a liquid surface; `None` before the first world sample.
    pub breathing_submerged: Option<bool>,
    /// Bed orientation in degrees under a sleeping actor, sampled from the world.
    pub sleep_rotation: Option<f32>,
    /// Haste and Mining Fatigue the server last reported, which set the Java swing length.
    pub(crate) swing_effects: actor_animation::SwingEffects,
    /// Effects the server last reported that change how the actor moves.
    pub movement_effects: ActorMovementEffects,
    /// How far a horse has reared after its latest tick, which moves its rider's seat.
    pub(crate) rearing: f32,
    /// The movement speed attribute with the effects that arrived since the server sent it.
    pub movement_speed: Option<crate::MovementSpeedAttribute>,
}

/// Effects that change how a mob the client predicts moves; an effect holds its amplifier.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ActorMovementEffects {
    pub jump_boost: Option<i32>,
    pub levitation: Option<i32>,
    pub slow_falling: bool,
}

impl ActorMovementEffects {
    /// Applies one MobEffect change, ignoring effects that leave movement alone.
    pub(crate) fn apply(&mut self, effect_id: i32, amplifier: Option<i32>) {
        use protocol_ids::Effect;
        match Effect::from_wire(effect_id) {
            Some(Effect::JumpBoost) => self.jump_boost = amplifier,
            Some(Effect::Levitation) => self.levitation = amplifier,
            Some(Effect::SlowFalling) => self.slow_falling = amplifier.is_some(),
            _ => {}
        }
    }
}

impl ActorStatus {
    /// Returns the signed death counter sampled by native camera effects.
    #[must_use]
    pub fn native_death_ticks(&self) -> i16 {
        self.elapsed_death_ticks as i16
    }

    /// Death ticks presented to animations, including the longer boss sequences.
    #[must_use]
    pub fn death_ticks(&self) -> u16 {
        if self.boss_death_time != 0 {
            self.boss_death_time
        } else {
            u16::from(self.death_time)
        }
    }

    /// Whether the red damage overlay should tint the actor this frame.
    #[must_use]
    pub fn overlay_active(&self) -> bool {
        (self.hurt_time > 0 && !self.skip_red_flash) || self.dead
    }

    /// Fraction of the 90° death tip-over at `partial_tick`, or `None` while alive.
    /// It eases out as `√((ticks − 1) · 0.08)` and lands during the fourteenth tick.
    #[must_use]
    pub fn death_progress(&self, partial_tick: f32) -> Option<f32> {
        if !self.dead {
            return None;
        }
        let ticks = f32::from(self.death_time) + partial_tick.clamp(0.0, 1.0);
        Some(((ticks - 1.0).max(0.0) * DEATH_TIP_RATE).sqrt().min(1.0))
    }

    pub(super) fn tick(&mut self) {
        self.age_ticks = self.age_ticks.saturating_add(1);
        self.motion_idle_ticks = self.motion_idle_ticks.saturating_add(1);
        self.fire.tick(self.age_ticks);
        if let Some(pickup) = &mut self.pickup {
            pickup.ticks = pickup.ticks.saturating_add(1).min(PICKUP_DURATION_TICKS);
        }
        self.hurt_time = self.hurt_time.saturating_sub(1);
        self.damage.remaining_ticks = self.damage.remaining_ticks.saturating_sub(1);
        // Vanilla's actor tick decrements only positive
        // shake values. Zero and well-formed negative server values stay unchanged.
        if self.shake_time > 0 {
            self.shake_time -= 1;
        }
        if self.dead {
            self.elapsed_death_ticks = self.elapsed_death_ticks.saturating_add(1);
            self.death_time = self.death_time.saturating_add(1).min(DEATH_DURATION_TICKS);
        }
    }

    /// Advances confirmed impact timing only while the actor continues its item use.
    pub(super) fn advance_kinetic_hit(&mut self, using_item: bool) {
        self.kinetic_hit_ticks = if using_item {
            self.kinetic_hit_ticks.map(|ticks| ticks.saturating_add(1))
        } else {
            None
        };
    }

    fn die(&mut self) {
        self.creeper_swell.clear();
        self.player_death_completed = false;
        self.dead = true;
    }

    fn revive(&mut self) {
        self.hurt_time = 0;
        self.hurt_direction = None;
        self.death_time = 0;
        self.elapsed_death_ticks = 0;
        self.boss_death_time = 0;
        self.dead = false;
    }
}

impl ActorSnapshot {
    /// Advances the ordinary actor clocks and the Wither's longer death animation.
    pub(super) fn tick_status(&mut self) {
        self.status.tick();
        // A derived velocity describes the last reported motion; once move updates stop
        // and no interpolation still owes a positional target, it decays to zero so a
        // settled actor does not keep reading as moving. Rotation-only updates restart
        // the counters without moving the position, so the poses decide, not the ticks;
        // the target comparison uses the surface-lifted y a grounded actor converges to.
        let positional_target_pending = self.interpolation_ticks_remaining > 0
            && self.position != self.lifted_received_position();
        if self.status.motion_idle_ticks > VELOCITY_IDLE_TICKS
            && !positional_target_pending
            && !self.status.movement_interpolation.has_queued()
        {
            self.velocity = [0.0; 3];
        }
        self.sync_wither_death();
    }

    pub(super) fn sync_wither_death(&mut self) {
        if self.status.dead && self.entity_fact.is_wither() {
            self.status.boss_death_time =
                self.status
                    .elapsed_death_ticks
                    .min(u32::from(actor_animation::WITHER_DEATH_TICKS)) as u16;
        }
    }

    /// Restores depleted health on an alive notice without resetting a living actor's clocks.
    fn apply_spawn_alive(&mut self) {
        if let Some(health) = self.attributes.get_mut(Attribute::Health.wire_name()) {
            if health.current > 0.0 {
                return;
            }
            health.current = health.max;
        } else if !self.status.dead {
            return;
        }
        self.status.revive();
    }

    /// Where this actor's eating crumbs scatter from: a player's mouth, else its position.
    pub fn eating_position(&self) -> [f32; 3] {
        let mut position = self.position;
        position[1] += self.network_position_offset();
        if matches!(self.kind, protocol::ActorKind::Player { .. }) {
            let offset = super::placement::seat_world_offset([0.0, -0.2, 0.2], self.head_yaw);
            for (component, offset) in position.iter_mut().zip(offset) {
                *component += offset;
            }
        }
        position
    }

    /// Counts a boat's synced hurt time down each tick, as the boat's own tick does, so its rock
    /// settles without further server updates.
    pub(super) fn tick_boat_hurt(&mut self) {
        if self.entity_fact.native_class != NativeEntityClass::Boat {
            return;
        }
        match self.metadata.get_mut(&ActorDataKey::Hurt.wire_value()) {
            Some(ActorMetadataValue::Byte(time)) if *time > 0 => *time -= 1,
            Some(ActorMetadataValue::Short(time)) if *time > 0 => *time -= 1,
            Some(ActorMetadataValue::Int(time)) if *time > 0 => *time -= 1,
            Some(ActorMetadataValue::Long(time)) if *time > 0 => *time -= 1,
            _ => {}
        }
    }

    /// Marks the actor dead when its health attribute reaches zero and alive when it recovers.
    pub(super) fn sync_status_from_health(&mut self) {
        let Some(health) = self.attributes.get(Attribute::Health.wire_name()) else {
            return;
        };
        if !health.current.is_finite() {
            return;
        }
        if health.current <= 0.0 {
            if !self.status.dead {
                self.status.die();
            }
        } else if self.status.dead {
            self.status.revive();
        }
    }
}

impl ActorStore {
    /// Records a death committed at `sequence` for the current lifetime of an admitted actor;
    /// other runtime IDs are ignored.
    pub(crate) fn note_death(&mut self, runtime_id: u64, sequence: u64) {
        if let Some(actor) = self.actors.get_mut(&runtime_id) {
            actor.status.death_revision = sequence;
        }
    }

    pub(super) fn apply_status(&mut self, event: ActorStatusEvent) -> ActorApplyResult {
        let Some(actor) = self.actors.get_mut(&event.runtime_id) else {
            return ActorApplyResult::MissingActor;
        };
        // Nothing plays or draws a stack size, so it must not use up the bounded notices.
        if event.kind == ActorStatusKind::UpdateStackSize {
            if actor.entity_fact.native_class == NativeEntityClass::Item
                && let Some(lifetime) = self.lifetime(event.runtime_id)
            {
                // Bedrock reads only the payload's low byte.
                self.items.set_dropped_count(lifetime, event.data as u8);
            }
            return ActorApplyResult::Updated;
        }
        if self.notices.status_notices.len() < MAX_STATUS_NOTICES {
            self.notices.status_notices.push(ActorStatusNotice {
                runtime_id: event.runtime_id,
                kind: event.kind,
                data: event.data,
                position: actor.position,
                height: actor.bounding_box().map(|(min, max)| max[1] - min[1]),
                eating_position: if event.kind == ActorStatusKind::Feed {
                    actor.eating_position()
                } else {
                    actor.position
                },
                fishing: FishingHookPose::for_event(actor, event.kind),
            });
        }
        match event.kind {
            ActorStatusKind::Hurt | ActorStatusKind::HurtWithoutDamage => {
                actor.status.hurt_time = HURT_DURATION_TICKS;
                actor.status.damage.remaining_ticks = HURT_DURATION_TICKS;
                actor.status.skip_red_flash = event.kind == ActorStatusKind::HurtWithoutDamage;
                actor.status.hurt_direction = Some(0.0);
                self.animation.hurt_java_limbs(event.runtime_id);
            }
            ActorStatusKind::Death => {
                if let Some(health) = actor.attributes.get_mut(Attribute::Health.wire_name()) {
                    health.current = health.min;
                }
                if actor.entity_fact.native_class == NativeEntityClass::EnderDragon {
                    actor.status.dead = true;
                    actor.status.boss_death_time = 1;
                } else if !actor.status.dead {
                    actor.status.die();
                }
            }
            ActorStatusKind::SpawnAlive => actor.apply_spawn_alive(),
            // Entity event 39 (0x27) sets the shake countdown verbatim.
            ActorStatusKind::Shake => actor.status.shake_time = event.data,
            ActorStatusKind::KineticDamageDealt => actor.status.kinetic_hit_ticks = Some(0),
            // Particle-only kinds have no retained actor state.
            _ => {}
        }
        ActorApplyResult::Updated
    }

    pub(super) fn apply_take_item(&mut self, event: ActorTakeItemEvent) -> ActorApplyResult {
        if self
            .actors
            .get(&event.item_runtime_id)
            .is_some_and(|actor| actor.status.pickup.is_none())
        {
            self.start_pickup_visual(event.item_runtime_id, event.collector_runtime_id);
        }
        let Some(item) = self.actors.get_mut(&event.item_runtime_id) else {
            return ActorApplyResult::MissingActor;
        };
        item.status.pickup.get_or_insert(ActorPickup {
            collector_runtime_id: event.collector_runtime_id,
            ticks: 0,
        });
        ActorApplyResult::Updated
    }

    /// Drains the status events decoded since the last call, in arrival order.
    pub(crate) fn take_status_notices(&mut self) -> Vec<ActorStatusNotice> {
        std::mem::take(&mut self.notices.status_notices)
    }

    /// Remembers the latest horizontal knockback impulse the local player received.
    pub(crate) fn note_local_knockback(&mut self, sequence: u64, motion: [f32; 3]) {
        if motion[0].hypot(motion[2]) > f32::EPSILON {
            self.vitals.local_knockback = Some((sequence, [motion[0], motion[2]]));
        }
    }

    /// Direction toward the damage source: opposite the recent knockback, if one is fresh.
    pub(crate) fn hurt_source_direction(&self, sequence: u64) -> Option<[f32; 2]> {
        let (noted, [x, z]) = self.vitals.local_knockback?;
        let length = x.hypot(z);
        (sequence.saturating_sub(noted) <= KNOCKBACK_FRESH_SEQUENCES && length > f32::EPSILON)
            .then(|| [-x / length, -z / length])
    }
}

/// A fishing hook's state at the moment one of its fishing events was applied, kept with the
/// event so its effects still play when the hook is removed in the same packet batch.
#[derive(Debug, Clone, PartialEq)]
pub struct FishingHookPose {
    /// The hook's entity identifier, which selects its sounds.
    pub identifier: Arc<str>,
    /// Bottom of the hook's collision box.
    pub bottom: f32,
    /// Width of the hook's collision box.
    pub width: f32,
    /// Synced offset of the approaching fish from the hook, on x and z.
    pub fish_offset: [f32; 2],
    /// Synced approach angle of the fish, in radians.
    pub fish_angle: f32,
    /// The hook's silent flag, which mutes its sounds.
    pub silent: bool,
}

impl FishingHookPose {
    /// Captures a hook's state for a fishing event; `None` for other kinds and actors, which
    /// ignore these event ids.
    pub(super) fn for_event(actor: &ActorSnapshot, kind: ActorStatusKind) -> Option<Self> {
        if !matches!(
            kind,
            ActorStatusKind::FishHookPosition
                | ActorStatusKind::FishHookBite
                | ActorStatusKind::FishHookTease
        ) || actor.entity_fact.native_class != NativeEntityClass::FishingHook
        {
            return None;
        }
        let ActorKind::Entity { identifier } = &actor.kind else {
            return None;
        };
        let (min, max) = actor.bounding_box()?;
        Some(Self {
            identifier: identifier.clone(),
            bottom: min[1],
            width: max[0] - min[0],
            fish_offset: [
                synced_float(actor, ActorDataKey::FishX),
                synced_float(actor, ActorDataKey::FishZ),
            ],
            fish_angle: synced_float(actor, ActorDataKey::FishAngle),
            silent: actor.flag(ActorFlag::Silent.wire_value()),
        })
    }
}

/// A synced float, reading 0 when the server has not sent it as a float.
fn synced_float(actor: &ActorSnapshot, key: ActorDataKey) -> f32 {
    match actor.metadata.get(&key.wire_value()) {
        Some(ActorMetadataValue::Float(value)) => *value,
        _ => 0.0,
    }
}

#[cfg(test)]
#[path = "fishing_tests.rs"]
mod fishing_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eating_attachment_follows_head_yaw_and_preserves_the_event_pose() {
        for (yaw, horizontal) in [(0.0, [0.0, 0.2]), (90.0, [-0.2, 0.0]), (180.0, [0.0, -0.2])] {
            let protocol::ActorEvent::Spawn(mut player) = spawn() else {
                unreachable!()
            };
            player.kind = protocol::ActorKind::Player {
                uuid: [0; 16],
                username: "test".into(),
            };
            player.position = [1.0, 64.0, 3.0];
            player.head_yaw = yaw;
            player.pitch = 60.0;
            let mut store = ActorStore::new(1, 0);
            store.apply(1, 1, protocol::ActorEvent::Spawn(player));
            store.apply(1, 2, status(ActorStatusKind::Feed));
            store.actors.get_mut(&7).unwrap().position = [9.0; 3];
            let notices = store.take_status_notices();
            let expected = [
                1.0 + horizontal[0],
                64.0 + protocol::PLAYER_NETWORK_OFFSET - 0.2,
                3.0 + horizontal[1],
            ];
            for (actual, expected) in notices[0].eating_position.into_iter().zip(expected) {
                assert!(
                    (actual - expected).abs() < 0.00001,
                    "{actual} != {expected}"
                );
            }
        }
    }

    #[test]
    fn hurt_counts_down_and_death_saturates() {
        let mut status = ActorStatus {
            hurt_time: HURT_DURATION_TICKS,
            ..ActorStatus::default()
        };
        for _ in 0..HURT_DURATION_TICKS {
            assert!(status.overlay_active());
            status.tick();
        }
        assert!(!status.overlay_active());

        status.die();
        for _ in 0..(DEATH_DURATION_TICKS + 5) {
            status.tick();
        }
        assert_eq!(status.death_time, DEATH_DURATION_TICKS);
        assert_eq!(status.death_progress(0.9), Some(1.0));
        assert!(status.overlay_active());
    }

    /// The tip-over starts after one tick, eases out and lies flat from 13.5 ticks.
    #[test]
    fn death_tip_over_eases_out_and_lands_mid_fourteenth_tick() {
        let mut status = ActorStatus::default();
        status.die();
        let mut samples = Vec::new();
        for _ in 0..14 {
            status.tick();
            samples.push((status.death_time, status.death_progress(0.5).unwrap()));
        }
        for (ticks, progress) in samples {
            let expected = ((f32::from(ticks) - 0.5).max(0.0) * 0.08).sqrt().min(1.0);
            assert!(
                (progress - expected).abs() < 1.0e-6,
                "tick {ticks}: {progress} vs {expected}"
            );
        }
        assert_eq!(status.death_progress(0.4), Some(1.0));
    }

    #[test]
    fn native_death_clock_continues_after_the_body_finishes_falling() {
        let mut status = ActorStatus::default();
        status.die();
        for _ in 0..125 {
            status.tick();
        }
        assert_eq!(status.native_death_ticks(), 125);
        assert_eq!(status.death_time, DEATH_DURATION_TICKS);
        status.elapsed_death_ticks = i16::MAX as u32;
        status.tick();
        assert_eq!(status.native_death_ticks(), i16::MIN);
        status.revive();
        assert_eq!(status.native_death_ticks(), 0);
        status.die();
        status.tick();
        assert_eq!(status.native_death_ticks(), 1);
    }

    fn spawn() -> protocol::ActorEvent {
        protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 5,
            runtime_id: 7,
            kind: protocol::ActorKind::Entity {
                identifier: "minecraft:cow".into(),
            },
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: std::sync::Arc::from([]),
            attributes: std::sync::Arc::from([]),
            properties: std::sync::Arc::from([]),
            links: std::sync::Arc::from([]),
        })
    }

    fn status(kind: ActorStatusKind) -> protocol::ActorEvent {
        protocol::ActorEvent::Status(ActorStatusEvent {
            runtime_id: 7,
            kind,
            data: 0,
        })
    }

    /// A boat's streamed hurt time keeps counting down between server updates, whatever
    /// integer width the server streams it as.
    #[test]
    fn boat_hurt_time_counts_down_without_server_updates() {
        for (start, after_two, settled) in [
            (
                ActorMetadataValue::Byte(3),
                ActorMetadataValue::Byte(1),
                ActorMetadataValue::Byte(0),
            ),
            (
                ActorMetadataValue::Short(3),
                ActorMetadataValue::Short(1),
                ActorMetadataValue::Short(0),
            ),
            (
                ActorMetadataValue::Int(3),
                ActorMetadataValue::Int(1),
                ActorMetadataValue::Int(0),
            ),
            (
                ActorMetadataValue::Long(3),
                ActorMetadataValue::Long(1),
                ActorMetadataValue::Long(0),
            ),
        ] {
            let mut store = ActorStore::new(1, 0);
            let protocol::ActorEvent::Spawn(mut boat) = spawn() else {
                unreachable!();
            };
            boat.kind = protocol::ActorKind::Entity {
                identifier: assets::facts::VanillaEntity::Boat.identifier().into(),
            };
            boat.metadata = std::sync::Arc::from([protocol::ActorMetadata {
                key: ActorDataKey::Hurt.wire_value(),
                value: start,
            }]);
            store.apply(1, 1, protocol::ActorEvent::Spawn(boat));
            let hurt = |store: &ActorStore| {
                store.get(7).unwrap().metadata[&ActorDataKey::Hurt.wire_value()].clone()
            };
            store.advance_interpolation_ticks(2);
            assert_eq!(hurt(&store), after_two);
            store.advance_interpolation_ticks(3);
            assert_eq!(hurt(&store), settled);
        }
    }

    #[test]
    fn hurt_event_arms_the_countdown_and_ticks_down() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        assert_eq!(
            store.apply(1, 2, status(ActorStatusKind::Hurt)),
            ActorApplyResult::Updated
        );
        assert_eq!(store.get(7).unwrap().status.hurt_time, HURT_DURATION_TICKS);
        store.advance_interpolation_ticks(3);
        assert_eq!(
            store.get(7).unwrap().status.hurt_time,
            HURT_DURATION_TICKS - 3
        );
    }

    #[test]
    fn shake_event_uses_the_payload_and_only_completed_ticks_decrement_positive_values() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        let shake = |data| {
            protocol::ActorEvent::Status(ActorStatusEvent {
                runtime_id: 7,
                kind: ActorStatusKind::Shake,
                data,
            })
        };
        assert_eq!(store.apply(1, 2, shake(12)), ActorApplyResult::Updated);
        assert_eq!(store.get(7).unwrap().status.shake_time, 12);
        store.advance_interpolation_ticks(0);
        assert_eq!(store.get(7).unwrap().status.shake_time, 12);
        store.advance_interpolation_ticks(3);
        assert_eq!(store.get(7).unwrap().status.shake_time, 9);
        store.advance_interpolation_ticks(10);
        assert_eq!(store.get(7).unwrap().status.shake_time, 0);

        for (sequence, data) in [(3, -1), (4, i32::MIN), (5, 0)] {
            assert_eq!(
                store.apply(1, sequence, shake(data)),
                ActorApplyResult::Updated
            );
            store.advance_interpolation_ticks(2);
            assert_eq!(store.get(7).unwrap().status.shake_time, data);
        }
        store.apply(1, 6, shake(i32::MAX));
        store.advance_interpolation_ticks(1);
        assert_eq!(store.get(7).unwrap().status.shake_time, i32::MAX - 1);
    }

    /// Event 81 arms the hurt countdown but never the red damage flash; a real hit restores it.
    #[test]
    fn hurt_without_damage_skips_the_red_flash() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        store.apply(1, 2, status(ActorStatusKind::HurtWithoutDamage));
        let status_now = store.get(7).unwrap().status;
        assert_eq!(status_now.hurt_time, HURT_DURATION_TICKS);
        assert!(!status_now.overlay_active());
        store.apply(1, 3, status(ActorStatusKind::Hurt));
        assert!(store.get(7).unwrap().status.overlay_active());
    }

    #[test]
    fn take_item_starts_pickup_and_saturates() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        let take = protocol::ActorEvent::TakeItem(ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 99,
        });
        assert_eq!(store.apply(1, 2, take), ActorApplyResult::Updated);
        store.advance_interpolation_ticks(u32::from(PICKUP_DURATION_TICKS) + 4);
        let status = store.get(7).unwrap().status;
        assert_eq!(
            status.pickup.map(|pickup| pickup.ticks),
            Some(PICKUP_DURATION_TICKS)
        );
        assert_eq!(
            status.pickup.map(|pickup| pickup.collector_runtime_id),
            Some(99)
        );
    }

    #[test]
    fn hurt_source_is_opposite_a_fresh_knockback() {
        let mut store = ActorStore::new(1, 0);
        assert_eq!(store.hurt_source_direction(1), None);
        store.note_local_knockback(5, [2.0, 0.3, 0.0]);
        assert_eq!(store.hurt_source_direction(6), Some([-1.0, 0.0]));
        assert_eq!(
            store.hurt_source_direction(5 + KNOCKBACK_FRESH_SEQUENCES + 1),
            None
        );
    }

    #[test]
    fn death_event_for_unknown_actor_is_missing() {
        let mut store = ActorStore::new(1, 0);
        assert_eq!(
            store.apply(1, 1, status(ActorStatusKind::Death)),
            ActorApplyResult::MissingActor
        );
    }

    #[test]
    fn revive_clears_death() {
        let mut status = ActorStatus::default();
        status.die();
        status.revive();
        assert_eq!(status.death_progress(0.0), None);
        assert!(!status.overlay_active());
    }
    #[test]
    fn confirmed_kinetic_hit_counts_completed_ticks_and_clears_between_uses() {
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, spawn());
        assert_eq!(store.get(7).unwrap().status.kinetic_hit_ticks, None);
        store.apply(1, 2, status(ActorStatusKind::KineticDamageDealt));
        assert_eq!(store.get(7).unwrap().status.kinetic_hit_ticks, Some(0));
        let actor = store.actors.get_mut(&7).unwrap();
        actor.status.advance_kinetic_hit(true);
        assert_eq!(actor.status.kinetic_hit_ticks, Some(1));
        for _ in 0..5 {
            actor.status.advance_kinetic_hit(true);
        }
        assert_eq!(actor.status.kinetic_hit_ticks, Some(6));
        actor.status.advance_kinetic_hit(false);
        assert_eq!(actor.status.kinetic_hit_ticks, None);
    }

    /// A streamed player with independent current, maximum and default health.
    fn player_with_health(current: f32) -> ActorStore {
        let protocol::ActorEvent::Spawn(mut spawn) = spawn() else {
            unreachable!()
        };
        spawn.kind = protocol::ActorKind::Player {
            uuid: [7; 16],
            username: "Fixture".into(),
        };
        spawn.attributes = [protocol::ActorAttribute {
            name: Attribute::Health.wire_name().into(),
            min: 0.0,
            max: 40.0,
            current,
            default: Some(20.0),
            modifiers: [].into(),
        }]
        .into();
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, protocol::ActorEvent::Spawn(spawn));
        store
    }

    #[test]
    fn spawn_alive_restores_maximum_health_without_replacing_movement() {
        let mut store = player_with_health(0.0);
        store.advance_interpolation_ticks(1);
        store.apply_player_move(
            1,
            2,
            0,
            protocol::MovePlayerEvent {
                runtime_id: 7,
                position: [6.0, 5.0, 0.0],
                ..Default::default()
            },
        );
        let before = store.get(7).unwrap().clone();
        assert!(before.status.dead);
        assert!(before.interpolation_ticks_remaining > 0);
        store.apply(1, 3, status(ActorStatusKind::SpawnAlive));
        let actor = store.get(7).unwrap();
        assert_eq!(
            actor.attributes[Attribute::Health.wire_name()].current,
            40.0
        );
        assert!(!actor.status.dead);
        assert_eq!(actor.spawn_revision, before.spawn_revision);
        assert_eq!(actor.position, before.position);
        assert_eq!(actor.received_pose, before.received_pose);
        assert_eq!(
            actor.interpolation_ticks_remaining,
            before.interpolation_ticks_remaining
        );
        store.advance_interpolation_ticks(1);
        assert!(!store.get(7).unwrap().status.dead);
        assert_ne!(store.get(7).unwrap().position, before.position);
    }

    #[test]
    fn spawn_alive_keeps_positive_health_and_active_hurt_timing() {
        for current in [0.5, 8.0, 40.0] {
            let mut store = player_with_health(current);
            store.apply(1, 2, status(ActorStatusKind::Hurt));
            let before = store.get(7).unwrap().status;
            assert!(before.hurt_time > 0);
            store.apply(1, 3, status(ActorStatusKind::SpawnAlive));
            let actor = store.get(7).unwrap();
            assert_eq!(
                actor.attributes[Attribute::Health.wire_name()].current,
                current
            );
            assert_eq!(actor.status.hurt_time, before.hurt_time);
            assert_eq!(actor.status.hurt_direction, before.hurt_direction);
        }
    }

    #[test]
    fn death_then_spawn_alive_updates_health_without_an_attribute_packet() {
        let mut store = player_with_health(8.0);
        store.apply(1, 2, status(ActorStatusKind::Death));
        let actor = store.get(7).unwrap();
        assert_eq!(actor.attributes[Attribute::Health.wire_name()].current, 0.0);
        assert!(actor.status.dead);
        store.apply(1, 3, status(ActorStatusKind::SpawnAlive));
        let actor = store.get(7).unwrap();
        assert_eq!(
            actor.attributes[Attribute::Health.wire_name()].current,
            40.0
        );
        assert!(!actor.status.dead);
    }

    #[test]
    fn remote_player_health_tracks_death_and_respawn_without_attributes() {
        use actor_animation::AnimatedActor;
        let protocol::ActorEvent::Spawn(mut player) = spawn() else {
            unreachable!()
        };
        player.kind = protocol::ActorKind::Player {
            uuid: [7; 16],
            username: "Fixture".into(),
        };
        let mut store = ActorStore::new(1, 0);
        store.apply(1, 1, protocol::ActorEvent::Spawn(player));
        let health = |store: &ActorStore| {
            let health = store.get(7).unwrap().health().unwrap();
            assert_eq!(health.max, crate::DEFAULT_PLAYER_HEALTH);
            health.current
        };
        assert_eq!(health(&store), crate::DEFAULT_PLAYER_HEALTH);
        store.apply(1, 2, status(ActorStatusKind::Death));
        assert_eq!(health(&store), 0.0);
        store.apply(1, 3, status(ActorStatusKind::SpawnAlive));
        assert_eq!(health(&store), crate::DEFAULT_PLAYER_HEALTH);
    }
}

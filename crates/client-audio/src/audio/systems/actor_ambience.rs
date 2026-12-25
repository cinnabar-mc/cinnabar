//! Client-owned ambient calls of remote actors with synced ambient metadata.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use actor_animation::AnimatedActor;
use assets::{FloatRange, SoundEventTables, SoundRoute};
use chunk_pipeline::WorldStream;
use client_world::ActorSnapshot;
use protocol::{ActorKind, ActorMetadataValue};
use protocol_ids::{ActorDataKey, ActorFlag};

use super::{AudioEngine, SoundRequest, ambience::eye_in_stream_water};
use crate::observations::CollisionLookup;

const AMBIENT_EVENT: &str = "ambient";
const BABY_EVENT: &str = "ambient.baby";
const WATER_EVENT: &str = "ambient.in.water";
const AIR_EVENT: &str = "ambient.in.air";
/// Interval and range in seconds every actor starts with, until the server syncs its own.
const DEFAULT_INTERVAL: f32 = 8.0;
const DEFAULT_RANGE: f32 = 16.0;
/// Shortest delay between two calls of one actor.
const MINIMUM_TICKS: u32 = simulation_clock::TICKS_PER_SECOND;
/// Replaces the pack volume when `ambient` stands in for a missing underwater call.
const WATER_FALLBACK_VOLUME: FloatRange = FloatRange { min: 0.2, max: 0.2 };

/// Synced ambient timing in ticks.
#[derive(PartialEq)]
struct Interval {
    minimum: u32,
    range: u32,
    /// `None` keeps the default event.
    event: Option<Arc<str>>,
}

impl Interval {
    /// `None` when the server synced none of the three ambient keys.
    fn read(actor: &ActorSnapshot) -> Option<Self> {
        let value = |key: ActorDataKey| actor.metadata.get(&key.wire_value());
        let seconds = value(ActorDataKey::AmbientSoundInterval);
        let range = value(ActorDataKey::AmbientSoundIntervalRange);
        let event = value(ActorDataKey::AmbientSoundEventName);
        if seconds.is_none() && range.is_none() && event.is_none() {
            return None;
        }
        Some(Self {
            minimum: whole_ticks(seconds, DEFAULT_INTERVAL).max(MINIMUM_TICKS),
            range: whole_ticks(range, DEFAULT_RANGE),
            event: match event {
                Some(ActorMetadataValue::String(name)) => Some(name.clone()),
                _ => None,
            },
        })
    }

    /// Ticks until the next call for a `roll` in `[0, 1)`, uniform over the whole range.
    fn delay(&self, roll: f32) -> u32 {
        let extra = (f64::from(roll) * (f64::from(self.range) + 1.0)) as u32;
        self.minimum + extra.min(self.range)
    }
}

/// Whole ticks in a synced float, or in `default` seconds without one. Negative, NaN and
/// signed-overflow values read zero.
fn whole_ticks(value: Option<&ActorMetadataValue>, default: f32) -> u32 {
    let seconds = match value {
        Some(ActorMetadataValue::Float(seconds)) => *seconds,
        _ => default,
    };
    simulation_clock::whole_ticks_from_seconds(seconds)
        .filter(|ticks| i32::try_from(*ticks).is_ok())
        .unwrap_or(0)
}

struct Timer {
    metadata: u64,
    interval: Interval,
    /// Actor age already counted.
    age: u32,
    /// Unpaused ticks left before the next call.
    remaining: u32,
    seen: bool,
}

/// Countdowns by runtime ID and spawn revision, so a replaced actor starts afresh.
#[derive(Default)]
pub(super) struct Timers {
    active: HashMap<(u64, u64), Timer>,
    last_tick: Option<u32>,
}

impl Timers {
    /// Resolves each due call against the active pack, so a pack change applies to the next one.
    pub(super) fn advance(
        &mut self,
        stream: &WorldStream,
        collisions: Option<&dyn CollisionLookup>,
        engine: &mut AudioEngine,
    ) {
        if !engine.has_bank() {
            *self = Self::default();
            return;
        }
        let world = stream.authority();
        // All admitted actors age together. Skip extra render frames between simulation ticks.
        let tick = world
            .actor(world.local_player_runtime_id())
            .map(|actor| actor.status.age_ticks);
        if tick.is_some() && self.last_tick == tick {
            return;
        }
        self.last_tick = tick;
        for actor in world.remote_actors() {
            let Some(event) = self.due_event(actor, || engine.unit()) else {
                continue;
            };
            let request = engine.bank().and_then(|bank| {
                request(bank.tables(), actor, event, || {
                    head_in_water(stream, collisions, actor)
                })
            });
            if let Some(request) = request {
                engine.enqueue(request);
            }
        }
        self.active
            .retain(|_, timer| std::mem::take(&mut timer.seen));
    }

    /// Counts down `actor`, returning its synced event name when a call is due. A long frame makes
    /// one call, never one per missed interval.
    fn due_event(&mut self, actor: &ActorSnapshot, mut roll: impl FnMut() -> f32) -> Option<&str> {
        let ActorKind::Entity { identifier } = &actor.kind else {
            return None;
        };
        if identifier.as_ref() == super::PLAYER || actor.status.dead {
            return None;
        }
        let age = actor.status.age_ticks;
        let timer = match self.active.entry((actor.runtime_id, actor.spawn_revision)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let interval = Interval::read(actor)?;
                entry.insert(Timer {
                    metadata: actor.metadata_revision,
                    remaining: interval.delay(roll()),
                    interval,
                    age,
                    seen: true,
                })
            }
        };
        timer.seen = true;
        let elapsed = age.saturating_sub(timer.age);
        timer.age = age;
        if timer.metadata != actor.metadata_revision {
            timer.metadata = actor.metadata_revision;
            if let Some(interval) = Interval::read(actor)
                && interval != timer.interval
            {
                timer.remaining = interval.delay(roll());
                timer.interval = interval;
                return None;
            }
        }
        if actor.flag(ActorFlag::NoAI.wire_value()) {
            return None;
        }
        timer.remaining = timer.remaining.saturating_sub(elapsed);
        if timer.remaining > 0 {
            return None;
        }
        timer.remaining = timer.interval.delay(roll());
        // Silence mutes the call without pausing its timer.
        if actor.flag(ActorFlag::Silent.wire_value()) {
            return None;
        }
        Some(timer.interval.event.as_deref().unwrap_or(AMBIENT_EVENT))
    }
}

/// Whether water covers the actor's breathing point.
fn head_in_water(
    stream: &WorldStream,
    collisions: Option<&dyn CollisionLookup>,
    actor: &ActorSnapshot,
) -> bool {
    let (Some(collisions), Some(probe)) = (collisions, actor.fluid_probe()) else {
        return false;
    };
    eye_in_stream_water(stream, collisions, probe.breathing_point().into())
}

/// The actor's call where it is now. Only entity routes qualify, never a block or individual cue.
fn request(
    tables: &SoundEventTables,
    actor: &ActorSnapshot,
    event: &str,
    head_in_water: impl FnOnce() -> bool,
) -> Option<SoundRequest> {
    let ActorKind::Entity { identifier } = &actor.kind else {
        return None;
    };
    let is_baby = actor.flag(ActorFlag::Baby.wire_value());
    let lookup = |event: &str| tables.entity(identifier, event, None);
    let route = if head_in_water() {
        lookup(WATER_EVENT).or_else(|| {
            Some(SoundRoute {
                volume: WATER_FALLBACK_VOLUME,
                ..lookup(AMBIENT_EVENT)?
            })
        })
    } else if actor.on_ground == Some(false) {
        lookup(AIR_EVENT).or_else(|| lookup(AMBIENT_EVENT))
    } else if is_baby && matches!(event, AMBIENT_EVENT | "") {
        lookup(BABY_EVENT)
    } else {
        lookup(event)
    }?;
    Some(crate::audio::route::from_actor_route(
        route,
        Some(actor.position),
        is_baby,
    ))
}

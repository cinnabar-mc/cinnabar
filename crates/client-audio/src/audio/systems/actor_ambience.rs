//! Client-owned ambient events for the current remote actor lifetimes.

use std::{collections::HashMap, sync::Arc};

use actor_animation::AnimatedActor;
use assets::SoundEventTables;
use client_world::{ActorSnapshot, WorldAuthority};
use protocol::{ActorKind, ActorMetadataValue};
use protocol_ids::{ActorDataKey, ActorFlag};

use super::{
    ACTOR_ECHO_SECONDS, AudioCategory, AudioEngine, EchoOrigin, SoundRequest, actor_subject,
};
use crate::audio::echo::EchoLedger;

const DEFAULT_EVENT: &str = "ambient";

/// Component defaults apply per missing field. An explicit empty event disables the cue.
#[derive(PartialEq)]
struct Interval {
    seconds: f32,
    range: f32,
    event: Option<Arc<str>>,
}

impl Interval {
    /// Accept numeric metadata only when both interval bounds are finite and positive.
    fn read(actor: &ActorSnapshot) -> Option<Self> {
        let number = |key: ActorDataKey, default| match actor.metadata.get(&key.wire_value()) {
            None => Some(default),
            Some(ActorMetadataValue::Float(value)) => Some(*value),
            Some(ActorMetadataValue::Int(value)) => Some(*value as f32),
            _ => None,
        };
        let seconds = number(ActorDataKey::AmbientSoundInterval, 8.0)?;
        let range = number(ActorDataKey::AmbientSoundIntervalRange, 16.0)?;
        if seconds <= 0.0 || range < 0.0 || !(seconds + range).is_finite() {
            return None;
        }
        let event = match actor
            .metadata
            .get(&ActorDataKey::AmbientSoundEventName.wire_value())
        {
            None => None,
            Some(ActorMetadataValue::String(name)) if !name.is_empty() => Some(name.clone()),
            _ => return None,
        };
        Some(Self {
            seconds,
            range,
            event,
        })
    }

    /// Widen the deadline so even a saturated actor clock cannot retrigger every frame.
    fn deadline(&self, age: u64, unit: f32) -> u64 {
        let seconds = self.seconds + self.range * unit;
        // A fractional tick must not shorten the component's minimum delay.
        let ticks = (seconds * simulation_clock::TICKS_PER_SECOND as f32).ceil() as u32;
        age + u64::from(ticks.max(1))
    }
}

#[derive(Default)]
struct Timer {
    spawn: u64,
    metadata: Option<u64>,
    interval: Option<Interval>,
    next: Option<u64>,
    seen: bool,
}

#[derive(Default)]
pub(super) struct Timers {
    active: HashMap<u64, Timer>,
    last_tick: Option<u32>,
    // Keep active calls and their outstanding copies separate from damage, launch and block
    // prediction even when a pack reuses an event name.
    events: HashMap<Arc<str>, AmbientEvent>,
}

#[derive(Default)]
struct AmbientEvent {
    seen: bool,
    echoes: EchoLedger,
}

impl Timers {
    /// A server copy must match the event, resolved definition and actor (or exact position).
    pub(super) fn admit_packet(
        &mut self,
        engine: &AudioEngine,
        level: &protocol::LevelAudioEvent,
        request: &SoundRequest,
    ) -> bool {
        if level.is_global || level.actor_identifier.is_empty() {
            return true;
        }
        let Some(event) = self.events.get_mut(&level.sound_event) else {
            return true;
        };
        event.echoes.admit(
            EchoOrigin::Packet,
            &request.name,
            actor_subject(level.actor_unique_id, level.position),
            ACTOR_ECHO_SECONDS,
            engine.playback_seconds(),
        )
    }

    /// Stop-all cancels queued cues and their outstanding echoes without restarting timers.
    pub(super) fn clear_echoes(&mut self) {
        for event in self.events.values_mut() {
            event.echoes.clear();
        }
    }

    /// Resolve against the active pack at the deadline, never retaining routes across pack changes.
    pub(super) fn advance(&mut self, world: &WorldAuthority, engine: &mut AudioEngine) {
        if !engine.has_bank() {
            *self = Self::default();
            return;
        }
        // All admitted actors age together. Skip extra render frames between simulation ticks.
        let tick = world
            .actor(world.local_player_runtime_id())
            .map(|actor| actor.status.age_ticks);
        if tick.is_some() && self.last_tick == tick {
            return;
        }
        self.last_tick = tick;
        for actor in world.remote_actors() {
            let Some((event, due)) = Self::visit(&mut self.active, actor, || engine.unit()) else {
                continue;
            };
            let entry = if let Some(entry) = self.events.get_mut(event) {
                entry
            } else {
                self.events.entry(event.into()).or_default()
            };
            entry.seen = true;
            if !due {
                continue;
            }
            let Some(request) = engine.bank().and_then(|bank| {
                let request = request(bank.tables(), actor, event)?;
                let category = bank.definition(&request.name)?.category.as_deref();
                (!matches!(
                    AudioCategory::from_definition(category),
                    AudioCategory::Music | AudioCategory::Records | AudioCategory::Ui
                ))
                .then_some(request)
            }) else {
                continue;
            };
            if entry.echoes.admit(
                EchoOrigin::Client,
                &request.name,
                actor_subject(actor.unique_id, actor.position),
                ACTOR_ECHO_SECONDS,
                engine.playback_seconds(),
            ) {
                engine.enqueue(request);
            }
        }
        self.events.retain(|_, event| {
            std::mem::take(&mut event.seen)
                || event
                    .echoes
                    .has_pending_client_echo(ACTOR_ECHO_SECONDS, engine.playback_seconds())
        });
        self.active
            .retain(|_, timer| std::mem::take(&mut timer.seen));
    }

    /// Actor age stops with simulation. Reschedule from now, never replay overdue intervals.
    fn visit<'a>(
        active: &'a mut HashMap<u64, Timer>,
        actor: &ActorSnapshot,
        unit: impl FnOnce() -> f32,
    ) -> Option<(&'a str, bool)> {
        let ActorKind::Entity { identifier } = &actor.kind else {
            return None;
        };
        if identifier.as_ref() == super::PLAYER
            || actor.status.dead
            || actor.entity_fact.projectile
            || actor.flag(ActorFlag::Silent.wire_value())
        {
            return None;
        }
        let age = u64::from(actor.status.age_ticks);
        let timer = active.entry(actor.runtime_id).or_default();
        timer.seen = true;
        if timer.spawn != actor.spawn_revision || timer.metadata != Some(actor.metadata_revision) {
            let interval = Interval::read(actor);
            if timer.spawn != actor.spawn_revision || timer.interval != interval {
                timer.next = None;
            }
            timer.spawn = actor.spawn_revision;
            timer.metadata = Some(actor.metadata_revision);
            timer.interval = interval;
        }
        let interval = timer.interval.as_ref()?;
        let due = timer.next.is_some_and(|next| age >= next);
        if timer.next.is_none() || due {
            timer.next = Some(interval.deadline(age, unit()));
        }
        Some((interval.event.as_deref().unwrap_or(DEFAULT_EVENT), due))
    }
}

/// Only entity events qualify. A missing or muted route must not trigger a block or individual cue.
fn request(tables: &SoundEventTables, actor: &ActorSnapshot, event: &str) -> Option<SoundRequest> {
    let ActorKind::Entity { identifier } = &actor.kind else {
        return None;
    };
    // Without a synced component, a shared fallback is no evidence this actor makes a call.
    let synced = [
        ActorDataKey::AmbientSoundInterval,
        ActorDataKey::AmbientSoundIntervalRange,
        ActorDataKey::AmbientSoundEventName,
    ]
    .into_iter()
    .any(|key| actor.metadata.contains_key(&key.wire_value()));
    let route = if synced {
        tables.entity(identifier, event, None)?
    } else {
        tables
            .explicit_entity_lookup(identifier, event, None)
            .route()?
    };
    Some(super::route::from_actor_route(
        route,
        event,
        Some(actor.position),
        actor.flag(ActorFlag::Baby.wire_value()),
    ))
}

use std::{borrow::Cow, collections::HashMap};

use actor_animation::{
    ActorClipEffects, ActorQueryArgument, ActorRenderFrame, ActorRigSnapshot, RenderTextureLayer,
};
use chunk_pipeline::WorldStream;
use particles::{
    ParticleSound, ParticleSystem, SpawnRequest,
    actor::{ActorEffect, ActorEffectKey, ClipEffect},
};

mod hand;
use hand::HandPlacement;

#[cfg(test)]
mod tests;

/// Spreads consecutive seeds over the whole word.
const SEED_STEP: u64 = 0x9e37_79b9_7f4a_7c15;

#[derive(Debug)]
pub(super) enum ActorParticleCommand {
    Start(ActorEffectKey, Box<SpawnRequest>),
    Stop(u64),
}

/// Lazily shares each actor's sampled rig and layers across spawning and attachment updates.
pub(super) struct ActorParticleFrame<'a> {
    stream: &'a WorldStream,
    alpha: f32,
    render: Option<ActorRenderFrame<'a>>,
    hand: Option<HandPlacement<'a>>,
    samples: HashMap<u64, ActorParticleSample<'a>>,
}

struct ActorParticleSample<'a> {
    rig: Option<ActorRigSnapshot<'a>>,
    layers: Cow<'a, [RenderTextureLayer]>,
}

impl<'a> ActorParticleFrame<'a> {
    /// Starts an empty sampling cache for one particle frame at the supplied interpolation.
    pub(super) fn new(stream: &'a WorldStream, alpha: f32) -> Self {
        Self {
            stream,
            alpha,
            render: None,
            hand: None,
            samples: HashMap::new(),
        }
    }

    /// Evaluates an actor's placement inputs once, only when a particle needs them.
    fn sample(&mut self, runtime_id: u64) -> &ActorParticleSample<'a> {
        self.samples.entry(runtime_id).or_insert_with(|| {
            let render = self
                .render
                .get_or_insert_with(|| self.stream.authority().actor_render_frame(self.alpha));
            let rig = self
                .stream
                .authority()
                .actor_rig(runtime_id)
                .map(|rig| render.sample_rig_scale(rig));
            let layers = render.layers(runtime_id).unwrap_or_default();
            ActorParticleSample { rig, layers }
        })
    }
}

/// Exercises the controller pass without constructing the rest of a particle drive.
#[cfg(test)]
pub(super) fn queue_actor_particles(
    frame: &mut ActorParticleFrame<'_>,
    system: &mut ParticleSystem,
    queue: &mut Vec<ActorParticleCommand>,
) {
    if begin_controllers(frame.stream, system) {
        queue_changed_controllers(frame, system, queue);
    }
}

/// Opens a controller pass only for new actor state, bindings or a pending locator retry.
pub(super) fn begin_controllers(stream: &WorldStream, system: &mut ParticleSystem) -> bool {
    system.actor_emitters.begin_if_changed(
        stream.authority().particle_controller_revision(),
        system.actor_bindings.revision(),
    )
}

/// Completes an opened pass, retiring emitters whose controller exited.
pub(super) fn queue_changed_controllers(
    frame: &mut ActorParticleFrame<'_>,
    system: &mut ParticleSystem,
    queue: &mut Vec<ActorParticleCommand>,
) {
    let stream = frame.stream;
    let controllers = system
        .actor_bindings
        .has_controller_effects()
        .then(|| stream.authority().actor_particle_controllers());
    for state in controllers.into_iter().flatten() {
        let mut effects = system
            .actor_bindings
            .effects_for(state.entity, state.controller, state.state)
            .peekable();
        if effects.peek().is_none() {
            continue;
        }
        let Some(actor) = stream.authority().actor(state.actor.runtime_id) else {
            continue;
        };
        for (index, effect) in effects.enumerate() {
            if !system.has_effect(effect.identifier) {
                continue;
            }
            let key = ActorEffectKey {
                session_id: state.actor.session_id,
                dimension: state.actor.dimension,
                runtime_id: state.actor.runtime_id,
                spawn_revision: state.actor.spawn_revision,
                reset_generation: state.reset_generation,
                controller: state.controller_index,
                state: state.state_index,
                entered_tick: state.entered_tick,
                effect_index: index as u16,
            };
            if system.actor_emitters.admit(key)
                && let Some(request) =
                    spawn_request(frame, system, actor, &effect, state.entered_tick)
            {
                queue.push(ActorParticleCommand::Start(key, Box::new(request)));
            }
        }
    }
    system
        .actor_emitters
        .finish_frame(|emitter| queue.push(ActorParticleCommand::Stop(emitter)));
}

/// Places an authored effect on its actor; `None` until its locator can be placed.
fn spawn_request(
    frame: &mut ActorParticleFrame<'_>,
    system: &ParticleSystem,
    actor: &client_world::ActorSnapshot,
    effect: &ActorEffect<'_>,
    entered_tick: u64,
) -> Option<SpawnRequest> {
    let alpha = frame.alpha;
    let hand = frame.hand_for(actor.runtime_id);
    let sample = frame.sample(actor.runtime_id);
    let (transform, position_remainder) = sample.placement(actor, effect.locator, alpha, hand)?;
    let queries: std::collections::BTreeSet<_> = effect
        .initialization
        .into_iter()
        .flat_map(|script| script.queries())
        .chain(system.actor_queries(effect.identifier))
        .cloned()
        .collect();
    let attachment = particles::actor::ActorAttachment {
        runtime_id: actor.runtime_id,
        spawn_revision: actor.spawn_revision,
        locator: effect.locator.map(Into::into),
        queries: queries.into_iter().collect(),
        entered_tick,
        world_offset: [0.0; 3],
    };
    let queries = if effect.bound {
        actor_queries(actor, sample.rig.as_ref(), &attachment, alpha)
    } else {
        particles::Queries::default()
    };
    Some(SpawnRequest {
        effect: effect.identifier.to_owned(),
        position: transform.position,
        position_remainder,
        basis: effect.bound.then_some(transform.basis),
        initialization: effect.initialization.cloned(),
        queries,
        actor_attachment: effect.bound.then_some(attachment),
        seed: actor.runtime_id ^ actor.spawn_revision.rotate_left(32),
        ..SpawnRequest::default()
    })
}

/// Starts the sounds and particles animations scheduled in the time they just played. Their
/// emitters run to their own end.
pub(super) fn play_clip_effects(
    frame: &mut ActorParticleFrame<'_>,
    system: &mut ParticleSystem,
    played: impl Iterator<Item = ActorClipEffects>,
) {
    let stream = frame.stream;
    // Reuse one pair of buffers across the crowd, retaining particle-before-sound
    // ordering and the original per-span seed indices.
    let mut requests = Vec::new();
    let mut sounds = Vec::new();
    for (occurrence, span) in played.enumerate() {
        let Some(actor) = stream
            .authority()
            .actor(span.actor.runtime_id)
            .filter(|actor| actor.spawn_revision == span.actor.spawn_revision)
        else {
            continue;
        };
        for effect in system.actor_bindings.clip_effects(
            &span.entity,
            &span.animation,
            span.after,
            span.until,
        ) {
            match effect {
                ClipEffect::Particle(effect) => {
                    if system.has_effect(effect.identifier) {
                        requests.extend(spawn_request(frame, system, actor, &effect, 0));
                    }
                }
                ClipEffect::Sound { name, locator } => {
                    sounds.push(ParticleSound {
                        name: name.into(),
                        position: sound_position(frame, actor, locator),
                    });
                }
            }
        }
        for (index, mut request) in requests.drain(..).enumerate() {
            // Equal effects of one frame still draw their own random values.
            request.seed ^= ((occurrence << 16 | index) as u64 + 1).wrapping_mul(SEED_STEP);
            system.spawn(&request);
        }
        for sound in sounds.drain(..) {
            system.push_sound(sound);
        }
    }
}

/// Where an animation's sound plays: its locator, or the actor while that cannot be placed.
fn sound_position(
    frame: &mut ActorParticleFrame<'_>,
    actor: &client_world::ActorSnapshot,
    locator: Option<&str>,
) -> [f32; 3] {
    let alpha = frame.alpha;
    let hand = frame.hand_for(actor.runtime_id);
    let sample = frame.sample(actor.runtime_id);
    sample
        .placement(actor, locator, alpha, hand)
        .map_or(actor.position, |(transform, _)| transform.position)
}

/// Applies queued starts and stops and records each spawn attempt.
pub(super) fn route_actor_particles(
    system: &mut ParticleSystem,
    queue: &mut Vec<ActorParticleCommand>,
) {
    for command in queue.drain(..) {
        match command {
            ActorParticleCommand::Start(key, request) => {
                let id = system.spawn(&request);
                system.actor_emitters.started(key, id);
            }
            ActorParticleCommand::Stop(emitter) => system.stop(emitter),
        }
    }
}

/// Provides emitter-local numeric query inputs from the retained actor context.
fn actor_queries(
    actor: &client_world::ActorSnapshot,
    rig: Option<&actor_animation::ActorRigSnapshot<'_>>,
    attachment: &particles::actor::ActorAttachment,
    alpha: f32,
) -> particles::Queries {
    let context = rig.map(|rig| rig.particle_queries(actor, alpha, attachment.entered_tick));
    let query = |name| context.as_ref().map_or(0.0, |context| context.query(name));
    let actor_query = |query: &particles::ActorQuery| {
        let arguments: Vec<_> = query
            .arguments
            .iter()
            .map(|argument| match argument {
                particles::QueryArgument::Number(bits) => {
                    ActorQueryArgument::Number(f32::from_bits(*bits))
                }
                particles::QueryArgument::Text(text) => ActorQueryArgument::Text(text),
            })
            .collect();
        context
            .as_ref()
            .map_or(0.0, |context| context.query_with(&query.name, &arguments))
    };
    particles::Queries {
        is_in_water: query("is_in_water"),
        is_in_water_or_rain: query("is_in_water_or_rain"),
        is_baby: query("is_baby"),
        ground_speed: query("ground_speed"),
        frame_alpha: alpha,
        spell_color: actor.spell_color(),
        actor: (!attachment.queries.is_empty()).then(|| {
            std::sync::Arc::new(
                attachment
                    .queries
                    .iter()
                    .map(|query| (query.clone(), actor_query(query)))
                    .collect(),
            )
        }),
    }
}

/// Updates bound controller emitters from sampled actor poses, guarding actor replacement.
pub(super) fn follow_actor_particles(
    system: &mut ParticleSystem,
    frame: &mut ActorParticleFrame<'_>,
) {
    use particles::actor::ActorAttachmentUpdate;
    let stream = frame.stream;
    let alpha = frame.alpha;
    system.update_actor_attachments(|attachment| {
        let Some(actor) = stream.authority().actor(attachment.runtime_id) else {
            return ActorAttachmentUpdate::Removed;
        };
        if actor.spawn_revision != attachment.spawn_revision {
            return ActorAttachmentUpdate::Removed;
        }
        let hand = frame.hand_for(actor.runtime_id);
        let sample = frame.sample(actor.runtime_id);
        let Some((transform, position_remainder)) =
            sample.placement(actor, attachment.locator.as_deref(), alpha, hand)
        else {
            return ActorAttachmentUpdate::Pending;
        };
        ActorAttachmentUpdate::Placed {
            transform,
            position_remainder,
            queries: actor_queries(actor, sample.rig.as_ref(), attachment, alpha),
        }
    });
}

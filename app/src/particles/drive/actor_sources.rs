//! Lifetime checks for retained actor-tick events and emitters.
use super::{ParticleInbox, ParticleSystem, WorldStream};

impl ParticleInbox {
    /// Incoming batches are already checked by take_committed_particle_queue.
    /// Recheck the backlog and active sources only when the actor store or system changed.
    pub(super) fn retire_sources(&mut self, stream: &WorldStream, system: &mut ParticleSystem) {
        let world = stream.authority();
        let sources = (world.actor_store_revision(), system.instance());
        if self.checked_sources == Some(sources) {
            return;
        }
        self.events.retain_live_sources(|lifetime| {
            world.actor_lifetime(lifetime.runtime_id) == Some(lifetime)
        });
        system.stop_retired_actor_ticks(|id, revision| {
            world
                .actor(id)
                .is_some_and(|actor| actor.spawn_revision == revision)
        });
        self.checked_sources = Some(sources);
    }
}

#[cfg(test)]
mod tests {
    use super::super::totem_tests;
    use super::*;
    use particles::{EmptyWorld, SpawnRequest, TOTEM_PARTICLE_EFFECT};

    #[test]
    fn a_retired_source_stops_emission_but_its_previous_particles_finish() {
        let mut stream = totem_tests::stream();
        let mut system = totem_tests::system();
        let mut inbox = ParticleInbox::default();
        let revision = stream.authority().actor(42).unwrap().spawn_revision;
        let request = SpawnRequest {
            effect: TOTEM_PARTICLE_EFFECT.into(),
            ..Default::default()
        };
        let id = system.spawn_actor_tick(&request, 42, revision).unwrap();
        for _ in 0..2 {
            inbox.retire_sources(&stream, &mut system);
            assert!(system.is_emitting(id));
            system.tick(0.025, &EmptyWorld);
        }
        let live = system.live_particles();
        assert!(live > 0);
        stream
            .submit(
                3,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(
                    protocol::ActorRemoveEvent {
                        dimension: 0,
                        unique_id: 42,
                    },
                )),
            )
            .unwrap();
        inbox.retire_sources(&stream, &mut system);
        assert!(!system.is_emitting(id));
        system.tick(0.025, &EmptyWorld);
        assert_eq!(system.live_particles(), live);
        for _ in 0..5 {
            system.tick(0.25, &EmptyWorld);
        }
        assert_eq!(system.live_particles(), 0);
    }
}

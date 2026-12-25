use super::*;
use bevy::prelude::World;
use gameplay::movement::OUTBOX_CAPACITY;

/// Sent ticks leave evidence in a bounded queue whose overflow stops physics, so the production
/// drain must keep it from filling.
#[test]
fn production_drain_keeps_physics_sending_past_the_evidence_bound() {
    let mut ticker = MovementTicker::default();
    ticker.reset(7, 40, [0.0; 3]);
    ticker.set_source(MovementSource::Physics);
    let mut world = World::new();
    world.insert_resource(ticker);

    for tick in (41..).take(OUTBOX_CAPACITY + 1) {
        let mut ticker = world.resource_mut::<MovementTicker>();
        ticker
            .enqueue_completed_physics(completed_sample(tick, [0.0, 64.0, 0.25]))
            .unwrap();
        let mut sent = None;
        flush_player_auth_inputs(
            &mut ticker,
            1,
            Some(evidence_context()),
            |identity, _packet| {
                sent = Some(identity);
                Ok::<_, &str>(())
            },
        )
        .unwrap();
        assert!(ticker.acknowledge_physics_send(sent.unwrap()));
        world
            .run_system_cached(crate::runtime::telemetry::discard_completed_movement_evidence)
            .unwrap();
    }

    assert!(world.resource::<MovementTicker>().physics_is_authorized());
}

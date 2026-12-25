use super::*;

struct WallAhead;

impl sim::CollisionWorld for WallAhead {
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(vec![
            sim::Aabb::new(
                sim::Vec3::new(-8.0, 0.0, -8.0),
                sim::Vec3::new(8.0, 1.0, 8.0),
            ),
            sim::Aabb::new(
                sim::Vec3::new(-8.0, 1.0, 0.5),
                sim::Vec3::new(8.0, 8.0, 1.5),
            ),
        ]))
    }
}

/// A stalled sprint stops, then a held sprint key starts and stops it on every tick.
#[test]
fn a_sprint_held_against_a_wall_starts_and_stops_every_tick() {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut context = PhysicsSampleContext::default();
    context.input.sprint_down = true;
    let input = MovementInput {
        forward: 1.0,
        sprinting: true,
        ..Default::default()
    };
    for _ in 0..8 {
        let frame = physics.advance_with_context(
            simulation_clock::TICK_DURATION,
            input,
            context,
            &WallAhead,
        );
        for sample in frame.samples {
            ticker.enqueue_completed_physics(sample).unwrap();
        }
    }
    let edges: Vec<_> = ticker
        .pending_snapshots()
        .iter()
        .map(|snapshot| {
            [
                PlayerInputFlags::START_SPRINTING,
                PlayerInputFlags::STOP_SPRINTING,
            ]
            .map(|flag| snapshot.flags.bits() & flag.bits() != 0)
        })
        .collect();
    let stop = edges
        .iter()
        .position(|edge| *edge == [false, true])
        .expect("the stalled sprint stops");
    assert_eq!(edges[0], [true, false]);
    assert!(edges[1..stop].iter().all(|edge| *edge == [false, false]));
    assert!(stop + 2 < edges.len());
    assert!(edges[stop + 1..].iter().all(|edge| *edge == [true, true]));
}

//! The geyser boost through live ticks and replay, over a vent under one block of water.

use super::super::{BoostSpan, MovementBoost};
use super::*;
use sim::{BlockPhysicsFacts, BlockPhysicsFlags, SurfaceResponse};

/// Top of the plume that grants the boost; it lifts boosted bodies one block higher.
const BOOST_TOP: f32 = 6.0;
const LIFT_TOP: f32 = 7.0;
const LIFT_SPEED_LIMIT: f32 = 0.4;

/// Open air, with an erupting vent at y 0 when `erupting`.
struct Vent {
    erupting: bool,
}

impl CollisionWorld for Vent {
    fn registry_identity(&self) -> CollisionRegistryIdentity {
        VersionedFloor(1).registry_identity()
    }

    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery {
            value: Vec::new(),
            identity: fixture_world_identity(1),
        })
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
        let (flags, fluid_height_blocks, surface_response) = match block {
            [0, 0, 0] if self.erupting => {
                (BlockPhysicsFlags::default(), 0.0, SurfaceResponse::Geyser)
            }
            [0, 1, 0] if self.erupting => (
                BlockPhysicsFlags::from_bits(
                    BlockPhysicsFlags::WATER.bits() | BlockPhysicsFlags::PASSABLE.bits(),
                )
                .unwrap(),
                8.0 / 9.0,
                SurfaceResponse::None,
            ),
            _ => (BlockPhysicsFlags::PASSABLE, 0.0, SurfaceResponse::None),
        };
        Ok(sim::BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks,
                flags,
                surface_response,
            }]),
            identity: fixture_world_identity(1),
        })
    }
}

/// One tick's feet before and after the move, and whether the plume lifted it.
struct Tick {
    start: f32,
    end: f32,
    /// Vertical velocity the lift tests against its limit.
    falling: f32,
    lifted: bool,
}

fn airborne(feet: f32) -> LocalPhysicsController {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, feet + 1.620_01, 0.5], 100, false);
    physics
}

fn run(physics: &mut LocalPhysicsController, world: &Vent) -> Tick {
    let before = physics.state().unwrap().clone();
    let frame = physics.advance(
        simulation_clock::TICK_DURATION,
        MovementInput::default(),
        world,
    );
    assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
    let after = physics.state().unwrap();
    let falling = (before.velocity.y as f32 - 0.08) * 0.98;
    Tick {
        start: before.position.y as f32,
        end: after.position.y as f32,
        falling,
        lifted: after.velocity.y as f32 - falling > 0.1,
    }
}

/// A body falling onto a geyser falls freely through the plume's top block and is lifted from
/// the first tick it starts below it.
#[test]
fn a_fall_into_the_top_of_a_plume_is_not_lifted_until_it_is_boosted() {
    let mut physics = airborne(9.0);
    let mut unboosted = 0;
    for _ in 0..60 {
        let tick = run(&mut physics, &Vent { erupting: true });
        assert_eq!(
            tick.lifted,
            tick.start < BOOST_TOP,
            "{} to {}",
            tick.start,
            tick.end
        );
        if tick.lifted {
            assert!(unboosted > 0, "the fall skipped the top block");
            return;
        }
        unboosted += u32::from(tick.end < LIFT_TOP);
    }
    panic!("the fall never reached the plume");
}

/// The boost carries a body through the top block and ends 100 ticks after its last grant.
#[test]
fn a_boost_lifts_through_the_top_of_a_plume_for_one_hundred_ticks() {
    let mut physics = airborne(4.0);
    let (mut last_grant, mut lifted_above, mut expired) = (None, false, false);
    for index in 0..160 {
        let tick = run(&mut physics, &Vent { erupting: true });
        if tick.start < BOOST_TOP {
            last_grant = Some(index);
        }
        let boosted = last_grant.is_some_and(|grant| index - grant < 100);
        let liftable = tick.end < LIFT_TOP && tick.falling < LIFT_SPEED_LIMIT;
        assert_eq!(tick.lifted, boosted && liftable, "tick {index}");
        lifted_above |= tick.lifted && tick.end >= BOOST_TOP;
        expired |= liftable && !boosted;
    }
    assert!(lifted_above && expired);
}

/// A replay reads the recorded grants, so it repeats the live ticks.
#[test]
fn replayed_ticks_keep_the_boost_they_ran_with() {
    let world = Vent { erupting: true };
    let mut physics = airborne(4.0);
    for _ in 0..30 {
        run(&mut physics, &world);
    }
    let live = physics.state().unwrap().clone();
    let oldest = physics.oldest_retained_tick().unwrap();
    physics.replay_retained_from(oldest, &world).unwrap();
    let replayed = physics.state().unwrap();
    assert_eq!(replayed.position, live.position);
    assert_eq!(replayed.velocity, live.velocity);
}

/// A geyser boost from the server lifts a body no vent has boosted yet.
#[test]
fn a_server_boost_lifts_through_the_top_of_a_plume() {
    let boost = MovementBoost::from_kind(protocol::MovementEffectKind::GeyserBoost).unwrap();
    for (sent, erupting) in [(true, true), (false, true), (true, false)] {
        let mut physics = airborne(6.5);
        if sent {
            physics.record_server_boost(boost, 0, BoostSpan::Ticks(1));
        }
        let tick = run(&mut physics, &Vent { erupting });
        assert_eq!(tick.lifted, sent && erupting, "{sent} {erupting}");
    }
}

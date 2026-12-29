//! Boarding a boat again after a walk, with its server moves read through the world that
//! admits them.

use client_world::WorldAuthority;
use protocol::{ActorEvent, ActorKind, ActorLinkType, WorldEvent};
use simulation_clock::TICK_DURATION;

use super::*;
use crate::movement::{LocalPhysicsController, ModeIntent, PhysicsSampleContext};
use crate::test_support::lake::{Lake, boarded};

/// A player beside its boat on the lake, and the world both live in.
struct Harbour {
    authority: WorldAuthority,
    player: PlayerState,
    physics: LocalPhysicsController,
    sequence: u64,
}

impl Harbour {
    fn new() -> Self {
        let boat = ActorKind::Entity {
            identifier: "minecraft:boat".into(),
        };
        let rider = ActorKind::Player {
            uuid: [0; 16],
            username: "Rider".into(),
        };
        let mut harbour = Self {
            authority: authority_with(spawn_event(70, 7, boat, [0.5, 62.6, 0.5])),
            player: PlayerState::new(1),
            physics: boarded().1,
            sequence: 1,
        };
        harbour.receive(WorldEvent::Actor(ActorEvent::Spawn(spawn_event(
            1, 1, rider, [0.5; 3],
        ))));
        harbour
    }

    fn receive(&mut self, event: WorldEvent) {
        self.sequence += 1;
        self.authority
            .apply_ordered_event(event, Some(self.sequence))
            .unwrap();
    }

    /// The server's link that seats the player on the boat or takes it off.
    fn link(&mut self, link_type: ActorLinkType) {
        self.receive(WorldEvent::ActorLink(protocol::ActorLinkEvent {
            dimension: 0,
            ridden_unique_id: 70,
            rider_unique_id: 1,
            link_type,
            immediate: false,
            rider_initiated: false,
        }));
        let mount = (link_type == ActorLinkType::Rider).then_some(70);
        self.player.facts.set_mount(mount);
    }

    /// An ordinary server move of the boat.
    fn drift(&mut self) {
        self.receive(WorldEvent::Actor(ActorEvent::Move(
            protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 7,
                position: [Some(4.5), Some(62.6), Some(4.5)],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: None,
                teleported: false,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            },
        )));
    }

    /// Runs a tick with the forward key held, then hands the boat's prediction to the world as
    /// each frame does. Returns the boat's speed while the player rides it.
    fn tick(&mut self) -> Option<f32> {
        let facts = read(Some(&self.player), &self.authority, false);
        let context = PhysicsSampleContext {
            mode_intent: ModeIntent {
                ride: facts.ride,
                ride_seat: facts.ride_seat,
                vehicle: facts.vehicle,
                ..Default::default()
            },
            ..Default::default()
        };
        let input = sim::MovementInput {
            forward: 1.0,
            ..Default::default()
        };
        let frame = self
            .physics
            .advance_with_context(TICK_DURATION, input, context, &Lake);
        assert_eq!(frame.completed_ticks, 1, "{:?}", frame.blocked);
        let feed = self.physics.predicted_vehicle_feed();
        self.authority.sync_local_vehicle_pose(feed);
        feed.map(|feed| feed.velocity[0].hypot(feed.velocity[2]))
    }
}

/// A boat goes on with the speed of its last ride only if the server left it alone since, even
/// though nothing predicted the boat while the player walked.
#[test]
fn a_boat_the_server_moved_during_a_walk_starts_at_rest() {
    for drifts in [false, true] {
        let mut harbour = Harbour::new();
        harbour.link(ActorLinkType::Rider);
        let mut last = 0.0;
        for _ in 0..12 {
            last = harbour.tick().expect("the player steers the boat");
        }
        assert!(last > 0.1, "{last}");
        harbour.link(ActorLinkType::Remove);
        for _ in 0..3 {
            assert_eq!(harbour.tick(), None);
        }
        if drifts {
            harbour.drift();
            harbour.tick();
        }
        harbour.link(ActorLinkType::Rider);
        let speed = harbour.tick().expect("the player steers the boat again");
        assert_eq!(speed > last * 0.5, !drifts, "{speed} after {last}");
    }
}

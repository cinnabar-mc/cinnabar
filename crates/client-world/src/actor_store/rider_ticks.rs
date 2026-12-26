//! The local rider's seat for the physics ticks of a coming frame.
//!
//! A tick reports the rider's seat before its mount steps, so each tick reads the pose the
//! previous one left. The seat turns only when a frame is drawn: every tick of a frame uses the
//! yaw the frame before it drew the mount at.

use simulation_clock::MAX_TICKS_PER_FRAME;

use protocol_ids::ActorFlag;

use super::{
    ActorPose, ActorSnapshot, ActorStore,
    placement::{reared_seat, seat_world_offset, wrap_degrees},
};

/// The rider's seat feet for each tick a frame can run.
pub type RiderSeats = [[f32; 3]; MAX_TICKS_PER_FRAME as usize];

/// How the latest frame drew the local player's mount.
#[derive(Debug, Clone, Copy)]
pub(super) struct DrawnMount {
    /// The frame's fraction of the actor clock's tick.
    alpha: f32,
    /// The mount's runtime id and drawn yaw, kept because a later teleport replaces both poses
    /// it was eased between.
    yaw: Option<(u64, f32)>,
}

impl Default for DrawnMount {
    fn default() -> Self {
        Self {
            alpha: 1.0,
            yaw: None,
        }
    }
}

impl ActorSnapshot {
    /// The pose a rider getting off is placed from: the target the mount still moves toward,
    /// or where it stands.
    fn exit_pose(&self) -> ActorPose {
        if self.interpolation_ticks_remaining > 0 {
            self.received_pose
        } else {
            self.current_pose()
        }
    }

    /// The native origin a rider getting off is placed from.
    #[must_use]
    pub fn exit_origin(&self) -> [f32; 3] {
        self.exit_pose()
            .native_position(self.network_position_offset())
    }

    /// The way from where the mount last stood to [`Self::exit_origin`], whose heading orders
    /// the sides a rider gets off on.
    #[must_use]
    pub fn exit_motion(&self) -> [f32; 3] {
        let to = self.exit_pose().position;
        std::array::from_fn(|axis| to[axis] - self.previous_pose.position[axis])
    }
}

impl ActorStore {
    /// Seat feet `rider_unique_id` gets off from, when linked and known. Neither rearing nor the
    /// drawn turn moves it.
    pub(crate) fn rider_exit_seat(&self, rider_unique_id: i64) -> Option<[f32; 3]> {
        let mount = self.snapshot_by_unique(self.ridden_unique_id(rider_unique_id)?)?;
        let rider = self.snapshot_by_unique(rider_unique_id)?;
        let seat = self.seat_for(rider_unique_id, rider, mount)?.position;
        let pose = mount.exit_pose();
        let offset = seat_world_offset(seat, pose.yaw);
        Some(std::array::from_fn(|axis| {
            pose.position[axis] + offset[axis]
        }))
    }

    /// Records that a frame drew the actors `alpha` of the way through their current tick.
    pub(crate) fn note_drawn_frame(&mut self, alpha: f32) {
        self.riding.drawn_mount = DrawnMount { alpha, yaw: None };
        let mount = self
            .local_unique_id
            .and_then(|local| self.ridden_unique_id(local))
            .and_then(|mount| self.unique_to_runtime.get(&mount).copied());
        self.riding.drawn_mount.yaw = mount.and_then(|mount| Some((mount, self.drawn_yaw(mount)?)));
    }

    /// The yaw the latest frame drew `runtime_id` at.
    pub(super) fn drawn_yaw(&self, runtime_id: u64) -> Option<f32> {
        let drawn = self.riding.drawn_mount;
        if let Some((_, yaw)) = drawn.yaw.filter(|(mount, _)| *mount == runtime_id) {
            return Some(yaw);
        }
        let actor = self.actors.get(&runtime_id)?;
        let previous = actor.previous_pose.yaw;
        Some(previous + wrap_degrees(actor.yaw - previous) * drawn.alpha)
    }

    /// Seat feet of `rider_unique_id` for each tick of the coming frame, when linked and known.
    pub(crate) fn rider_seats(&self, rider_unique_id: i64) -> Option<RiderSeats> {
        let ridden = self.ridden_unique_id(rider_unique_id)?;
        let runtime_id = *self.unique_to_runtime.get(&ridden)?;
        let mount = self.actors.get(&runtime_id)?;
        let rider = self
            .actors
            .get(self.unique_to_runtime.get(&rider_unique_id)?)?;
        let seat = self.seat_for(rider_unique_id, rider, mount)?.position;
        let yaw = self.drawn_yaw(runtime_id)?;
        let standing = mount.flag(ActorFlag::Standing.wire_value());
        let mut motion = mount.motion_state();
        let mut rearing = mount.status.rearing;
        Some(std::array::from_fn(|_| {
            let feet = motion.pose.position;
            let offset = seat_world_offset(reared_seat(seat, rearing), yaw);
            motion.tick();
            if mount.is_horse() {
                rearing = actor_animation::step_rearing(rearing, standing);
            }
            std::array::from_fn(|axis| feet[axis] + offset[axis])
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::spawn;
    use super::*;
    use protocol::{ActorEvent, ActorKind, ActorMetadata, ActorMetadataValue, ActorMoveEvent};

    /// The local player on a streamed seat half a block in front of a horse at the origin.
    fn riding() -> ActorStore {
        let mut store = ActorStore::new(1, 0);
        store.set_local_unique_id(10);
        for (runtime_id, unique_id) in [(1, 10), (8, 80)] {
            let ActorEvent::Spawn(mut event) = spawn(runtime_id, unique_id) else {
                unreachable!();
            };
            event.position = [0.0; 3];
            (event.yaw, event.head_yaw, event.body_yaw) = (0.0, 0.0, 0.0);
            if runtime_id == 1 {
                event.metadata = [ActorMetadata {
                    key: protocol_ids::ActorDataKey::SeatOffset.wire_value(),
                    value: ActorMetadataValue::Vector([0.0, 1.0, 0.5]),
                }]
                .into();
            } else {
                event.kind = ActorKind::Entity {
                    identifier: "minecraft:horse".into(),
                };
            }
            store.apply(1, unique_id as u64, ActorEvent::Spawn(event));
        }
        store.apply_link(
            1,
            90,
            protocol::ActorLinkEvent {
                dimension: 0,
                ridden_unique_id: 80,
                rider_unique_id: 10,
                link_type: protocol::ActorLinkType::Rider,
                immediate: false,
                rider_initiated: false,
            },
        );
        store
    }

    fn move_mount(store: &mut ActorStore, sequence: u64, x: f32, yaw: f32, teleported: bool) {
        store.apply(
            1,
            sequence,
            ActorEvent::Move(ActorMoveEvent {
                dimension: 0,
                runtime_id: 8,
                position: [Some(x), None, None],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: Some(yaw),
                head_yaw: None,
                on_ground: None,
                teleported,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            }),
        );
    }

    fn assert_near(seat: [f32; 3], x: f32, z: f32) {
        assert!(
            (seat[0] - x).abs() < 1.0e-5 && (seat[2] - z).abs() < 1.0e-5,
            "{seat:?} is not at {x}, {z}"
        );
    }

    #[test]
    fn a_rider_turns_with_the_yaw_the_last_frame_drew() {
        let mut store = riding();
        move_mount(&mut store, 100, 0.0, 90.0, false);
        store.advance_interpolation_frame(2);
        store.note_drawn_frame(0.25);
        // The second tick turned the mount from 30 to 60 degrees, and the frame drew 37.5.
        let (sin, cos) = 37.5_f32.to_radians().sin_cos();
        for seat in store.rider_seats(10).unwrap() {
            assert_near(seat, -0.5 * sin, 0.5 * cos);
        }
        move_mount(&mut store, 101, 4.0, 0.0, true);
        let (seat, _) = store.rider_seat_pose(10).unwrap();
        assert_near(seat, 4.0 - 0.5 * sin, 0.5 * cos);
        store.note_drawn_frame(0.25);
        assert_near(store.rider_seat_pose(10).unwrap().0, 4.0, 0.5);
    }

    #[test]
    fn a_rider_gets_off_from_where_its_mount_is_heading() {
        let mut store = riding();
        move_mount(&mut store, 100, 3.0, 90.0, false);
        store.advance_interpolation_ticks(1);
        assert_near(store.rider_exit_seat(10).unwrap(), 2.5, 0.0);
        let mount = store.get(8).unwrap();
        assert_near(mount.exit_origin(), 3.0, 0.0);
        assert_near(mount.exit_motion(), 3.0, 0.0);
        store.advance_interpolation_ticks(3);
        assert_near(store.rider_exit_seat(10).unwrap(), 2.5, 0.0);
        assert_near(store.get(8).unwrap().exit_motion(), 0.0, 0.0);
    }

    /// Rearing starts to move the seat the tick after the server's flag, back and up.
    #[test]
    fn a_rearing_horse_moves_its_rider_back_and_up() {
        let mut store = riding();
        let mut stand = |sequence, standing: bool| {
            store.apply(
                1,
                sequence,
                ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 8,
                    metadata: [ActorMetadata {
                        key: protocol_ids::ActorDataKey::Flags.wire_value(),
                        value: ActorMetadataValue::Flags(
                            u64::from(standing) << ActorFlag::Standing.wire_value(),
                        ),
                    }]
                    .into(),
                    properties: [].into(),
                    tick: 0,
                }),
            );
            let seats = store.rider_seats(10).unwrap();
            store.advance_interpolation_ticks(3);
            seats
        };
        let level = stand(100, true);
        for (seat, rearing) in level.into_iter().zip([0.0, 0.45, 0.72, 0.882]) {
            let z = if rearing > 0.0 { -0.7 * rearing } else { 0.5 };
            assert_near(seat, 0.0, z);
            assert!((seat[1] - level[0][1] - 0.15 * rearing).abs() < 1.0e-5);
        }
        let falling = stand(101, false);
        assert_near(falling[0], 0.0, -0.7 * 0.882);
        assert!(falling[1][2] > falling[0][2]);
        assert_near(falling[9], 0.0, 0.5);
    }

    #[test]
    fn each_tick_of_a_frame_reads_the_seat_its_mount_left() {
        let mut store = riding();
        move_mount(&mut store, 100, 3.0, 0.0, false);
        let seats = store.rider_seats(10).unwrap();
        for (seat, x) in seats.into_iter().zip([0.0, 1.0, 2.0, 3.0, 3.0]) {
            assert_near(seat, x, 0.5);
        }
    }
}

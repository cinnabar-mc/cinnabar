//! The local rider's seat for the physics ticks of a coming frame.
//!
//! A tick reports the rider's seat before its mount steps, so each tick reads the pose the
//! previous one left. The seat turns only when a frame is drawn: every tick of a frame uses the
//! yaw the frame before it drew the mount at.

use simulation_clock::MAX_TICKS_PER_FRAME;

use super::{ActorStore, placement::wrap_degrees};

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

impl ActorStore {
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
        let mut motion = self.actors.get(&runtime_id)?.motion_state();
        let yaw = self.drawn_yaw(runtime_id)?;
        let (offset, _) = self.rider_seat_on(rider_unique_id, [0.0; 3], yaw)?;
        Some(std::array::from_fn(|_| {
            let feet = motion.pose.position;
            motion.tick();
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
    fn each_tick_of_a_frame_reads_the_seat_its_mount_left() {
        let mut store = riding();
        move_mount(&mut store, 100, 3.0, 0.0, false);
        let seats = store.rider_seats(10).unwrap();
        for (seat, x) in seats.into_iter().zip([0.0, 1.0, 2.0, 3.0, 3.0]) {
            assert_near(seat, x, 0.5);
        }
    }
}

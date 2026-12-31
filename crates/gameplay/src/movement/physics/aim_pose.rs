//! Tick poses for aim evaluation, and the aim a frame between ticks picks along.

use super::*;

impl LocalPhysicsController {
    /// The `[yaw, pitch]` a frame picks along while the view looks along `live`: as far from the
    /// aim the last tick started from as the frame is into the next one.
    #[must_use]
    pub fn frame_aim(&self, live: [f32; 2]) -> [f32; 2] {
        self.frame_aim_after(live, Duration::ZERO)
    }

    /// Previews the last drawn pick before the next frame spends its sub-tick debt.
    #[must_use]
    pub fn frame_aim_after(&self, live: [f32; 2], dt: Duration) -> [f32; 2] {
        let Some(previous) = self.view.previous_aim else {
            return live;
        };
        // Kept in 64 bits: just short of a tick, a 32-bit fraction rounds to the whole of it.
        let alpha = self.preview_alpha(dt);
        let blend = |from: f32, turn: f32| (f64::from(from) + f64::from(turn) * alpha) as f32;
        let turn = [
            sim::wrap_degrees(live[0] - previous[0]),
            live[1] - previous[1],
        ];
        if turn == [0.0; 2] {
            return live;
        }
        [
            sim::wrap_degrees(blend(previous[0], turn[0])),
            blend(previous[1], turn[1]),
        ]
    }

    /// Restarts frame aims from the `[yaw, pitch]` a server write left the view at.
    pub fn snap_frame_aim(&mut self, aim: [f32; 2]) {
        self.view.previous_aim = Some(aim);
    }

    /// Returns each unseen retained tick in order; a newly activated policy starts at the current tick.
    pub fn aim_poses_after(
        &self,
        last_tick: Option<u64>,
        through_tick: u64,
    ) -> impl Iterator<Item = (u64, [f32; 3], [f32; 3])> + '_ {
        let first = last_tick.map_or(through_tick, |tick| tick.saturating_add(1));
        let samples = self
            .retained
            .sample_history
            .partition_point(|sample| sample.tick < first);
        let controllers = self
            .retained
            .controller_history
            .partition_point(|frame| frame.tick < first);
        self.retained
            .sample_history
            .range(samples..)
            .zip(self.retained.controller_history.range(controllers..))
            .take_while(move |(sample, _)| sample.tick <= through_tick)
            .filter_map(|(sample, frame)| {
                if sample.tick != frame.tick {
                    return None;
                }
                let mut eye = sample.position;
                eye[1] += frame.eye_offset.height(1.0) - PLAYER_NETWORK_OFFSET;
                Some((sample.tick, eye, sample.live_camera_orientation()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movement::integration_tests::VersionedFloor;

    #[test]
    fn catch_up_aim_poses_use_each_tick_eye_and_borrow_retained_storage() {
        let world = VersionedFloor(1);
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 1.0 + PLAYER_NETWORK_OFFSET, 0.0], 0, true);
        let context = PhysicsSampleContext {
            camera_orientation: [0.0, 0.0, 1.0],
            ..Default::default()
        };
        let mut input = MovementInput {
            sneaking: true,
            ..Default::default()
        };
        input.forward = 1.0;
        let completed =
            physics.advance_with_context(Duration::from_millis(150), input, context, &world);
        assert_eq!(completed.samples.len(), 3);
        let poses: Vec<_> = physics.aim_poses_after(Some(0), 3).collect();
        assert_eq!(
            poses.iter().map(|pose| pose.0).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!((poses[0].1[1] - (1.0 + PLAYER_NETWORK_OFFSET - 0.175)).abs() < 1e-6);
        assert!((poses[1].1[1] - (1.0 + PLAYER_NETWORK_OFFSET - 0.2625)).abs() < 1e-6);
        assert_eq!(poses[2].2, context.camera_orientation);
        assert_eq!(physics.aim_poses_after(None, 3).count(), 1);
        assert_eq!(physics.aim_poses_after(Some(3), 3).count(), 0);
        physics.reanchor_network_position([0.0, 1.0 + PLAYER_NETWORK_OFFSET, 0.0], 5, true);
        assert_eq!(physics.aim_poses_after(Some(0), 5).count(), 0);
    }
}

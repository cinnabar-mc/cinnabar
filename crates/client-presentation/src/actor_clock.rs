//! Actor interpolation timing and local visibility publication.
use crate::local_player::{LocalAvatarPresentation, LocalAvatarVisibilityCarrier};
use std::time::Duration;
const ACTOR_TICK_NANOS: u128 = simulation_clock::TICK_DURATION.as_nanos();
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorFrameStep {
    pub ticks: u32,
    pub partial_tick: f32,
}

/// Publishes local body visibility from the current subject and view, clearing missing poses.
pub fn publish_local_actor_visibility(
    avatar: &LocalAvatarPresentation,
    perspective: semantic_input::PerspectiveMode,
    camera: Option<&crate::camera::ServerCameraView>,
    authoritative_subject_eye: Option<bevy::prelude::Vec3>,
    authoritative_subject_feet: Option<bevy::prelude::Vec3>,
    rotation: bevy::prelude::Quat,
    carrier: &mut LocalAvatarVisibilityCarrier,
) {
    // LocalViewPose may contain the collision-resolved, boomed camera eye in
    // third person. The body instead follows the live physics/server subject;
    // the frozen interaction frame can legitimately lag both authorities.
    let (Some(subject_eye), Some(subject_feet)) =
        (authoritative_subject_eye, authoritative_subject_feet)
    else {
        carrier.clear();
        return;
    };
    let first_person = perspective == semantic_input::PerspectiveMode::FirstPerson;
    let first_person = camera.map_or(first_person, |camera| {
        camera.renders_first_person(first_person)
    });
    let body_visibility = if first_person {
        semantic_input::PerspectiveMode::FirstPerson
    } else {
        semantic_input::PerspectiveMode::ThirdPersonBack
    };
    avatar.publish_view_visibility(
        body_visibility,
        subject_eye,
        subject_feet,
        rotation,
        carrier,
    );
}

/// Chooses the finite predicted eye, falling back to the resolved server position.
pub fn authoritative_local_actor_eye(
    predicted_eye: Option<[f32; 3]>,
    resolved_server_network_position: Option<[f32; 3]>,
) -> Option<bevy::prelude::Vec3> {
    predicted_eye
        .or(resolved_server_network_position)
        .map(bevy::prelude::Vec3::from_array)
        .filter(|eye| eye.is_finite())
}

#[derive(Debug, Default)]
pub struct ActorFrameClock {
    accumulated_nanos: u128,
}

impl ActorFrameClock {
    /// Advances actor time with its fractional remainder, capping whole ticks at simulation_clock::MAX_TICKS_PER_FRAME.
    /// Discards excess catch-up ticks so the next frame does not replay the stall.
    pub fn advance(&mut self, delta: Duration) -> ActorFrameStep {
        let elapsed = self.accumulated_nanos.saturating_add(delta.as_nanos());
        let ticks = (elapsed / ACTOR_TICK_NANOS).min(simulation_clock::MAX_TICKS_PER_FRAME.into());
        self.set_step(ticks as u32, elapsed % ACTOR_TICK_NANOS, delta)
    }

    /// Between ticks, resuming prediction cannot rewind or spend a paused interval twice.
    pub(crate) fn set_step(
        &mut self,
        ticks: u32,
        remainder_nanos: u128,
        delta: Duration,
    ) -> ActorFrameStep {
        self.accumulated_nanos = if ticks == 0 {
            remainder_nanos.clamp(
                self.accumulated_nanos,
                self.accumulated_nanos + delta.as_nanos(),
            )
        } else {
            remainder_nanos
        };
        ActorFrameStep {
            ticks,
            partial_tick: self.accumulated_nanos as f32 / ACTOR_TICK_NANOS as f32,
        }
    }

    /// Clears interpolation time when the actor session changes.
    pub fn reset(&mut self) {
        self.accumulated_nanos = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resuming_prediction_holds_the_paused_fraction_until_a_tick_advances() {
        let tick = simulation_clock::TICK_DURATION;
        let mut clock = ActorFrameClock::default();
        let paused = clock.advance(tick * 3 / 4);
        assert_eq!((paused.ticks, paused.partial_tick), (0, 0.75));
        assert_eq!(clock.set_step(0, (tick / 2).as_nanos(), tick / 4), paused);
        let next = clock.set_step(1, 0, tick / 2);
        assert_eq!((next.ticks, next.partial_tick), (1, 0.0));
    }

    #[test]
    fn a_second_pause_cannot_reuse_time_consumed_by_the_first() {
        let tenth = simulation_clock::TICK_DURATION / 10;
        let mut clock = ActorFrameClock::default();
        clock.set_step(0, (tenth * 8).as_nanos(), tenth * 8);
        let first = clock.advance(tenth * 4);
        let resumed = clock.set_step(0, (tenth * 9).as_nanos(), tenth);
        let second = clock.advance(tenth);
        assert_eq!(first.ticks + resumed.ticks + second.ticks, 1);
        assert_eq!(second.partial_tick, 0.4);
    }

    #[test]
    fn a_stalled_frame_replays_at_most_the_vanilla_tick_cap() {
        let tick = simulation_clock::TICK_DURATION;
        let mut clock = ActorFrameClock::default();
        let stalled = clock.advance(tick * 240 + tick / 2);
        assert_eq!(stalled.ticks, simulation_clock::MAX_TICKS_PER_FRAME);
        assert_eq!(stalled.partial_tick, 0.5);
        let next = clock.advance(tick / 2);
        assert_eq!((next.ticks, next.partial_tick), (1, 0.0));
    }
}

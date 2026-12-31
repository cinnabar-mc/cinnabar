/// Minimal camera & clock patch applied directly to the Render world on fast-replay frames
/// that bypass Bevy's Main schedule and full ExtractSchedule.
#[derive(bevy::prelude::Resource, Clone, Copy, Debug)]
pub struct FastReplayPatch {
    pub camera_translation: bevy::math::Vec3,
    pub camera_rotation: bevy::math::Quat,
    pub camera_remainder: bevy::math::Vec3,
    pub partial_tick: f32,
    pub frame_nanos: u64,
}

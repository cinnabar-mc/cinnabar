//! Per-system HUD samples keyed by their presentation inputs.
use super::{GlobalTransform, consumed::ConsumedTicks};
use bevy::{
    ecs::change_detection::Tick,
    prelude::{Mat4, Transform, Vec3},
};
use chunk_pipeline::WorldStream;
use ui_screens::hud_renderers::LocatorView;

#[derive(PartialEq)]
struct LightKey {
    session: u64,
    column: world::ChunkKey,
    range: Option<protocol::DimensionRange>,
    revision: Option<u64>,
    position: [f32; 3],
}

#[derive(Default)]
pub(super) struct Samples {
    light: Option<(LightKey, Option<f32>)>,
    projection: Option<(Transform, Mat4, GlobalTransform, Mat4)>,
    locator: Option<(Transform, f32, LocatorView)>,
    feet: Option<(Vec3, [i32; 3])>,
    weather: ConsumedTicks<1>,
    thunderstorm: bool,
    empty_actors: Option<(u64, u64)>,
}

impl Samples {
    /// Solved light can arrive between simulation ticks, even for a stationary camera.
    pub(super) fn ambient(&mut self, stream: &WorldStream, position: [f32; 3]) -> Option<f32> {
        let dimension = stream.current_dimension();
        let column = world::ChunkKey::new(
            dimension,
            (position[0].floor() as i32).div_euclid(16),
            (position[2].floor() as i32).div_euclid(16),
        );
        let key = LightKey {
            session: stream.authority().actor_session_id(),
            column,
            range: stream.authority().dimension_range(dimension),
            revision: stream.column_light_revision(column),
            position,
        };
        if let Some((old, value)) = &self.light
            && old == &key
        {
            return *value;
        }
        let value = stream.ambient_brightness_at(position);
        self.light = Some((key, value));
        value
    }

    /// Compare the full projection, including asymmetric frusta and custom cameras.
    pub(super) fn camera(&mut self, transform: Transform, clip: Mat4) -> (GlobalTransform, Mat4) {
        if let Some((old, projection, global, result)) = self.projection
            && old == transform
            && projection == clip
        {
            return (global, result);
        }
        let global = GlobalTransform::from(transform);
        let result = clip * global.to_matrix().inverse();
        self.projection = Some((transform, clip, global, result));
        (global, result)
    }

    /// Marker lifetimes remain live while the camera basis is unchanged.
    pub(super) fn locator(&mut self, transform: Transform, fov: f32) -> LocatorView {
        if let Some((old, angle, view)) = self.locator
            && old == transform
            && angle == fov
        {
            return view;
        }
        let view = LocatorView {
            position: transform.translation.to_array(),
            forward: transform.forward().to_array(),
            right: transform.right().to_array(),
            vertical_fov: fov,
        };
        self.locator = Some((transform, fov, view));
        view
    }

    /// Keep fractional movement across a block boundary visible immediately.
    pub(super) fn block(&mut self, feet: Vec3) -> [i32; 3] {
        if let Some((old, block)) = self.feet
            && old == feet
        {
            return block;
        }
        let block = feet.to_array().map(|axis| axis.floor() as i32);
        self.feet = Some((feet, block));
        block
    }

    /// Record weather only on frames that make it through startup and viewport checks.
    pub(super) fn thunder(
        &mut self,
        revision: Tick,
        now: Tick,
        read: impl FnOnce() -> bool,
    ) -> bool {
        if !self.weather.unchanged([revision]) {
            self.thunderstorm = read();
            self.weather.record([revision], now);
        }
        self.thunderstorm
    }

    /// After one empty projection retires stale text, skip candidate preparation until
    /// actor membership changes. Live actors still interpolate on every redraw.
    pub(super) fn project_remote(&mut self, stream: &WorldStream) -> bool {
        let authority = stream.authority();
        let key = (
            authority.actor_store_revision(),
            authority.local_player_runtime_id(),
        );
        if self.empty_actors == Some(key) {
            return false;
        }
        self.empty_actors = authority.remote_actors().next().is_none().then_some(key);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_and_block_follow_changes_between_ticks() {
        let mut samples = Samples::default();
        let mut camera = Transform::IDENTITY;
        for clip in [Mat4::IDENTITY, Mat4::from_scale(Vec3::splat(2.0))] {
            for x in [0.0, -0.01, -0.01, 1.0] {
                camera.translation.x = x;
                let expected = clip * GlobalTransform::from(camera).to_matrix().inverse();
                assert_eq!(samples.camera(camera, clip).1, expected);
                assert_eq!(samples.block(camera.translation)[0], x.floor() as i32);
                assert_eq!(samples.locator(camera, 1.0).position[0], x);
            }
        }
    }
}

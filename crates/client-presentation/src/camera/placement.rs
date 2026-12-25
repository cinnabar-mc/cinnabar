//! Places the player camera, keeping the look it is drawn with apart from the one touch aims along.

use bevy::{
    ecs::query::QueryData,
    math::DVec3,
    prelude::{Component, Entity, Quat, Transform},
};
use render_scene::CameraPositionRemainder;

/// The look touch aims along, where it differs from the one the camera is drawn with.
///
/// The front view looks back at the player from a 32-bit position, so rounding bends its look far
/// from the origin. The camera is drawn along the exact look, but the server receives the aim and
/// must keep seeing the bent one.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct CameraAim(Option<Bent>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Bent {
    aimed: Quat,
    drawn: Quat,
}

impl CameraAim {
    fn new(aimed: Quat, drawn: Quat) -> Self {
        Self((aimed != drawn).then_some(Bent { aimed, drawn }))
    }

    /// The look touch aims along while the camera is drawn along `rotation`. A camera turned
    /// without telling this component aims where it looks.
    #[must_use]
    pub fn along(&self, rotation: Quat) -> Quat {
        match self.0 {
            Some(bent) if bent.drawn == rotation => bent.aimed,
            _ => rotation,
        }
    }
}

/// The player camera, for systems that decide its whole pose.
#[derive(QueryData)]
#[query_data(mutable)]
pub struct PlacedCamera {
    pub entity: Entity,
    pub transform: &'static mut Transform,
    pub remainder: &'static mut CameraPositionRemainder,
    aim: &'static mut CameraAim,
}

impl PlacedCameraItem<'_, '_> {
    /// Moves the camera to `pose`, whose position was rounded from `exact`. Touch aims along the
    /// pose's own look; the camera is drawn along `drawn`.
    pub fn place(&mut self, pose: Transform, exact: DVec3, drawn: Quat) {
        *self.transform = pose.with_rotation(drawn);
        *self.remainder = CameraPositionRemainder::new(exact, pose.translation);
        *self.aim = CameraAim::new(pose.rotation, drawn);
    }

    /// Moves the camera to a `pose` that is neither rounded nor bent.
    pub fn replace(&mut self, pose: Transform) {
        self.place(pose, pose.translation.as_dvec3(), pose.rotation);
    }

    /// The camera's pose with the look touch aims along.
    #[must_use]
    pub fn aimed_pose(&self) -> Transform {
        self.transform
            .with_rotation(self.aim.along(self.transform.rotation))
    }
}

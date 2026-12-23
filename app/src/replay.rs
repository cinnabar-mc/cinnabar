use bevy::prelude::*;
use std::{
    collections::VecDeque,
    f32::consts::{PI, TAU},
    path::PathBuf,
    time::Duration,
};

mod clip;
mod library;
mod players;
mod record;
pub(crate) mod viewer;

/// Records in the background while the player's setting is on, and lists saved clips in the
/// menu. `world_assets` is the carrier the viewer reopens them with.
pub(crate) fn install(app: &mut App, directory: PathBuf, world_assets: PathBuf) {
    record::install(app, directory.clone());
    library::install(app, directory, world_assets);
}

pub(crate) const DIRECTORY: &str = "replays";
const EXTENSION: &str = "cnbrreplay";
const WINDOW: Duration = Duration::from_secs(30);
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
const MAX_SAMPLES: usize = (WINDOW.as_millis() / SAMPLE_INTERVAL.as_millis()) as usize + 1;
const SECTION_RADIUS: i32 = 2;
const REGION_WIDTH: usize = (SECTION_RADIUS * 2 + 1) as usize;
const MAX_SECTIONS: usize = REGION_WIDTH.pow(3);

#[derive(Clone, Copy, Debug)]
struct Pose {
    position: Vec3,
    rotation: Quat,
    /// Vertical field of view in radians.
    fov: f32,
}

impl Pose {
    /// The view through a live camera.
    fn of(transform: &Transform, projection: &Projection) -> Self {
        let fov = match projection {
            Projection::Perspective(perspective) => perspective.fov,
            _ => PerspectiveProjection::default().fov,
        };
        Self {
            position: transform.translation,
            rotation: transform.rotation,
            fov,
        }
    }

    fn apply(self, transform: &mut Transform, projection: &mut Mut<Projection>) {
        transform.translation = self.position;
        transform.rotation = self.rotation;
        if let Projection::Perspective(current) = &**projection
            && current.fov != self.fov
            && let Projection::Perspective(current) = &mut **projection
        {
            current.fov = self.fov;
        }
    }

    /// Turns the shortest way round by yaw, pitch and roll, so a level camera stays level and a
    /// tilted one moves evenly between its tilts.
    fn interpolate(self, later: Self, alpha: f32) -> Self {
        let from = <[f32; 3]>::from(self.rotation.to_euler(EulerRot::YXZ));
        let (yaw, pitch, roll) = later.rotation.to_euler(EulerRot::YXZ);
        // The second form is the same rotation, reached by tilting past straight up or down.
        let [direct, over] = [[yaw, pitch, roll], [yaw + PI, PI - pitch, roll + PI]].map(|to| {
            std::array::from_fn::<_, 3, _>(|axis| (to[axis] - from[axis] + PI).rem_euclid(TAU) - PI)
        });
        let size = |turn: [f32; 3]| turn.into_iter().map(f32::abs).sum::<f32>();
        let turn = if size(over) < size(direct) {
            over
        } else {
            direct
        };
        let [yaw, pitch, roll] = std::array::from_fn(|axis| from[axis] + turn[axis] * alpha);
        Self {
            position: self.position.lerp(later.position, alpha),
            rotation: Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll),
            fov: self.fov.lerp(later.fov, alpha),
        }
    }
}

#[derive(Clone, Debug)]
struct Sample {
    at: Duration,
    pose: Pose,
    /// The player whose eyes the camera looks through.
    eyes: Option<u32>,
    players: Vec<players::PlayerFrame>,
}

impl Sample {
    fn player(&self, player: u32) -> Option<&players::PlayerFrame> {
        self.players.iter().find(|frame| frame.player == player)
    }

    fn relative(&self, first: Duration, origin: Vec3) -> Self {
        let mut sample = self.clone();
        sample.at -= first;
        sample.pose.position -= origin;
        for frame in &mut sample.players {
            frame.motion.position = (Vec3::from(frame.motion.position) - origin).into();
        }
        sample
    }
}

#[derive(Default)]
struct RollingSamples {
    generation: Option<(u64, u64)>,
    samples: VecDeque<Sample>,
    capture: players::PlayerCapture,
}

impl RollingSamples {
    /// Forgets what lies before the window ending `at` or belongs to another terrain, and
    /// answers whether the next sample is due.
    fn advance(&mut self, generation: (u64, u64), at: Duration) -> bool {
        if self.generation != Some(generation) {
            *self = Self {
                generation: Some(generation),
                ..Self::default()
            };
        }
        while self
            .samples
            .front()
            .is_some_and(|first| at.saturating_sub(first.at) > WINDOW)
        {
            self.samples.pop_front();
        }
        self.samples
            .back()
            .is_none_or(|last| at.saturating_sub(last.at) >= SAMPLE_INTERVAL)
    }

    fn relative_samples(&self, end: &Sample, origin: Vec3) -> Vec<Sample> {
        let first = self.samples.front().map_or(end.at, |sample| sample.at);
        self.samples
            .iter()
            .filter(|sample| end.at.saturating_sub(sample.at) >= Duration::from_millis(1))
            .chain([end])
            .map(|sample| sample.relative(first, origin))
            .collect()
    }
}

#[cfg(test)]
mod tests;

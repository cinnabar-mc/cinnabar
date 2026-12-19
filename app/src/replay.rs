use bevy::prelude::*;
use std::{collections::VecDeque, path::PathBuf, time::Duration};

mod clip;
mod library;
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
const SAMPLE_INTERVAL: Duration = Duration::from_millis(100);
const MAX_SAMPLES: usize = (WINDOW.as_millis() / SAMPLE_INTERVAL.as_millis()) as usize + 1;
const SECTION_RADIUS: i32 = 2;
const REGION_WIDTH: usize = (SECTION_RADIUS * 2 + 1) as usize;
const MAX_SECTIONS: usize = REGION_WIDTH.pow(3);

#[derive(Clone, Copy, Debug)]
struct Pose {
    position: Vec3,
    rotation: Quat,
}

impl Pose {
    fn transform(self) -> Transform {
        Transform::from_translation(self.position).with_rotation(self.rotation)
    }

    fn interpolate(self, later: Self, alpha: f32) -> Self {
        Self {
            position: self.position.lerp(later.position, alpha),
            rotation: self.rotation.slerp(later.rotation, alpha),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    at: Duration,
    pose: Pose,
}

#[derive(Default)]
struct RollingPoses {
    generation: Option<(u64, u64)>,
    samples: VecDeque<Sample>,
}

impl RollingPoses {
    fn observe(&mut self, generation: (u64, u64), sample: Sample) {
        if self.generation != Some(generation) {
            self.generation = Some(generation);
            self.samples.clear();
        }
        while self
            .samples
            .front()
            .is_some_and(|first| sample.at.saturating_sub(first.at) > WINDOW)
        {
            self.samples.pop_front();
        }
        if self
            .samples
            .back()
            .is_none_or(|last| sample.at.saturating_sub(last.at) >= SAMPLE_INTERVAL)
        {
            self.samples.push_back(sample);
        }
    }

    fn relative_samples(&self, end: Sample, origin: Vec3) -> Vec<Sample> {
        let first = self.samples.front().map_or(end.at, |sample| sample.at);
        self.samples
            .iter()
            .copied()
            .filter(|sample| end.at.saturating_sub(sample.at) >= Duration::from_millis(1))
            .chain([end])
            .map(|sample| Sample {
                at: sample.at - first,
                pose: Pose {
                    position: sample.pose.position - origin,
                    ..sample.pose
                },
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;

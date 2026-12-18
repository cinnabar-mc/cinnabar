use super::{MAX_SECTIONS, Pose, RollingPoses, SECTION_RADIUS, Sample, clip::Clip};
use crate::runtime::world::ClientWorld;
use anyhow::{Context, Result, ensure};
use assets::{NetworkIdMode, RuntimeAssets};
use bevy::{
    prelude::{
        App, ButtonInput, IVec3, KeyCode, Last, Query, Res, ResMut, Resource, Time, Transform, With,
    },
    time::Real,
};
use client_presentation::{
    camera::FlyCamera,
    environment::{WeatherState, WorldClock, visual_world_time},
};
use client_shell::ui_resources::{FrameInputOwner, UiRuntimeResource};
use client_ui::ui_runtime::scene_stack::Scene;
use std::{path::PathBuf, sync::Arc, thread::JoinHandle};
use world::{SUB_CHUNK_SIDE, SubChunk, SubChunkKey};

#[derive(Resource)]
struct BackgroundRecording {
    directory: PathBuf,
    poses: RollingPoses,
    save: Option<JoinHandle<Result<PathBuf>>>,
}

pub(crate) fn install(app: &mut App, directory: PathBuf) {
    app.insert_resource(BackgroundRecording {
        directory,
        poses: RollingPoses::default(),
        save: None,
    })
    .add_systems(Last, record);
}

fn record(
    mut background: ResMut<BackgroundRecording>,
    world: Res<ClientWorld>,
    cameras: Query<&Transform, With<FlyCamera>>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    (clock, weather, mut ui): (
        Res<WorldClock>,
        Res<WeatherState>,
        ResMut<UiRuntimeResource>,
    ),
    owner: Res<FrameInputOwner>,
) {
    if background
        .save
        .as_ref()
        .is_some_and(JoinHandle::is_finished)
    {
        let save = background.save.take().expect("completed save");
        let (title, message) = match save.join() {
            Ok(Ok(path)) => ("Replay saved", format!("Saved to {}", path.display())),
            Ok(Err(error)) => ("Replay save failed", format!("{error:#}")),
            Err(_) => (
                "Replay save failed",
                "The save worker stopped unexpectedly".to_owned(),
            ),
        };
        bevy::log::info!("{title}: {message}");
        client_shell::ui_resources::update(&mut ui, |runtime| {
            runtime.push_client_toast(
                title.into(),
                message.into(),
                time.elapsed().as_millis() as u64,
            );
            true
        });
    }
    let Some(stream) = &world.stream else {
        background.poses = RollingPoses::default();
        return;
    };
    if world.dimension_transfer.active() || owner.0 == Scene::Loading {
        background.poses = RollingPoses::default();
        return;
    }
    let Ok(camera) = cameras.single() else {
        return;
    };
    let sample = Sample {
        at: time.elapsed(),
        pose: Pose {
            position: camera.translation,
            rotation: camera.rotation,
        },
    };
    if !sample.pose.position.is_finite() || !sample.pose.rotation.is_normalized() {
        return;
    }
    background
        .poses
        .observe(stream.terrain_generation(), sample);
    if background.save.is_some()
        || !matches!(owner.0, Scene::Gameplay | Scene::Hud | Scene::Crosshair)
        || !keys.just_pressed(KeyCode::F10)
    {
        return;
    }
    let start = sample.pose.position.floor().as_ivec3();
    let center = IVec3::from_array(
        start
            .to_array()
            .map(|axis| axis.div_euclid(SUB_CHUNK_SIDE as i32)),
    );
    let origin = center.as_vec3() * SUB_CHUNK_SIDE as f32;
    let mut sections = Vec::with_capacity(MAX_SECTIONS);
    let dimension = stream.authority().current_dimension();
    let terrain = stream.authority().terrain();
    for x in -SECTION_RADIUS..=SECTION_RADIUS {
        for y in -SECTION_RADIUS..=SECTION_RADIUS {
            for z in -SECTION_RADIUS..=SECTION_RADIUS {
                let key = SubChunkKey::new(dimension, center.x + x, center.y + y, center.z + z);
                if let Some(section) = terrain.sub_chunk(key) {
                    sections.push((SubChunkKey::new(0, x, y, z), section));
                }
            }
        }
    }
    let directory = background.directory.clone();
    let snapshot = Snapshot {
        assets: Arc::clone(&world.runtime_assets),
        mode: stream.network_id_mode(),
        samples: background.poses.relative_samples(sample, origin),
        sections,
        sky_ticks: visual_world_time(*clock, time.elapsed_secs_f64())
            .rem_euclid(f64::from(world::TICKS_PER_DAY)) as u32,
        weather: [weather.rain_level(), weather.lightning_level()],
    };
    match std::thread::Builder::new()
        .name("replay-save".to_owned())
        .spawn(move || {
            snapshot
                .into_clip()?
                .save(&directory)
                .context("write replay file")
        }) {
        Ok(worker) => background.save = Some(worker),
        Err(error) => bevy::log::warn!("Could not start replay save: {error}"),
    }
}

struct Snapshot {
    assets: Arc<RuntimeAssets>,
    mode: NetworkIdMode,
    samples: Vec<Sample>,
    sections: Vec<(SubChunkKey, Arc<SubChunk>)>,
    sky_ticks: u32,
    weather: [f32; 2],
}

impl Snapshot {
    fn into_clip(self) -> Result<Clip> {
        let carrier = self
            .assets
            .carrier_identity()
            .context("replays require the installed terrain carrier")?;
        let air = self
            .assets
            .air_network_id(NetworkIdMode::Sequential)
            .context("terrain carrier has no air block")?;
        ensure!(!self.sections.is_empty(), "nearby terrain is still loading");
        let sections = self
            .sections
            .into_iter()
            .map(|(key, section)| {
                let cells = Box::new(std::array::from_fn(|index| {
                    let x = (index / SUB_CHUNK_SIDE.pow(2)) as u8;
                    let z = ((index / SUB_CHUNK_SIDE) % SUB_CHUNK_SIDE) as u8;
                    let y = (index % SUB_CHUNK_SIDE) as u8;
                    section
                        .runtime_id(0, x, y, z)
                        .and_then(|value| match self.mode {
                            NetworkIdMode::Hashed => self.assets.sequential_id_for_hash(value),
                            NetworkIdMode::Sequential => {
                                self.assets.is_known(self.mode, value).then_some(value)
                            }
                        })
                        .unwrap_or(air)
                }));
                (key, cells)
            })
            .collect();
        Ok(Clip {
            carrier,
            sky_ticks: self.sky_ticks,
            weather: self.weather,
            samples: self.samples,
            sections,
        })
    }
}

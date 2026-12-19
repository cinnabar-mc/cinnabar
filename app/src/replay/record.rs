use super::{
    MAX_SECTIONS, Pose, RollingPoses, SECTION_RADIUS, Sample,
    clip::{Cells, Clip},
    library::ReplayLibrary,
};
use crate::runtime::world::ClientWorld;
use anyhow::{Context, Result, ensure};
use assets::{NetworkIdMode, RuntimeAssets};
use bevy::{
    input::{ButtonState, keyboard::KeyboardInput},
    prelude::{
        App, DetectChangesMut, IVec3, KeyCode, Last, MessageReader, Query, Res, ResMut, Resource,
        Time, Transform, With,
    },
    time::Real,
};
use client_presentation::{
    camera::FlyCamera,
    environment::{WeatherState, WorldClock, visual_world_time},
};
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{FrameInputOwner, UiRuntimeResource},
};
use client_ui::ui_runtime::scene_stack::Scene;
use launcher::menu::settings_options::SettingId;
use std::{path::PathBuf, sync::Arc, thread::JoinHandle};
use world::{SUB_CHUNK_SIDE, SubChunk, SubChunkKey};

#[derive(Resource)]
struct BackgroundRecording {
    directory: PathBuf,
    poses: RollingPoses,
    save: Option<JoinHandle<Result<PathBuf>>>,
}

/// The menu asked to save the last seconds.
#[derive(Default, Resource)]
pub(super) struct SaveRequest(pub(super) bool);

impl Drop for BackgroundRecording {
    fn drop(&mut self) {
        if let Some(save) = self.save.take() {
            match save.join() {
                Ok(Ok(path)) => bevy::log::info!("Replay saved to {}", path.display()),
                Ok(Err(error)) => bevy::log::error!("Replay save failed: {error:#}"),
                Err(_) => bevy::log::error!("The replay save worker stopped unexpectedly"),
            }
        }
    }
}

pub(super) fn install(app: &mut App, directory: PathBuf) {
    app.insert_resource(BackgroundRecording {
        directory,
        poses: RollingPoses::default(),
        save: None,
    })
    .init_resource::<SaveRequest>()
    .add_systems(Last, record);
}

fn record(
    mut background: ResMut<BackgroundRecording>,
    world: Res<ClientWorld>,
    cameras: Query<&Transform, With<FlyCamera>>,
    (mut keys, mut request, mut library): (
        MessageReader<KeyboardInput>,
        ResMut<SaveRequest>,
        ResMut<ReplayLibrary>,
    ),
    time: Res<Time<Real>>,
    (clock, weather, mut ui): (
        Res<WorldClock>,
        Res<WeatherState>,
        ResMut<UiRuntimeResource>,
    ),
    (owner, menu): (Res<FrameInputOwner>, Res<MenuRuntime>),
) {
    let pressed = keys
        .read()
        .filter(|key| {
            key.key_code == KeyCode::F10 && key.state == ButtonState::Pressed && !key.repeat
        })
        .count()
        > 0;
    if background
        .save
        .as_ref()
        .is_some_and(JoinHandle::is_finished)
    {
        let save = background.save.take().expect("completed save");
        let (title, message) = match save.join() {
            Ok(Ok(path)) => {
                bevy::log::info!("Replay saved to {}", path.display());
                library.scanned = false;
                (
                    "Replay saved",
                    "Open it from Replays in the main menu.".to_owned(),
                )
            }
            Ok(Err(error)) => {
                bevy::log::error!("Replay save failed: {error:#}");
                ("Replay save failed", format!("{error:#}"))
            }
            Err(_) => (
                "Replay save failed",
                "The save worker stopped unexpectedly".to_owned(),
            ),
        };
        client_shell::ui_resources::update(&mut ui, |runtime| {
            runtime.push_client_toast(
                title.into(),
                message.into(),
                time.elapsed().as_millis() as u64,
            );
            true
        });
    }
    let requested = std::mem::take(&mut request.bypass_change_detection().0);
    if menu.settings_snapshot().0.value(SettingId::RecordReplays) == 0 {
        if !background.poses.samples.is_empty() {
            background.poses = RollingPoses::default();
        }
        return;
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
        || !(requested
            || matches!(owner.0, Scene::Gameplay | Scene::Hud | Scene::Crosshair) && pressed)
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
                let layers = section_layers(&section, |value| {
                    value
                        .and_then(|value| match self.mode {
                            NetworkIdMode::Hashed => self.assets.sequential_id_for_hash(value),
                            NetworkIdMode::Sequential => {
                                self.assets.is_known(self.mode, value).then_some(value)
                            }
                        })
                        .unwrap_or(air)
                });
                (key, layers)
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

/// Resolves each storage independently, including the empty section's air fallback.
fn section_layers(section: &SubChunk, resolve: impl Fn(Option<u32>) -> u32) -> Box<[Cells]> {
    (0..section.storages().len().max(1))
        .map(|layer| {
            std::array::from_fn(|index| {
                let x = (index / SUB_CHUNK_SIDE.pow(2)) as u8;
                let z = ((index / SUB_CHUNK_SIDE) % SUB_CHUNK_SIDE) as u8;
                let y = (index % SUB_CHUNK_SIDE) as u8;
                resolve(section.runtime_id(layer, x, y, z))
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::keyboard::Key;

    #[test]
    fn f10_saves_a_clip_and_still_runs_a_command_macro_bound_to_it() {
        let mut app = crate::tests::gameplay_click::gameplay_app(false);
        let directory = tempfile::tempdir().unwrap();
        app.init_resource::<WorldClock>()
            .init_resource::<WeatherState>();
        app.world_mut()
            .spawn((FlyCamera::default(), Transform::default()));
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(launcher::menu::MenuAction::SettingsOption(
            SettingId::RecordReplays.index() as u16,
            1,
        ));
        assert!(client_shell::menu::test_support::arm_command_macro(
            &mut menu,
            0,
            semantic_input::PhysicalControl::KeyboardUsage(0x43),
            "time set day",
        ));
        super::super::install(&mut app, directory.path().to_owned(), PathBuf::new());
        app.update();
        let window = app
            .world_mut()
            .query_filtered::<bevy::prelude::Entity, With<bevy::window::Window>>()
            .single(app.world())
            .unwrap();
        for (key_code, logical_key) in [(KeyCode::AltLeft, Key::Alt), (KeyCode::F10, Key::F10)] {
            app.world_mut()
                .resource_mut::<bevy::prelude::ButtonInput<KeyCode>>()
                .press(key_code);
            app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
            });
        }
        app.update();
        assert_eq!(
            app.world()
                .resource::<UiRuntimeResource>()
                .pending_chat_sends()
                .len(),
            1
        );
        assert!(app.world().resource::<BackgroundRecording>().save.is_some());
    }

    #[test]
    fn a_finished_save_appears_in_the_library_that_is_already_open() {
        use launcher::menu::{MenuAction, MenuScreen};
        let mut app = crate::tests::gameplay_click::gameplay_app(true);
        let directory = tempfile::tempdir().unwrap();
        app.init_resource::<WorldClock>()
            .init_resource::<WeatherState>();
        super::super::install(&mut app, directory.path().to_owned(), PathBuf::new());
        app.world_mut()
            .resource_mut::<MenuRuntime>()
            .activate(MenuAction::Navigate(MenuScreen::Replays));
        app.update();
        let listed = |app: &mut App, count| {
            test_time::eventually("the library lists its clips", || {
                app.update();
                let library = app.world().resource::<MenuRuntime>().replay_library();
                !library.loading && library.clips.len() == count
            });
        };
        listed(&mut app, 0);

        let path = directory.path().to_owned();
        app.world_mut().resource_mut::<BackgroundRecording>().save = Some(std::thread::spawn(
            move || Ok(one_block_clip().save(&path)?),
        ));
        listed(&mut app, 1);
    }

    fn one_block_clip() -> Clip {
        Clip {
            carrier: [0; 32],
            sky_ticks: 0,
            weather: [0.0; 2],
            samples: vec![super::super::tests::sample(0, 0.0)],
            sections: [(
                SubChunkKey::new(0, 0, 0, 0),
                vec![[0; world::BLOCKS_PER_SUB_CHUNK]].into_boxed_slice(),
            )]
            .into(),
        }
    }

    #[test]
    fn recording_preserves_both_blocks_in_a_waterlogged_cell() {
        let mut values = [[0; world::BLOCKS_PER_SUB_CHUNK]; 2];
        let index = (3 * SUB_CHUNK_SIDE + 5) * SUB_CHUNK_SIDE + 7;
        values[0][index] = 11;
        values[1][index] = 23;
        let section = SubChunk::from_runtime_layers(&values);
        let layers = section_layers(&section, |value| value.unwrap_or(0));
        let key = SubChunkKey::new(0, 0, 0, 0);
        let directory = tempfile::tempdir().unwrap();
        let clip = Clip {
            carrier: [0; 32],
            sky_ticks: 0,
            weather: [0.0; 2],
            samples: vec![super::super::tests::sample(0, 0.0)],
            sections: [(key, layers)].into(),
        };
        let path = clip.save(directory.path()).unwrap();
        let reopened = Clip::open(&path).unwrap();
        let loaded = SubChunk::from_runtime_layers(&reopened.sections[&key]);
        assert_eq!(loaded.runtime_id(0, 3, 7, 5), Some(11));
        assert_eq!(loaded.runtime_id(1, 3, 7, 5), Some(23));
        assert!(section.blocks_match(&loaded));
    }

    #[test]
    fn shutdown_waits_for_clip_publication() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().to_owned();
        let worker = std::thread::spawn(move || Ok(one_block_clip().save(&path)?));
        drop(BackgroundRecording {
            directory: directory.path().to_owned(),
            poses: RollingPoses::default(),
            save: Some(worker),
        });
        let saved = directory
            .path()
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(Clip::open(&saved).is_ok());
    }
}

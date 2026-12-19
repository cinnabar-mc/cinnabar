use super::{Pose, clip::Clip};
use anyhow::{Context, Result, ensure};
use assets::{NetworkIdMode, RuntimeAssets};
use bevy::{
    core_pipeline::tonemapping::Tonemapping,
    input::mouse::AccumulatedMouseMotion,
    prelude::{
        App, ButtonInput, Camera3d, Commands, Component, DetectChanges, DetectChangesMut, Entity,
        EulerRot, Has, IntoScheduleConfigs, KeyCode, MouseButton, Msaa, Mut, PerspectiveProjection,
        PostUpdate, Projection, Quat, Res, ResMut, Resource, Single, Startup, Time, Transform,
        Update, Vec2, Vec3, Window, With, default,
    },
    render::render_resource::TextureUsages,
    time::Real,
    window::PrimaryWindow,
};
use client_presentation::environment::{
    EnvironmentContext, WeatherState, WorldClock, atmosphere::derive_profiled_atmosphere_frame,
};
use meshing::{BlockClassifier, CameraMedium, ChunkMesh, MeshScratch};
use render_scene::{
    AtmosphereFrame, AtmosphereTextureAssets, AtmosphereViewInputs, ChunkAnimationClock,
    ChunkRenderApplySet, ChunkRenderQueue, ChunkUploadPriority, WorldLighting,
    shaderpack::{ShaderPackFrameInputs, ShaderPackRendering, ShaderPackStatus},
};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use world::{MeshNeighbourhood, SubChunk, SubChunkKey};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod export;

const KEYFRAME_LIMIT: usize = 128;
const SEEK_STEP: Duration = Duration::from_secs(1);
const CAMERA_SPEED: f32 = 12.0;
const MESHES_PER_FRAME: usize = 8;
const SKY_DISTANCE_BLOCKS: f32 = 256.0;
const SPEEDS: [f32; 4] = [0.25, 0.5, 1.0, 2.0];

type TerrainMesh = (SubChunkKey, ChunkMesh);

#[derive(Component)]
pub(crate) struct ReplayCamera;

#[derive(Resource)]
struct TerrainUpload {
    pending: Option<TerrainMesh>,
    meshes: crossbeam_channel::Receiver<TerrainMesh>,
    complete: bool,
}

#[derive(Resource)]
struct Playback {
    clip: Clip,
    at: Duration,
    playing: bool,
    speed: usize,
    camera: CameraSource,
    path: BTreeMap<Duration, Pose>,
    sky_ticks: u32,
    weather: [f32; 2],
    brightness: f32,
    shader_disabled: bool,
    exporting: bool,
    export_status: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CameraSource {
    Recorded,
    Free,
    Keyframes,
}

pub(crate) fn install(
    app: &mut App,
    path: &std::path::Path,
    assets: Arc<RuntimeAssets>,
    video_directory: std::path::PathBuf,
    export_request: Option<crate::args::ReplayVideoFormat>,
    brightness: f32,
) -> Result<()> {
    let mut clip = Clip::open(path).context("open local replay")?;
    ensure!(
        assets.carrier_identity() == Some(clip.carrier),
        "this replay needs the terrain carrier it was recorded with"
    );
    let air = assets
        .air_network_id(NetworkIdMode::Sequential)
        .context("terrain carrier has no air block")?;
    let sections = std::mem::take(&mut clip.sections);
    let (send, meshes) = crossbeam_channel::bounded(2);
    std::thread::Builder::new()
        .name("replay-terrain".to_owned())
        .spawn(move || {
            let sections: BTreeMap<_, _> = sections
                .into_iter()
                .map(|(key, mut layers)| {
                    for value in layers.iter_mut().flatten() {
                        if !assets.is_known(NetworkIdMode::Sequential, *value) {
                            *value = air;
                        }
                    }
                    (key, SubChunk::from_runtime_layers(&layers))
                })
                .collect();
            let mut scratch = MeshScratch::default();
            let classifier = BlockClassifier::new(air);
            for (&key, section) in &sections {
                let mesh = mesh_section(key, section, &sections, classifier, &assets, &mut scratch);
                if send.send((key, mesh)).is_err() {
                    break;
                }
            }
        })
        .context("start replay terrain preparation")?;
    app.insert_resource(TerrainUpload {
        pending: None,
        meshes,
        complete: false,
    })
    .insert_resource(Playback {
        at: Duration::ZERO,
        playing: false,
        speed: 2,
        camera: CameraSource::Recorded,
        path: BTreeMap::new(),
        sky_ticks: clip.sky_ticks,
        weather: clip.weather,
        brightness,
        shader_disabled: false,
        exporting: false,
        export_status: None,
        clip,
    });
    add_systems(app);
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    export::install(app, video_directory, export_request);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = (video_directory, export_request);
    Ok(())
}

fn add_systems(app: &mut App) {
    app.add_systems(Startup, spawn_camera)
        .add_systems(Update, upload_terrain.before(ChunkRenderApplySet))
        .add_systems(
            Update,
            (update_playback, update_sky, update_shader, window_status).chain(),
        )
        .add_systems(PostUpdate, animate_terrain);
}

/// Replaces the renderer's elapsed-time clock so animated blocks follow the timeline.
fn animate_terrain(playback: Res<Playback>, mut clock: ResMut<ChunkAnimationClock>) {
    *clock = ChunkAnimationClock::from_elapsed_seconds(playback.at.as_secs_f64());
}

pub(crate) fn prepare_export_rendering(app: &mut App) {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    export::prepare_rendering(app);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = app;
}

fn mesh_section(
    key: SubChunkKey,
    section: &SubChunk,
    sections: &BTreeMap<SubChunkKey, SubChunk>,
    classifier: BlockClassifier,
    assets: &RuntimeAssets,
    scratch: &mut MeshScratch,
) -> ChunkMesh {
    let mut neighbours = MeshNeighbourhood::new(section);
    for dx in -1..=1_i8 {
        for dy in -1..=1_i8 {
            for dz in -1..=1_i8 {
                let neighbour = SubChunkKey::new(
                    key.dimension,
                    key.x + i32::from(dx),
                    key.y + i32::from(dy),
                    key.z + i32::from(dz),
                );
                if neighbour != key
                    && let Some(section) = sections.get(&neighbour)
                {
                    neighbours.insert([dx, dy, dz], section);
                }
            }
        }
    }
    meshing::mesh_sub_chunk_in_neighbourhood_with_scratch(
        &classifier,
        assets,
        NetworkIdMode::Sequential,
        &neighbours,
        &meshing::FullBrightLightSampler,
        meshing::MeshOptions::default(),
        scratch,
    )
}

fn spawn_camera(mut commands: Commands, playback: Res<Playback>) {
    let pose = playback.clip.pose_at(Duration::ZERO);
    commands.spawn((
        Camera3d {
            depth_texture_usages: (TextureUsages::RENDER_ATTACHMENT
                | TextureUsages::TEXTURE_BINDING)
                .into(),
            ..default()
        },
        Projection::Perspective(PerspectiveProjection {
            fov: pose.fov,
            near: render_api::CAMERA_NEAR_PLANE_BLOCKS,
            ..default()
        }),
        Msaa::Off,
        Tonemapping::Linear,
        ReplayCamera,
        Transform::from_translation(pose.position).with_rotation(pose.rotation),
    ));
}

fn upload_terrain(
    mut upload: ResMut<TerrainUpload>,
    mut queue: ResMut<ChunkRenderQueue>,
    camera: Single<&Transform, With<ReplayCamera>>,
) {
    if upload.complete {
        return;
    }
    for _ in 0..MESHES_PER_FRAME {
        let (key, mesh) = match upload.pending.take() {
            Some(mesh) => mesh,
            None => match upload.meshes.try_recv() {
                Ok(mesh) => mesh,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    upload.complete = true;
                    break;
                }
            },
        };
        let priority = ChunkUploadPriority::from_camera(key, camera.translation);
        if let Err(mesh) = queue.try_insert(key, mesh, priority) {
            upload.pending = Some((key, mesh));
            break;
        }
    }
}

impl Playback {
    fn seek(&mut self, at: Duration) {
        self.at = at.min(self.clip.duration());
    }

    fn path_pose(&self) -> Pose {
        let before = self.path.range(..=self.at).next_back();
        let after = self.path.range(self.at..).next();
        match (before, after) {
            (Some((start, from)), Some((end, to))) if end > start => {
                let alpha = (self.at - *start).as_secs_f32() / (*end - *start).as_secs_f32();
                from.interpolate(*to, alpha * alpha * (3.0 - 2.0 * alpha))
            }
            (Some((_, pose)), _) | (_, Some((_, pose))) => *pose,
            _ => self.clip.pose_at(self.at),
        }
    }

    fn apply_camera(&self, camera: &mut Transform, projection: &mut Mut<Projection>) {
        match self.camera {
            CameraSource::Recorded => self.clip.pose_at(self.at).apply(camera, projection),
            CameraSource::Keyframes => self.path_pose().apply(camera, projection),
            CameraSource::Free => {}
        }
    }
}

fn update_playback(
    mut playback: ResMut<Playback>,
    camera: Single<(&mut Transform, &mut Projection), With<ReplayCamera>>,
    input: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    time: Res<Time<Real>>,
) {
    let (mut camera, mut projection) = camera.into_inner();
    if playback.exporting {
        playback.apply_camera(&mut camera, &mut projection);
        return;
    }
    if input.just_pressed(KeyCode::Space) {
        if playback.at == playback.clip.duration() {
            playback.seek(Duration::ZERO);
        }
        playback.playing = !playback.playing;
    }
    let at = playback.at;
    if input.just_pressed(KeyCode::ArrowLeft) {
        let mut previous = at.saturating_sub(SEEK_STEP);
        if !playback.playing
            && let Some((&key, _)) = playback.path.range(previous..at).next_back()
        {
            previous = key;
        }
        playback.seek(previous);
    }
    if input.just_pressed(KeyCode::ArrowRight) {
        let mut next = at + SEEK_STEP;
        if !playback.playing
            && let Some((&key, _)) = playback
                .path
                .range((
                    std::ops::Bound::Excluded(at),
                    std::ops::Bound::Included(next),
                ))
                .next()
        {
            next = key;
        }
        playback.seek(next);
    }
    if input.just_pressed(KeyCode::Home) {
        playback.seek(Duration::ZERO);
    }
    if input.just_pressed(KeyCode::End) {
        let end = playback.clip.duration();
        playback.seek(end);
    }
    if input.just_pressed(KeyCode::BracketLeft) {
        playback.speed = playback.speed.saturating_sub(1);
    }
    if input.just_pressed(KeyCode::BracketRight) {
        playback.speed = (playback.speed + 1).min(SPEEDS.len() - 1);
    }
    if input.just_pressed(KeyCode::KeyF) {
        playback.camera = if playback.camera == CameraSource::Free {
            CameraSource::Recorded
        } else {
            CameraSource::Free
        };
    }
    if input.just_pressed(KeyCode::KeyP) {
        playback.camera = if playback.camera == CameraSource::Keyframes {
            CameraSource::Recorded
        } else {
            CameraSource::Keyframes
        };
    }
    if input.just_pressed(KeyCode::KeyT) {
        playback.sky_ticks = (playback.sky_ticks + world::TICKS_PER_DAY / 8) % world::TICKS_PER_DAY;
    }
    if input.just_pressed(KeyCode::KeyR) {
        playback.weather = if playback.weather[0] > 0.0 {
            [0.0; 2]
        } else {
            [1.0, 0.0]
        };
    }

    if playback.playing {
        let step = time.delta().mul_f32(SPEEDS[playback.speed]);
        let next = playback.at + step;
        playback.seek(next);
        if playback.at == playback.clip.duration() {
            playback.playing = false;
        }
    }
    let at = playback.at;
    if input.just_pressed(KeyCode::Delete) {
        playback.path.remove(&at);
    }
    playback.apply_camera(&mut camera, &mut projection);
    if playback.camera == CameraSource::Free {
        move_camera(&mut camera, &input, &mouse, &motion, time.delta_secs());
    }
    if let Projection::Perspective(perspective) = &*projection
        && input.just_pressed(KeyCode::KeyK)
        && (playback.path.len() < KEYFRAME_LIMIT || playback.path.contains_key(&at))
    {
        playback.path.insert(
            at,
            Pose {
                position: camera.translation,
                rotation: camera.rotation,
                fov: perspective.fov,
            },
        );
    }
}

fn update_sky(
    playback: Res<Playback>,
    camera: Single<&Transform, With<ReplayCamera>>,
    textures: Res<AtmosphereTextureAssets>,
    mut view: ResMut<AtmosphereViewInputs>,
    mut atmosphere: ResMut<AtmosphereFrame>,
    mut lighting: ResMut<WorldLighting>,
) {
    let rain = playback.weather[0];
    view.set_if_neq(AtmosphereViewInputs {
        forward: camera.forward().to_array(),
        fog_weather_level: rain,
        current_rain_level: rain,
    });
    let (biomes, fogs) = textures
        .runtime()
        .map(|assets| (assets.biome_profiles(), assets.fog_profiles()))
        .unwrap_or_default();
    let (sky, _) = derive_profiled_atmosphere_frame(
        WorldClock::default().with_visual_time(playback.sky_ticks),
        WeatherState::default().with_visual_weather(playback.weather),
        0.0,
        CameraMedium::Air,
        &EnvironmentContext {
            render_distance_blocks: Some(SKY_DISTANCE_BLOCKS),
            ..default()
        },
        biomes,
        fogs,
        textures.identity(),
        None,
        rain,
    );
    let sky = sky.with_camera_environment(*view);
    lighting.set_if_neq(WorldLighting(render_model::LightmapInputs {
        ambient_adjustment: true,
        brightness: playback.brightness,
        sky_darken: render_model::lightmap_sky_darken(
            sky.celestial_angle(),
            sky.rain_level(),
            sky.thunder_level(),
        ),
        ..default()
    }));
    atmosphere.set_if_neq(sky);
}

fn move_camera(
    camera: &mut Transform,
    input: &ButtonInput<KeyCode>,
    mouse: &ButtonInput<MouseButton>,
    motion: &AccumulatedMouseMotion,
    delta: f32,
) {
    if mouse.pressed(MouseButton::Right) && motion.delta.is_finite() && motion.delta != Vec2::ZERO {
        let (yaw, pitch, _) = camera.rotation.to_euler(EulerRot::YXZ);
        let limit = client_presentation::camera::PITCH_LIMIT;
        camera.rotation = Quat::from_euler(
            EulerRot::YXZ,
            yaw - motion.delta.x * 0.003,
            (pitch - motion.delta.y * 0.003).clamp(-limit, limit),
            0.0,
        );
    }
    let axis = |positive, negative| {
        f32::from(u8::from(input.pressed(positive))) - f32::from(u8::from(input.pressed(negative)))
    };
    let movement = camera.forward() * axis(KeyCode::KeyW, KeyCode::KeyS)
        + camera.right() * axis(KeyCode::KeyD, KeyCode::KeyA)
        + Vec3::Y * axis(KeyCode::KeyE, KeyCode::KeyQ);
    camera.translation += movement.normalize_or_zero() * CAMERA_SPEED * delta.min(0.1);
}

fn update_shader(
    mut commands: Commands,
    input: Res<ButtonInput<KeyCode>>,
    camera: Single<(Entity, Has<ShaderPackRendering>), With<ReplayCamera>>,
    sky: Res<AtmosphereFrame>,
    shader: (
        Option<Res<ShaderPackStatus>>,
        Option<ResMut<ShaderPackFrameInputs>>,
    ),
    mut playback: ResMut<Playback>,
) {
    let (Some(status), Some(mut uniforms)) = shader else {
        return;
    };
    if !playback.exporting && input.just_pressed(KeyCode::KeyG) {
        playback.shader_disabled = !playback.shader_disabled;
    }
    let (entity, showing) = *camera;
    let show = status.is_ready() && !playback.shader_disabled;
    if show != showing {
        if show {
            commands.entity(entity).insert(ShaderPackRendering);
        } else {
            commands.entity(entity).remove::<ShaderPackRendering>();
        }
    }
    uniforms.set_if_neq(ShaderPackFrameInputs {
        world_time: playback.sky_ticks as i32,
        celestial_angle: sky.celestial_angle(),
        rain_strength: sky.rain_level(),
        thunder_strength: sky.thunder_level(),
        frame_time_counter: Some(playback.at.as_secs_f32()),
        ..default()
    });
}

fn window_status(playback: Res<Playback>, mut window: Single<&mut Window, With<PrimaryWindow>>) {
    if !playback.is_changed() {
        return;
    }
    let mode = match playback.camera {
        CameraSource::Recorded => "Recorded camera",
        CameraSource::Free => "Free camera",
        CameraSource::Keyframes => "Camera path",
    };
    let playing = if playback.playing {
        "Playing"
    } else {
        "Paused"
    };
    let mut title = format!(
        "{} Replay | {playing} {:.1}/{:.1}s | {}× | {mode} | {} keys",
        launcher::PRODUCT_NAME,
        playback.at.as_secs_f32(),
        playback.clip.duration().as_secs_f32(),
        SPEEDS[playback.speed],
        playback.path.len(),
    );
    if let Some(status) = &playback.export_status {
        title.push_str(" | ");
        title.push_str(status);
    }
    if window.title != title {
        window.title = title;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    pub(super) fn playback() -> Playback {
        let pose = Pose {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            fov: PerspectiveProjection::default().fov,
        };
        let middle = Duration::from_millis(537);
        Playback {
            clip: Clip {
                carrier: [0; 32],
                sky_ticks: 0,
                weather: [0.0; 2],
                samples: [Duration::ZERO, SEEK_STEP]
                    .map(|at| super::super::Sample { at, pose })
                    .into(),
                sections: default(),
            },
            at: middle,
            playing: false,
            speed: 2,
            camera: CameraSource::Free,
            path: default(),
            sky_ticks: 0,
            weather: [0.0; 2],
            brightness: 0.5,
            shader_disabled: false,
            exporting: false,
            export_status: None,
        }
    }

    #[test]
    fn paused_seeking_reaches_fractional_keys_from_either_direction_for_deletion() {
        let mut world = bevy::prelude::World::new();
        world.spawn((ReplayCamera, Transform::default(), Projection::default()));
        world.init_resource::<ButtonInput<MouseButton>>();
        world.init_resource::<AccumulatedMouseMotion>();
        world.init_resource::<Time<Real>>();
        let playback = playback();
        let middle = playback.at;
        world.insert_resource(playback);
        for key in [
            KeyCode::KeyK,
            KeyCode::Home,
            KeyCode::ArrowRight,
            KeyCode::End,
            KeyCode::ArrowLeft,
            KeyCode::Delete,
        ] {
            let mut input = ButtonInput::default();
            input.press(key);
            world.insert_resource(input);
            world.run_system_once(update_playback).unwrap();
            if matches!(key, KeyCode::ArrowLeft | KeyCode::ArrowRight) {
                assert_eq!(world.resource::<Playback>().at, middle);
            }
        }
        assert!(world.resource::<Playback>().path.is_empty());
    }

    #[test]
    fn recorded_and_keyframed_views_use_their_field_of_view_and_free_flight_keeps_it() {
        let mut world = bevy::prelude::World::new();
        let camera = world
            .spawn((ReplayCamera, Transform::default(), Projection::default()))
            .id();
        world.init_resource::<ButtonInput<KeyCode>>();
        world.init_resource::<ButtonInput<MouseButton>>();
        world.init_resource::<AccumulatedMouseMotion>();
        world.init_resource::<Time<Real>>();
        let mut playback = playback();
        playback.clip.samples[0].pose.fov = 1.2;
        playback.clip.samples[1].pose.fov = 2.0;
        let keyframe = Pose {
            fov: 0.4,
            ..playback.clip.samples[0].pose
        };
        playback.path.insert(Duration::ZERO, keyframe);
        world.insert_resource(playback);
        for (source, at, fov) in [
            (CameraSource::Recorded, SEEK_STEP / 2, 1.6),
            (CameraSource::Free, Duration::ZERO, 1.6),
            (CameraSource::Recorded, SEEK_STEP, 2.0),
            (CameraSource::Keyframes, SEEK_STEP, 0.4),
        ] {
            let mut playback = world.resource_mut::<Playback>();
            playback.camera = source;
            playback.at = at;
            world.run_system_once(update_playback).unwrap();
            let Some(Projection::Perspective(shown)) = world.get::<Projection>(camera) else {
                panic!("the replay camera is a perspective camera");
            };
            assert!((shown.fov - fov).abs() < 1e-5, "{} is not {fov}", shown.fov);
        }
    }

    fn sky_world() -> bevy::prelude::World {
        use assets::{FogDistance, FogDistanceMode, FogMedium};
        let fog = |medium, start: f32, end: f32, rgb8| FogDistance {
            medium,
            mode: FogDistanceMode::RenderRelative,
            start_bits: start.to_bits(),
            end_bits: end.to_bits(),
            rgb8,
            transition: None,
        };
        let carrier = assets::RuntimeAtmosphereAssets::decode(
            &assets::carriers::startup::test_carriers::synthetic_atmosphere_blob(),
        )
        .unwrap()
        .with_resource_pack_overrides(
            &[],
            &[assets::BiomeVisualProfile {
                biome_identifier: "minecraft:plains".into(),
                fog_identifier: "minecraft:fog_default".into(),
                atmosphere_identifier: "minecraft:default_atmospherics".into(),
                lighting_identifier: "minecraft:default_lighting".into(),
                sky_rgb8: None,
            }],
            &[assets::FogProfile {
                identifier: "minecraft:fog_default".into(),
                distances: [
                    fog(FogMedium::Air, 0.92, 1.0, 0xAB_D2_FF),
                    fog(FogMedium::Weather, 0.23, 0.7, 0x66_66_66),
                ]
                .into(),
            }],
        )
        .unwrap();
        let mut world = bevy::prelude::World::new();
        world.spawn((ReplayCamera, Transform::default()));
        world.insert_resource(AtmosphereTextureAssets::new(Arc::new(carrier), [1; 32]));
        world.init_resource::<AtmosphereViewInputs>();
        world.init_resource::<AtmosphereFrame>();
        world.init_resource::<WorldLighting>();
        let mut playback = playback();
        playback.sky_ticks = world::TICKS_PER_DAY / 4;
        world.insert_resource(playback);
        world
    }

    #[test]
    fn the_players_brightness_setting_lights_the_replay() {
        let mut world = sky_world();
        let lit = |world: &mut bevy::prelude::World, brightness| {
            world.resource_mut::<Playback>().brightness = brightness;
            world.run_system_once(update_sky).unwrap();
            world.resource::<WorldLighting>().0.colour(0.0, 0.5)[0]
        };
        let dark = lit(&mut world, 0.0);
        assert!(lit(&mut world, 1.0) > dark * 1.2);
    }

    #[test]
    fn rain_greys_the_daytime_horizon_and_pulls_the_fog_closer() {
        let mut world = sky_world();
        world.run_system_once(update_sky).unwrap();
        let clear = *world.resource::<AtmosphereFrame>();
        world.resource_mut::<Playback>().weather = [1.0, 0.0];
        world.run_system_once(update_sky).unwrap();
        let rain = *world.resource::<AtmosphereFrame>();

        let blueness = |[red, _, blue]: [f32; 3]| blue - red;
        for (clear, rain) in [
            (clear.sky_zenith(), rain.sky_zenith()),
            (clear.sky_horizon(), rain.sky_horizon()),
            (clear.fog_color(), rain.fog_color()),
        ] {
            assert!(blueness(clear) > 0.1, "{clear:?}");
            assert!(blueness(rain).abs() < 0.01, "{rain:?}");
        }
        assert!(rain.fog_start() < clear.fog_start() * 0.5);
        assert!(rain.fog_end() < clear.fog_end());
    }

    #[test]
    fn animated_blocks_follow_the_timeline_instead_of_render_time() {
        let mut app = App::new();
        app.add_plugins(render::ChunkRenderPlugin::default())
            .insert_resource(playback())
            .insert_resource(TerrainUpload {
                pending: None,
                meshes: crossbeam_channel::never(),
                complete: true,
            })
            .init_resource::<WorldLighting>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .init_resource::<Time<Real>>()
            .init_resource::<Time>();
        add_systems(&mut app);
        for at in [Duration::ZERO, Duration::from_millis(250), SEEK_STEP] {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_secs(7));
            app.world_mut().resource_mut::<Playback>().at = at;
            app.update();
            assert_eq!(
                *app.world().resource::<ChunkAnimationClock>(),
                ChunkAnimationClock::from_elapsed_seconds(at.as_secs_f64())
            );
        }
    }
}

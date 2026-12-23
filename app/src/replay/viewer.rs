use super::{Pose, clip::Clip};
use anyhow::{Context, Result, ensure};
use assets::{NetworkIdMode, RuntimeAssets, RuntimeEntityAssets};
use bevy::{
    core_pipeline::tonemapping::Tonemapping,
    prelude::{
        App, ButtonInput, Camera3d, Commands, Component, DetectChanges, DetectChangesMut, Entity,
        EulerRot, Has, IntoScheduleConfigs, KeyCode, Msaa, Mut, PerspectiveProjection, PostUpdate,
        Projection, Quat, Res, ResMut, Resource, Single, Startup, Time, Transform, Update, Vec2,
        Vec3, Window, With, default,
    },
    render::render_resource::TextureUsages,
    time::Real,
    window::PrimaryWindow,
};
use client_presentation::{
    camera::FlyCamera,
    environment::{
        EnvironmentContext, WeatherState, WorldClock, atmosphere::derive_profiled_atmosphere_frame,
    },
};
use client_ui::ui_runtime::presentation::standalone::StandalonePainter;
use launcher::{
    menu::settings_options::SettingsOptions,
    replays::{Camera, Editor, EditorAction, Panel, VideoFormat},
};
use meshing::{BlockClassifier, CameraMedium, ChunkMesh, MeshScratch};
use render_scene::{
    AtmosphereFrame, AtmosphereTextureAssets, AtmosphereViewInputs, ChunkAnimationClock,
    ChunkRenderApplySet, ChunkRenderQueue, ChunkUploadPriority, WorldLighting,
    shaderpack::{ShaderPackFrameInputs, ShaderPackRendering, ShaderPackStatus},
};
use std::{collections::BTreeMap, ops::Bound, sync::Arc, time::Duration};
use world::{MeshNeighbourhood, SubChunk, SubChunkKey};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod export;
mod overlay;
mod players;

const KEYFRAME_LIMIT: usize = 128;
const SEEK_STEP: Duration = Duration::from_secs(1);
const CAMERA_SPEED: f32 = 12.0;
const MESHES_PER_FRAME: usize = 8;
const LOOK_RADIANS_PER_PIXEL: f32 = 0.003;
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
    camera: Camera,
    path: BTreeMap<Duration, Pose>,
    sky_ticks: u32,
    weather: [f32; 2],
    brightness: f32,
    shader_disabled: bool,
    panel: Option<Panel>,
    interface_hidden: bool,
    export_request: Option<VideoFormat>,
    exporting: bool,
    message: Option<String>,
}

pub(crate) fn install(
    app: &mut App,
    path: &std::path::Path,
    (assets, entities): (Arc<RuntimeAssets>, Arc<RuntimeEntityAssets>),
    video_directory: std::path::PathBuf,
    export_request: Option<VideoFormat>,
    settings: Arc<SettingsOptions>,
    painter: StandalonePainter,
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
    let default_skin =
        client_shell::player_skin::LocalPlayerSkin::generated_default("").standard_skin();
    let players = players::ReplayPlayers::new(&clip, Arc::clone(&assets), entities, default_skin)?;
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
        camera: Camera::Recorded,
        path: BTreeMap::new(),
        sky_ticks: clip.sky_ticks,
        weather: clip.weather,
        brightness: settings.user_settings().video.brightness,
        shader_disabled: false,
        panel: None,
        interface_hidden: false,
        export_request,
        exporting: false,
        message: None,
        clip,
    });
    add_systems(app);
    players::install(app, players);
    app.insert_resource(overlay::Overlay::new(painter, settings))
        .add_systems(
            Update,
            (
                overlay::input.before(update_playback),
                overlay::paint.after(window_status),
            ),
        );
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    export::install(app, video_directory, export_request.is_some());
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = video_directory;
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
        FlyCamera::default(),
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
            Camera::Recorded => self.clip.pose_at(self.at).apply(camera, projection),
            Camera::Path => self.path_pose().apply(camera, projection),
            Camera::Free => {}
        }
    }

    /// Whether a video export owns playback and the camera.
    fn busy(&self) -> bool {
        self.exporting || self.export_request.is_some()
    }

    /// Applies one control, however it was pressed; a new keyframe takes `view`.
    fn act(&mut self, action: EditorAction, view: Pose) {
        if self.busy() {
            return;
        }
        self.message = None;
        match action {
            EditorAction::TogglePlay => {
                if self.at == self.clip.duration() {
                    self.seek(Duration::ZERO);
                }
                self.playing = !self.playing;
            }
            EditorAction::JumpToStart => self.seek(Duration::ZERO),
            EditorAction::JumpToEnd => self.seek(self.clip.duration()),
            EditorAction::Slower => self.speed = self.speed.saturating_sub(1),
            EditorAction::Faster => self.speed = (self.speed + 1).min(SPEEDS.len() - 1),
            EditorAction::Camera(camera) => self.camera = camera,
            EditorAction::ToggleKeyframe => {
                if self.path.remove(&self.at).is_none() {
                    self.add_keyframe(view);
                }
            }
            EditorAction::Panel(panel) => {
                self.panel = (self.panel != Some(panel)).then_some(panel);
            }
            EditorAction::Rain(raining) => {
                self.weather = [f32::from(u8::from(raining)), 0.0];
            }
            EditorAction::ToggleShader => self.shader_disabled = !self.shader_disabled,
            EditorAction::Export(format) => {
                self.panel = None;
                self.export_request = Some(format);
            }
            EditorAction::ToggleInterface => self.interface_hidden = !self.interface_hidden,
            EditorAction::Drag(_) | EditorAction::Close => {}
        }
    }

    /// Adds or replaces the keyframe at the playhead.
    fn add_keyframe(&mut self, view: Pose) {
        if self.path.len() >= KEYFRAME_LIMIT && !self.path.contains_key(&self.at) {
            self.message = Some(format!("A camera path holds up to {KEYFRAME_LIMIT} keys."));
            return;
        }
        self.path.insert(self.at, view);
    }

    /// Steps the playhead, stopping on a keyframe it would pass while paused.
    fn step(&mut self, forward: bool) {
        let at = self.at;
        let target = if forward {
            at + SEEK_STEP
        } else {
            at.saturating_sub(SEEK_STEP)
        };
        let key = if self.playing {
            None
        } else if forward {
            self.path
                .range((Bound::Excluded(at), Bound::Included(target)))
                .next()
        } else {
            self.path.range(target..at).next_back()
        };
        self.seek(key.map_or(target, |(&key, _)| key));
    }

    fn editor(&self, shader: Option<&ShaderPackStatus>) -> Editor {
        Editor {
            at: self.at,
            length: self.clip.duration(),
            playing: self.playing,
            speed: SPEEDS[self.speed],
            camera: self.camera,
            keyframes: self.path.keys().copied().collect(),
            time_of_day: self.sky_ticks as f32 / world::TICKS_PER_DAY as f32,
            raining: self.weather[0] > 0.0,
            shader: shader.map(|_| !self.shader_disabled),
            can_export: cfg!(any(
                target_os = "linux",
                target_os = "macos",
                target_os = "windows"
            )),
            exporting: self.busy(),
            panel: self.panel,
            message: self.message.clone().or_else(|| {
                (self.camera == Camera::Path && self.path.is_empty())
                    .then(|| "Add keys from the free camera to build a path.".to_owned())
            }),
        }
    }
}

/// The controls' keyboard shortcuts.
fn shortcuts(playback: &Playback, input: &ButtonInput<KeyCode>) -> Vec<EditorAction> {
    let camera = |camera| {
        EditorAction::Camera(if playback.camera == camera {
            Camera::Recorded
        } else {
            camera
        })
    };
    let video = if input.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
        VideoFormat::Portrait
    } else {
        VideoFormat::Landscape
    };
    [
        (KeyCode::Space, EditorAction::TogglePlay),
        (KeyCode::Home, EditorAction::JumpToStart),
        (KeyCode::End, EditorAction::JumpToEnd),
        (KeyCode::BracketLeft, EditorAction::Slower),
        (KeyCode::BracketRight, EditorAction::Faster),
        (KeyCode::KeyF, camera(Camera::Free)),
        (KeyCode::KeyP, camera(Camera::Path)),
        (
            KeyCode::KeyR,
            EditorAction::Rain(playback.weather[0] == 0.0),
        ),
        (KeyCode::KeyG, EditorAction::ToggleShader),
        (KeyCode::KeyH, EditorAction::ToggleInterface),
        (KeyCode::KeyV, EditorAction::Export(video)),
    ]
    .into_iter()
    .filter(|(key, _)| input.just_pressed(*key))
    .map(|(_, action)| action)
    .collect()
}

fn update_playback(
    mut playback: ResMut<Playback>,
    camera: Single<(&mut Transform, &mut Projection), With<ReplayCamera>>,
    input: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
) {
    let (mut camera, mut projection) = camera.into_inner();
    if !playback.busy() {
        for action in shortcuts(&playback, &input) {
            playback.act(action, Pose::of(&camera, &projection));
        }
    }
    if playback.busy() {
        playback.apply_camera(&mut camera, &mut projection);
        return;
    }
    if input.just_pressed(KeyCode::ArrowLeft) {
        playback.step(false);
    }
    if input.just_pressed(KeyCode::ArrowRight) {
        playback.step(true);
    }
    if input.just_pressed(KeyCode::KeyT) {
        playback.sky_ticks = (playback.sky_ticks + world::TICKS_PER_DAY / 8) % world::TICKS_PER_DAY;
    }
    if input.just_pressed(KeyCode::Escape) {
        if playback.interface_hidden {
            playback.interface_hidden = false;
        } else if playback.panel.is_some() {
            playback.panel = None;
        }
    }
    if playback.playing {
        let step = time.delta().mul_f32(SPEEDS[playback.speed]);
        let next = playback.at + step;
        playback.seek(next);
        if playback.at == playback.clip.duration() {
            playback.playing = false;
        }
    }
    if input.just_pressed(KeyCode::Delete) {
        let at = playback.at;
        playback.path.remove(&at);
    }
    playback.apply_camera(&mut camera, &mut projection);
    if playback.camera == Camera::Free {
        fly(&mut camera, &input, time.delta_secs());
    }
    if input.just_pressed(KeyCode::KeyK) {
        playback.add_keyframe(Pose::of(&camera, &projection));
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

/// Turns the camera by a drag across the scene, in logical pixels.
fn look(camera: &mut Transform, drag: Vec2) {
    let (yaw, pitch, _) = camera.rotation.to_euler(EulerRot::YXZ);
    let limit = client_presentation::camera::PITCH_LIMIT;
    let turn = drag * LOOK_RADIANS_PER_PIXEL;
    camera.rotation = Quat::from_euler(
        EulerRot::YXZ,
        yaw - turn.x,
        (pitch - turn.y).clamp(-limit, limit),
        0.0,
    );
}

fn fly(camera: &mut Transform, input: &ButtonInput<KeyCode>, delta: f32) {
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
    camera: Single<(Entity, Has<ShaderPackRendering>), With<ReplayCamera>>,
    sky: Res<AtmosphereFrame>,
    shader: (
        Option<Res<ShaderPackStatus>>,
        Option<ResMut<ShaderPackFrameInputs>>,
    ),
    playback: Res<Playback>,
) {
    let (Some(status), Some(mut uniforms)) = shader else {
        return;
    };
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
    let mut title = format!("{} Replay", launcher::PRODUCT_NAME);
    if let Some(message) = &playback.message {
        title.push_str(" | ");
        title.push_str(message);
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
                    .map(|at| super::super::Sample {
                        at,
                        pose,
                        eyes: None,
                        players: Vec::new(),
                    })
                    .into(),
                sections: default(),
            },
            at: middle,
            playing: false,
            speed: 2,
            camera: Camera::Free,
            path: default(),
            sky_ticks: 0,
            weather: [0.0; 2],
            brightness: 0.5,
            shader_disabled: false,
            panel: None,
            interface_hidden: false,
            export_request: None,
            exporting: false,
            message: None,
        }
    }

    #[test]
    fn paused_seeking_reaches_fractional_keys_from_either_direction_for_deletion() {
        let mut world = bevy::prelude::World::new();
        world.spawn((ReplayCamera, Transform::default(), Projection::default()));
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
    fn keys_pressed_with_an_export_leave_its_path_and_camera_alone() {
        let mut world = bevy::prelude::World::new();
        let camera = world
            .spawn((ReplayCamera, Transform::default(), Projection::default()))
            .id();
        let mut time = Time::<Real>::default();
        time.advance_by(Duration::from_millis(50));
        world.insert_resource(time);
        let mut playback = playback();
        playback.add_keyframe(Pose::of(&Transform::default(), &Projection::default()));
        playback.camera = Camera::Free;
        world.insert_resource(playback);
        let mut input = ButtonInput::default();
        for key in [KeyCode::KeyV, KeyCode::Delete, KeyCode::KeyW] {
            input.press(key);
        }
        world.insert_resource(input);
        world.run_system_once(update_playback).unwrap();
        let playback = world.resource::<Playback>();
        assert_eq!(playback.export_request, Some(VideoFormat::Landscape));
        assert_eq!(playback.path.len(), 1);
        assert_eq!(
            *world.get::<Transform>(camera).unwrap(),
            Transform::default()
        );
    }

    #[test]
    fn controls_edit_playback_until_an_export_takes_it_over() {
        let mut playback = playback();
        let view = Pose::of(&Transform::from_xyz(1.0, 2.0, 3.0), &Projection::default());
        let at = playback.at;
        playback.act(EditorAction::ToggleKeyframe, view);
        assert_eq!(playback.path[&at].position, view.position);
        assert!(playback.editor(None).on_keyframe());
        playback.act(EditorAction::ToggleKeyframe, view);
        assert!(playback.path.is_empty());

        for action in [
            EditorAction::Camera(Camera::Recorded),
            EditorAction::Rain(true),
            EditorAction::Slower,
            EditorAction::Panel(Panel::Export),
        ] {
            playback.act(action, view);
        }
        let editor = playback.editor(None);
        assert_eq!(editor.camera, Camera::Recorded);
        assert_eq!(editor.speed, 0.5);
        assert_eq!(editor.panel, Some(Panel::Export));
        assert!(editor.raining);

        playback.act(EditorAction::Export(VideoFormat::Portrait), view);
        playback.act(EditorAction::TogglePlay, view);
        assert!(!playback.playing);
        assert!(playback.editor(None).exporting);
        assert_eq!(playback.export_request, Some(VideoFormat::Portrait));
    }

    #[test]
    fn a_camera_path_stops_growing_at_its_limit() {
        let mut playback = playback();
        let view = Pose::of(&Transform::IDENTITY, &Projection::default());
        for millis in 0..=KEYFRAME_LIMIT as u64 {
            playback.at = Duration::from_millis(millis);
            playback.add_keyframe(view);
        }
        assert_eq!(playback.path.len(), KEYFRAME_LIMIT);
        assert!(playback.message.is_some());
    }

    #[test]
    fn recorded_and_keyframed_views_use_their_field_of_view_and_free_flight_keeps_it() {
        let mut world = bevy::prelude::World::new();
        let camera = world
            .spawn((ReplayCamera, Transform::default(), Projection::default()))
            .id();
        world.init_resource::<ButtonInput<KeyCode>>();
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
            (Camera::Recorded, SEEK_STEP / 2, 1.6),
            (Camera::Free, Duration::ZERO, 1.6),
            (Camera::Recorded, SEEK_STEP, 2.0),
            (Camera::Path, SEEK_STEP, 0.4),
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

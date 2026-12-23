use super::{
    MAX_SECTIONS, Pose, RollingSamples, SECTION_RADIUS, Sample,
    clip::{Cells, Clip},
    library::ReplayLibrary,
    players::{Look, Moment, PlayerCapture, PlayerFrame, RECORDER, Recorder},
};
use crate::runtime::world::ClientWorld;
use anyhow::{Context, Result, ensure};
use assets::{NetworkIdMode, RuntimeAssets, skin_geometry::anonymous_skin_geometry};
use bevy::{
    ecs::system::SystemParam,
    input::{ButtonState, keyboard::KeyboardInput},
    prelude::{
        App, DetectChangesMut, IVec3, KeyCode, Last, Local, MessageReader, Projection, Query, Res,
        ResMut, Resource, Time, Transform, With,
    },
    time::Real,
};
use chunk_pipeline::WorldStream;
use client_presentation::{
    actor_publication::ActorFramePartialTick,
    camera::{FlyCamera, SpectatorCamera, perspective_ref},
    environment::{WeatherState, WorldClock, visual_world_time},
    local_player::LocalAvatarVisibilityCarrier,
    presentation::equipment::{LocalInputCache, local_input_cached},
};
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{FrameInputOwner, UiRuntimeResource},
};
use client_state::PlayerRuntime;
use client_ui::ui_runtime::{UiRuntime, scene_stack::Scene};
use launcher::menu::settings_options::SettingId;
use render_api::SkinGeometrySource;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    thread::JoinHandle,
    time::Duration,
};
use world::{SUB_CHUNK_SIDE, SubChunk, SubChunkKey};

#[derive(Resource)]
struct BackgroundRecording {
    directory: PathBuf,
    recent: RollingSamples,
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
        recent: RollingSamples::default(),
        save: None,
    })
    .init_resource::<SaveRequest>()
    .add_systems(Last, record);
}

fn record(
    mut background: ResMut<BackgroundRecording>,
    world: Res<ClientWorld>,
    cameras: Query<(&Transform, &Projection), With<FlyCamera>>,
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
    (owner, menu, mut live): (Res<FrameInputOwner>, Res<MenuRuntime>, LivePlayers),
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
        if !background.recent.samples.is_empty() {
            background.recent = RollingSamples::default();
        }
        return;
    }
    let Some(stream) = &world.stream else {
        background.recent = RollingSamples::default();
        return;
    };
    if world.dimension_transfer.active() || owner.0 == Scene::Loading {
        background.recent = RollingSamples::default();
        return;
    }
    let Ok((camera, projection)) = cameras.single() else {
        return;
    };
    let Some(perspective) = perspective_ref(projection) else {
        return;
    };
    let pose = Pose {
        position: camera.translation,
        rotation: camera.rotation,
        fov: perspective.fov,
    };
    if !pose.position.is_finite() || !pose.rotation.is_normalized() {
        return;
    }
    let at = time.elapsed();
    let due = background.recent.advance(stream.terrain_generation(), at);
    let saving = background.save.is_none()
        && (requested
            || matches!(owner.0, Scene::Gameplay | Scene::Hud | Scene::Crosshair) && pressed);
    if !due && !saving {
        return;
    }
    let (eyes, players) = live.sample(
        &mut background.recent.capture,
        stream,
        &ui.0,
        at,
        pose.position.into(),
    );
    let sample = Sample {
        at,
        pose,
        eyes,
        players,
    };
    if due {
        background.recent.samples.push_back(sample.clone());
    }
    if !saving {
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
                let section = terrain.sub_chunk(key);
                if section.is_some() || terrain.is_sub_chunk_loaded(key) {
                    sections.push((SubChunkKey::new(0, x, y, z), section));
                }
            }
        }
    }
    let directory = background.directory.clone();
    let snapshot = Snapshot {
        assets: Arc::clone(&world.runtime_assets),
        mode: stream.network_id_mode(),
        samples: background.recent.relative_samples(&sample, origin),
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

/// What the live client draws its players from.
#[derive(SystemParam)]
struct LivePlayers<'w, 's> {
    avatar: Option<Res<'w, LocalAvatarVisibilityCarrier>>,
    spectator: Option<Res<'w, SpectatorCamera>>,
    partial_tick: Option<Res<'w, ActorFramePartialTick>>,
    player: Option<Res<'w, PlayerRuntime>>,
    equipment: Local<'s, LocalInputCache>,
}

impl LivePlayers<'_, '_> {
    /// The players around the camera, and the one it looks through.
    fn sample(
        &mut self,
        capture: &mut PlayerCapture,
        stream: &WorldStream,
        ui: &UiRuntime,
        at: Duration,
        camera: [f32; 3],
    ) -> (Option<u32>, Vec<PlayerFrame>) {
        let avatar = self.avatar.as_ref().and_then(|avatar| avatar.snapshot());
        let player = self.player.as_deref().filter(|player| {
            player.facts.player_game_mode() != Some(protocol::PlayerGameMode::Spectator)
        });
        let equipment = player.map(|player| {
            local_input_cached(
                &mut self.equipment,
                player,
                stream,
                Some(ui),
                stream.local_player_runtime_id(),
            )
        });
        let players = capture.sample(&Moment {
            at,
            stream,
            partial_tick: self.partial_tick.as_ref().map_or(1.0, |tick| tick.0),
            camera,
            recorder: avatar
                .zip(equipment.as_deref())
                .map(|(avatar, equipment)| Recorder {
                    feet: avatar.feet().into(),
                    equipment,
                }),
        });
        let eyes = match self.spectator.as_ref().and_then(|watched| watched.target) {
            Some(watched) => capture.number(watched),
            None => avatar
                .is_some_and(|avatar| !avatar.visible())
                .then_some(RECORDER),
        };
        (eyes, players)
    }
}

struct Snapshot {
    assets: Arc<RuntimeAssets>,
    mode: NetworkIdMode,
    samples: Vec<Sample>,
    /// Every loaded section; one that is only air stores no blocks.
    sections: Vec<(SubChunkKey, Option<Arc<SubChunk>>)>,
    sky_ticks: u32,
    weather: [f32; 2],
}

impl Snapshot {
    fn into_clip(mut self) -> Result<Clip> {
        let carrier = self
            .assets
            .carrier_identity()
            .context("replays require the installed terrain carrier")?;
        let air = self
            .assets
            .air_network_id(NetworkIdMode::Sequential)
            .context("terrain carrier has no air block")?;
        ensure!(!self.sections.is_empty(), "nearby terrain is still loading");
        make_looks_portable(&mut self.samples, &self.assets, self.mode);
        let sections = self
            .sections
            .into_iter()
            .filter_map(|(key, section)| {
                let section = section?;
                let layers = section_layers(&section, |value| {
                    value
                        .and_then(|value| carrier_block(&self.assets, self.mode, value))
                        .unwrap_or(air)
                });
                Some((key, layers))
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

/// The number the terrain carrier gives a block of the recorded session.
fn carrier_block(assets: &RuntimeAssets, mode: NetworkIdMode, value: u32) -> Option<u32> {
    match mode {
        NetworkIdMode::Hashed => assets.sequential_id_for_hash(value),
        NetworkIdMode::Sequential => assets.is_known(mode, value).then_some(value),
    }
}

/// Keeps what draws the same outside the recorded session: vanilla items, blocks by their
/// carrier number, and skin models without their author's names.
fn make_looks_portable(samples: &mut [Sample], assets: &RuntimeAssets, mode: NetworkIdMode) {
    let registry = protocol::vanilla_item_registry();
    let vanilla: HashSet<&str> = registry
        .iter()
        .map(|entry| entry.identifier.as_ref())
        .collect();
    let mut models = HashMap::<*const SkinGeometrySource, Option<Arc<SkinGeometrySource>>>::new();
    let mut looks = HashMap::<*const Look, Arc<Look>>::new();
    for frame in samples.iter_mut().flat_map(|sample| &mut sample.players) {
        let portable = looks.entry(Arc::as_ptr(&frame.look)).or_insert_with(|| {
            let mut look = Look::clone(&frame.look);
            if let Some(model) = look
                .skin
                .as_mut()
                .map(|skin| &mut Arc::make_mut(skin).geometry)
            {
                *model = model.as_ref().and_then(|model| {
                    models
                        .entry(Arc::as_ptr(model))
                        .or_insert_with(|| anonymous_skin_geometry(model).map(Arc::new))
                        .clone()
                });
            }
            for slot in &mut look.equipment {
                *slot = slot
                    .take()
                    .filter(|item| vanilla.contains(item.identifier.as_ref()));
                if let Some(item) = slot {
                    item.block_runtime_id =
                        carrier_block(assets, mode, item.block_runtime_id as u32)
                            .filter(|_| item.block_runtime_id != 0)
                            .map_or(0, |block| block as i32);
                }
            }
            Arc::new(look)
        });
        frame.look = Arc::clone(portable);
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

    fn press<const N: usize>(app: &mut App, keys: [(KeyCode, Key); N]) {
        let window = app
            .world_mut()
            .query_filtered::<bevy::prelude::Entity, With<bevy::window::Window>>()
            .single(app.world())
            .unwrap();
        for (key_code, logical_key) in keys {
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
    }

    /// An original terrain carrier holding only air.
    fn air_carrier() -> RuntimeAssets {
        use assets::{BlockFlags, BlockVisual, ContributorRole};
        let diagnostic = RuntimeAssets::diagnostic();
        let compiled = assets::CompiledAssets {
            visuals: [BlockVisual::diagnostic(
                BlockFlags::AIR,
                ContributorRole::Air,
            )]
            .into(),
            light_properties: [assets::LightProperties::OPAQUE_DARK].into(),
            hashed: Box::new([]),
            materials: [assets::Material::unvaried()].into(),
            model_templates: Box::new([]),
            model_quads: Box::new([]),
            animations: Box::new([]),
            animation_frames: Box::new([]),
            texture_pages: diagnostic.texture_pages().into(),
            biomes: assets::CompiledBiomeAssets::diagnostic(),
            provenance: assets::BlobProvenance {
                source_manifest_sha256: [1; 32],
                block_registry_sha256: [2; 32],
                light_registry_sha256: [3; 32],
                biome_registry_sha256: [4; 32],
            },
        };
        RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap()
    }

    #[test]
    fn f10_saves_loaded_air_with_the_players_view_but_not_unloaded_terrain() {
        let mut app = crate::tests::gameplay_click::gameplay_app(false);
        let directory = tempfile::tempdir().unwrap();
        let fov = 1.9;
        app.init_resource::<WorldClock>()
            .init_resource::<WeatherState>();
        app.world_mut().spawn((
            FlyCamera::default(),
            Transform::default(),
            Projection::Perspective(bevy::prelude::PerspectiveProjection {
                fov,
                ..Default::default()
            }),
        ));
        app.world_mut().resource_mut::<ClientWorld>().runtime_assets = Arc::new(air_carrier());
        let mut menu = app.world_mut().resource_mut::<MenuRuntime>();
        menu.activate(launcher::menu::MenuAction::SettingsOption(
            SettingId::RecordReplays.index() as u16,
            1,
        ));
        super::super::install(&mut app, directory.path().to_owned(), PathBuf::new());
        app.update();
        let save = |app: &mut App| {
            press(app, [(KeyCode::F10, Key::F10)]);
            let mut background = app.world_mut().resource_mut::<BackgroundRecording>();
            background.save.take().unwrap().join().unwrap()
        };
        let error = save(&mut app).unwrap_err();
        assert!(error.to_string().contains("still loading"), "{error:#}");

        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream.as_mut().unwrap();
        stream
            .submit(1, crate::block_use::published_tests::empty_column(0, 0))
            .unwrap();
        test_time::eventually("air column decode", || {
            stream.poll([0.0; 3], 0);
            stream.committed_sequence() >= 1
        });
        let clip = Clip::open(&save(&mut app).unwrap()).unwrap();
        assert!(clip.sections.is_empty());
        assert_eq!(clip.pose_at(clip.duration()).fov, fov);
    }

    /// A vanilla chestplate whose trim names no vanilla material.
    fn trimmed_by(name: &str) -> protocol::NetworkItemStack {
        let trim = render_api::ItemTrim {
            material: name.into(),
            pattern: "sentry".into(),
        };
        let extra_data = protocol::apply_item_trim(&[], &trim).unwrap();
        protocol::NetworkItemStack {
            network_id: protocol::vanilla_item_registry()
                .iter()
                .find(|entry| *entry.identifier == *"minecraft:iron_chestplate")
                .unwrap()
                .network_id,
            count: 1,
            nbt_digest: <sha2::Sha256 as sha2::Digest>::digest(&extra_data).into(),
            extra_data,
            ..Default::default()
        }
    }

    /// A recording app over loaded air, with the local player looking out of its own eyes and one other player beside it.
    fn app_among_players(directory: &std::path::Path) -> App {
        let mut app = crate::tests::gameplay_click::gameplay_app(false);
        app.init_resource::<WorldClock>()
            .init_resource::<WeatherState>();
        app.world_mut().spawn((
            FlyCamera::default(),
            Transform::from_xyz(320.0, 71.6, 0.0),
            Projection::default(),
        ));
        app.world_mut().resource_mut::<MenuRuntime>().activate(
            launcher::menu::MenuAction::SettingsOption(SettingId::RecordReplays.index() as u16, 1),
        );
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        world.runtime_assets = Arc::new(air_carrier());
        let local_runtime_id = world.stream.as_ref().unwrap().local_player_runtime_id();
        let stream = world
            .stream
            .insert(WorldStream::new(protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: local_runtime_id,
                local_player_unique_id: 1,
                player_position: [320.0, 70.0, 0.0],
                world_spawn_position: [320, 70, 0],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            }));
        stream
            .submit(1, crate::block_use::published_tests::empty_column(20, 0))
            .unwrap();
        test_time::eventually("air column decode", || {
            stream.poll([320.0, 70.0, 0.0], 0);
            stream.committed_sequence() >= 1
        });
        stream.sync_local_player_pose(&client_world::LocalPlayerFeed {
            username: "RecorderName".into(),
            position: [320.0, 70.0, 0.0],
            ..crate::tests::player_animation::local_feed(None)
        });
        stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: protocol::vanilla_item_registry(),
        });
        for (sequence, event) in [
            (
                2,
                protocol::ActorEvent::PlayerList(protocol::PlayerListUpdateEvent {
                    entries: Arc::from([protocol::PlayerListEntry::Add {
                        uuid: *b"OtherPlayersUuid",
                        unique_id: -9,
                        username: "OtherName".into(),
                        verified: true,
                        xuid: "2535400000000000".into(),
                        skin: protocol::PlayerSkin::Standard(render_api::StandardSkin {
                            width: 64,
                            height: 64,
                            rgba8: vec![77; 64 * 64 * 4].into(),
                            cape: None,
                            geometry: Some(Arc::new(SkinGeometrySource {
                                resource_patch:
                                    r#"{"geometry":{"default":"geometry.OtherName.model"}}"#.into(),
                                geometry_data: r#"{"geometry.OtherName.model":{"bones":[
                                    {"name":"body","cubes":[{"name":"OtherName"}]},
                                    {"name":"OtherNameWings","parent":"body"}
                                ]}}"#
                                    .into(),
                                animations: Arc::from([]),
                            })),
                        }),
                    }]),
                }),
            ),
            (
                3,
                protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                    dimension: 0,
                    unique_id: -9,
                    runtime_id: 9,
                    kind: protocol::ActorKind::Player {
                        uuid: *b"OtherPlayersUuid",
                        username: "OtherName".into(),
                    },
                    position: [323.0, 70.0, 0.0],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 90.0,
                    head_yaw: 90.0,
                    body_yaw: 90.0,
                    held_item: trimmed_by("OtherName"),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                }),
            ),
        ] {
            stream
                .submit(sequence, protocol::WorldEvent::Actor(event))
                .unwrap();
        }
        look_from(&mut app, semantic_input::PerspectiveMode::FirstPerson);
        super::super::install(&mut app, directory.to_owned(), PathBuf::new());
        app
    }

    fn look_from(app: &mut App, perspective: semantic_input::PerspectiveMode) {
        let feet = bevy::prelude::Vec3::new(320.0, 70.0, 0.0);
        let mut avatar = client_presentation::local_player::LocalAvatarPresentation::default();
        avatar.begin_session(simulation_clock::identity::SessionGeneration::new(1), 42);
        let mut carrier = LocalAvatarVisibilityCarrier::default();
        avatar.publish_view_visibility(
            perspective,
            feet + bevy::prelude::Vec3::Y * 1.6,
            feet,
            bevy::prelude::Quat::IDENTITY,
            &mut carrier,
        );
        app.insert_resource(carrier);
    }

    #[test]
    fn a_saved_clip_shows_the_recorder_and_the_players_around_it_without_naming_them() {
        let directory = tempfile::tempdir().unwrap();
        let mut app = app_among_players(directory.path());
        let step = Duration::from_millis(50);
        let advance = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(step);
        };
        app.update();
        advance(&mut app);
        look_from(&mut app, semantic_input::PerspectiveMode::ThirdPersonBack);
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream.as_mut().unwrap();
        stream
            .submit(
                4,
                protocol::WorldEvent::MovePlayer(protocol::MovePlayerEvent {
                    runtime_id: 9,
                    position: [326.0, 70.0 + protocol::PLAYER_NETWORK_OFFSET, 0.0],
                    pitch: 0.0,
                    yaw: 90.0,
                    head_yaw: 90.0,
                    mode: protocol::MovePlayerMode::Teleport,
                    on_ground: true,
                    teleported: true,
                    source_tick: 1,
                    riding_runtime_id: 0,
                    teleport_cause: None,
                }),
            )
            .unwrap();
        stream.advance_actor_interpolation_frame(1);
        app.update();
        advance(&mut app);
        press(&mut app, [(KeyCode::F10, Key::F10)]);
        let save = app
            .world_mut()
            .resource_mut::<BackgroundRecording>()
            .save
            .take();
        let path = save.unwrap().join().unwrap().unwrap();

        let clip = Clip::open(&path).unwrap();
        assert_eq!(clip.duration(), step * 2);
        assert_eq!(clip.eyes_at(Duration::ZERO), Some(RECORDER));
        assert_eq!(clip.eyes_at(step), None);
        let x = |player, at| clip.player_at(player, at).unwrap().1.position[0];
        assert_eq!(x(RECORDER, Duration::ZERO), 0.0);
        let other = clip.samples[0]
            .players
            .iter()
            .find(|frame| frame.player != RECORDER)
            .unwrap()
            .player;
        assert_eq!([Duration::ZERO, step].map(|at| x(other, at)), [3.0, 6.0]);
        let (look, motion) = clip.player_at(other, Duration::ZERO).unwrap();
        assert_eq!(motion.yaw, 90.0);
        let skin = look.skin.as_ref().unwrap();
        assert_eq!(skin.rgba8[0], 77);
        let model = skin.geometry.as_ref().unwrap();
        let model = assets::parse_skin_geometry(&model.resource_patch, &model.geometry_data);
        assert_eq!(model.unwrap().unwrap().bones.len(), 2);
        let held = look.equipment[0].as_ref().unwrap();
        assert_eq!(&*held.identifier, "minecraft:iron_chestplate");
        assert_eq!(held.trim, None);

        let bytes = std::fs::read(&path).unwrap();
        for private in [
            "RecorderName",
            "OtherName",
            "OtherPlayersUuid",
            "2535400000000000",
        ] {
            assert!(
                !bytes
                    .windows(private.len())
                    .any(|window| window == private.as_bytes()),
                "the clip contains {private}"
            );
        }
    }

    #[test]
    fn f10_saves_a_clip_and_still_runs_a_command_macro_bound_to_it() {
        let mut app = crate::tests::gameplay_click::gameplay_app(false);
        let directory = tempfile::tempdir().unwrap();
        app.init_resource::<WorldClock>()
            .init_resource::<WeatherState>();
        app.world_mut().spawn((
            FlyCamera::default(),
            Transform::default(),
            Projection::default(),
        ));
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
        press(
            &mut app,
            [(KeyCode::AltLeft, Key::Alt), (KeyCode::F10, Key::F10)],
        );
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
            recent: RollingSamples::default(),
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

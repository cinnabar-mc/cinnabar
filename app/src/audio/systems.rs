//! App schedule and borrowed observations for presentation audio.
use bevy::prelude::IntoScheduleConfigs;
use bevy::prelude::{App, Local, MessageReader, Real, Res, ResMut, Time, Update};
use client_audio::audio::{
    AudioSettings,
    local::{ElytraMotion, LocalMotion},
    systems::{IngestState, UiSoundCue, ambience::AmbientState},
};
use client_audio::audio_ingress::SequencedAudioEvent;
use client_audio::named_audio::AudioDevice;
use client_shell::ui_resources::UiRuntimeResource;
use launcher::menu::audio_output::{
    HELP_URL, OutageNotice, UNAVAILABLE_MESSAGE, UNAVAILABLE_TITLE,
};
use render_scene::{ParticleSimulation, RuntimeStage, RuntimeStageProfiler};
use std::{collections::HashSet, sync::Arc};
use {
    super::predicted::{
        drive_actor_audio, drive_attack_cues, drive_block_cues, drive_consume_audio,
    },
    client_audio::audio::AudioEngine,
};
use {
    crate::{
        particles::ParticleInbox,
        runtime::world::{publication::drive_world_stream, reconcile_world_stream_before_physics},
    },
    client_interaction::movement::{LocalPhysicsController, PhysicsCollisionRegistries},
    client_presentation::local_player::LocalViewPose,
    session_world::ClientWorld,
};

/// Installs presentation audio in its existing order. Each system times only its own work, so
/// systems the executor runs between them are never attributed to audio.
pub(crate) fn configure(app: &mut App) {
    super::synchronized::configure(app);
    let systems = (
        ingest_audio_events,
        drive_inventory_audio,
        drive_local_motion,
        drive_ambience,
        super::weather::drive_rain_audio
            .after_ignore_deferred(crate::environment::update_atmosphere_frame),
        drive_weather_and_particles,
        // Local break and place cues play in the frame that predicts them.
        drive_block_cues
            .after(crate::melee::produce_attacks)
            .after(crate::block_use::produce_block_use),
        // Attacks dispatched before or after movement sound in the frame they are sent.
        (drive_attack_cues, drive_consume_audio)
            .chain_ignore_deferred()
            .after(crate::melee::produce_attacks)
            .after(crate::item_use::produce_item_use)
            .run_if(predicted_cues_due),
        drive_actor_audio.run_if(|inbox: Option<Res<ParticleInbox>>| {
            inbox.is_some_and(|inbox| inbox.status_audio_pending())
        }),
        pump_audio
            .after(client_state::ClientFrameSet::Camera)
            .after(client_state::ModCameraInputSet),
    )
        .chain_ignore_deferred()
        // Sounds see every event and every change of stream this frame makes.
        .after(reconcile_world_stream_before_physics)
        .after(drive_world_stream);
    #[cfg(not(target_arch = "wasm32"))]
    let systems = systems
        .after(crate::local_player::publish_local_player_frame)
        .after(crate::session::drive_session)
        // The restart a late session end defers can wait for the end of the frame.
        .after_ignore_deferred(crate::session::follow_server_transfer)
        .after_ignore_deferred(crate::session::recover_session_failure)
        .after(crate::ui_runtime::drive_world_inventory_keys);
    app.add_plugins(client_audio::ClientAudioPlugin)
        .add_systems(Update, systems);
}

/// Both sources publish before this point, even on a frame without a movement tick.
fn predicted_cues_due(
    mut attacks: MessageReader<client_audio::audio::predicted::LocalAttackCue>,
    item: Option<Res<client_interaction::item_use::ItemUseRuntime>>,
) -> bool {
    let pending = !attacks.is_empty();
    attacks.clear();
    pending || item.is_some_and(|item| item.consume_step_pending())
}

pub(crate) fn drive_inventory_audio(
    mut player_runtime: ResMut<client_state::PlayerRuntime>,
    world: Res<ClientWorld>,
    view: Res<LocalViewPose>,
    engine: ResMut<AudioEngine>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    // Borrowing the player mutably for no drop would mark it changed for the UI frame.
    if !player_runtime.inventory.ledger().world_drops_pending() {
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    client_audio::audio::inventory::drive_inventory_audio(
        &mut player_runtime,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        view.eye_translation(),
        engine,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ingest_audio_events(
    messages: MessageReader<SequencedAudioEvent>,
    cues: MessageReader<UiSoundCue>,
    world: Res<ClientWorld>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    engine: ResMut<AudioEngine>,
    state: Local<IngestState>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    client_audio::audio::systems::ingest_audio_events(
        messages,
        cues,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        collisions
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::CollisionLookup),
        engine,
        state,
    );
}

/// Use the last two tick positions even when this frame ran zero or several ticks.
fn elytra_motion(world: &ClientWorld, physics: &LocalPhysicsController) -> Option<ElytraMotion> {
    let state = physics.state()?;
    if physics.mode() != sim::MovementMode::Gliding
        || state.on_ground
        || world.stream().is_none()
        || world.dimension_transfer_active()
    {
        return None;
    }
    let position = physics.network_position()?;
    let mut previous = position;
    physics.visit_completed_ticks(state.tick.checked_sub(2), &mut |sample, _, _| {
        if sample.tick < state.tick {
            previous = sample.position;
        }
    });
    Some(ElytraMotion {
        position,
        displacement: std::array::from_fn(|axis| position[axis] - previous[axis]),
    })
}

/// Wind follows audio updates while individual motion cues follow physics ticks.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_local_motion(
    world: Res<ClientWorld>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    physics: Res<LocalPhysicsController>,
    mut engine: ResMut<AudioEngine>,
    motion: Local<LocalMotion>,
    last_tick: Local<Option<u64>>,
    gate: Option<Res<crate::game_frame::non_tick::NonTickFrameGate>>,
    mut was_gliding: Local<bool>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let gliding = physics.mode() == sim::MovementMode::Gliding;
    if !std::mem::replace(&mut *was_gliding, gliding)
        && !gliding
        && gate.is_some_and(|gate| gate.idle)
        && physics
            .state()
            .is_some_and(|state| *last_tick == Some(state.tick))
    {
        return;
    }
    let flight = elytra_motion(&world, &physics);
    if flight.is_none()
        && world.stream().is_some()
        && collisions.is_some()
        && physics
            .state()
            .is_some_and(|state| *last_tick == Some(state.tick))
    {
        engine.update_elytra(None);
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    engine.update_elytra(flight);
    client_audio::audio::systems::drive_local_motion(
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        collisions
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::CollisionLookup),
        &*physics,
        engine,
        motion,
        last_tick,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_ambience(
    time: Res<Time>,
    world: Res<ClientWorld>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    view: Res<LocalViewPose>,
    player_runtime: Option<Res<client_state::PlayerRuntime>>,
    ui: Option<Res<UiRuntimeResource>>,
    engine: ResMut<AudioEngine>,
    state: Local<AmbientState>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    client_audio::audio::systems::ambience::drive_ambience(
        time,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        collisions
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::CollisionLookup),
        view.eye_translation(),
        player_runtime.as_deref().map(|value| &**value),
        ui.as_deref().is_some_and(|ui| ui.credits().owns_input()),
        engine,
        state,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_weather_and_particles(
    time: Res<Time>,
    world: Res<ClientWorld>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    mut particles: Option<ResMut<ParticleSimulation>>,
    mut inbox: Option<ResMut<ParticleInbox>>,
    engine: ResMut<AudioEngine>,
    seen_bolts: Local<HashSet<i64>>,
    pending_bolts: Local<Vec<(f32, [f32; 3])>>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    if world.stream().is_none() {
        if seen_bolts.is_empty() && pending_bolts.is_empty() {
            return;
        }
    } else if !engine.has_bank() {
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    client_audio::audio::systems::drive_weather_and_particles(
        time,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        collisions
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::CollisionLookup),
        particles.as_deref_mut().map(|particles| &mut **particles),
        inbox
            .as_deref_mut()
            .map(|value| value as &mut dyn client_audio::observations::ParticleAudioObservation),
        engine,
        seen_bolts,
        pending_bolts,
    );
}

/// Samples the published listener and attributes only the output pump's work to audio.
/// The pump owns the output device each frame, so it also raises the toast for an output
/// that stays unopenable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn pump_audio(
    time: Res<Time>,
    real_time: Res<Time<Real>>,
    ui: Option<ResMut<UiRuntimeResource>>,
    mut outage: Local<OutageNotice>,
    view: Res<LocalViewPose>,
    camera: bevy::prelude::Query<
        &bevy::prelude::Transform,
        bevy::prelude::With<client_presentation::camera::FlyCamera>,
    >,
    server_camera: Option<Res<client_presentation::camera::ServerCameraView>>,
    settings: Res<AudioSettings>,
    engine: ResMut<AudioEngine>,
    mut device: Option<bevy::prelude::NonSendMut<AudioDevice>>,
    profiler: Option<Res<RuntimeStageProfiler>>,
    #[cfg(not(target_arch = "wasm32"))] mut mods: Option<ResMut<crate::modding::ModRuntime>>,
) {
    if let (Some(device), Some(ui)) = (device.as_deref_mut(), ui) {
        notify_audio_output_unavailable(device, ui, real_time.elapsed(), &mut outage);
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::Audio));
    let listener = client_audio::audio::listener::camera_listener(
        view.eye_translation(),
        view.player_camera_rotation(),
        camera.single().ok(),
        server_camera
            .as_deref()
            .and_then(|camera| camera.active_listener()),
    );
    #[cfg(not(target_arch = "wasm32"))]
    let mut engine = engine;
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(hosts) = mods
        .as_deref_mut()
        .and_then(crate::modding::ModRuntime::audio_hosts)
    {
        // Built-in cues have already queued. Mod playback never occupies a UI slot.
        for sound in hosts.take_sounds() {
            engine.enqueue(
                client_audio::audio::engine::SoundRequest::new(sound.name)
                    .scaled(sound.volume, sound.pitch),
            );
        }
        if hosts.has_sound_handlers() {
            client_audio::audio::systems::pump_audio_filtered(
                time,
                listener,
                settings,
                engine,
                device,
                |events| Some(super::filter::apply(hosts, events)),
            );
            return;
        }
    }
    client_audio::audio::systems::pump_audio(time, listener, settings, engine, device);
}

/// Raises the "No audio" toast once each time the sound output stays unopenable, in menus
/// and in game, and logs where the step-by-step fixes are. `now` is the real time since
/// startup that stamps the toast; `ui` is only written, and so only marked changed, when the
/// toast is raised.
fn notify_audio_output_unavailable(
    device: &mut AudioDevice,
    mut ui: ResMut<UiRuntimeResource>,
    now: std::time::Duration,
    notice: &mut OutageNotice,
) {
    if !notice.observe(device.output_unavailable()) {
        return;
    }
    bevy::log::warn!(
        help = HELP_URL,
        "sound output still unavailable; showing the No audio toast"
    );
    let now_millis = u64::try_from(now.as_millis()).unwrap_or(u64::MAX);
    ui.0.push_client_toast(
        Arc::from(UNAVAILABLE_TITLE),
        Arc::from(UNAVAILABLE_MESSAGE),
        now_millis,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_attack_messages_wake_once_and_reach_the_consumer_in_order() {
        use client_audio::audio::predicted::LocalAttackCue;
        #[derive(Default, bevy::prelude::Resource)]
        struct Heard(Vec<Vec<&'static str>>);
        fn collect(mut cues: MessageReader<LocalAttackCue>, mut heard: ResMut<Heard>) {
            heard.0.push(cues.read().map(|cue| cue.event).collect());
        }

        let mut app = App::new();
        app.add_message::<LocalAttackCue>()
            .init_resource::<Heard>()
            .add_systems(Update, collect.run_if(predicted_cues_due));
        for event in ["attack.strong", "attack.weak"] {
            app.world_mut().write_message(LocalAttackCue { event });
        }
        app.world_mut().run_schedule(Update);
        app.world_mut().run_schedule(Update);
        app.world_mut().write_message(LocalAttackCue {
            event: "attack.strong",
        });
        app.world_mut().run_schedule(Update);
        assert_eq!(
            app.world().resource::<Heard>().0,
            [vec!["attack.strong", "attack.weak"], vec!["attack.strong"]]
        );
    }

    struct Air;

    impl sim::CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }

    /// Capture the request before any device or sound bank is needed.
    fn wind_position(app: &mut App) -> Option<[f32; 3]> {
        app.update();
        let mut position = None;
        app.world_mut().resource_mut::<AudioEngine>().pump_filtered(
            None,
            0.0,
            &AudioSettings::default(),
            |events| {
                assert_eq!(events.len(), 1);
                assert_eq!(&*events[0].name, "elytra.loop");
                assert!(events[0].looping);
                position = events[0].position;
                Some(vec![false])
            },
        );
        position
    }

    /// A world or pose change can end a glide before the next physics tick.
    #[test]
    fn wind_only_tracks_airborne_gliding_in_the_active_world() {
        let position = [0.0, 64.0, 0.0];
        let world =
            ClientWorld::with_stream(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
                dimension: 0,
                local_player_runtime_id: 1,
                local_player_unique_id: 1,
                player_position: position,
                world_spawn_position: [0, 64, 0],
                air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
                block_network_ids_are_hashes: false,
            }));
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(position, 100, false);
        let frame = physics.advance(
            simulation_clock::TICK_DURATION * 3,
            sim::MovementInput::default(),
            &Air,
        );
        let [_, previous, current] = frame.samples.as_slice() else {
            panic!("expected three falling ticks");
        };
        let position = current.position;
        let dy = position[1] - previous.position[1];
        assert!(dy < 0.0);
        let mut app = App::new();
        app.insert_resource(world)
            .insert_resource(physics)
            .init_resource::<AudioEngine>()
            .add_systems(Update, drive_local_motion);
        let glide = |app: &mut App, enabled| {
            let flags = client_world::MovementFlagUpdate {
                gliding: Some(enabled),
                ..Default::default()
            };
            let mut physics = app.world_mut().resource_mut::<LocalPhysicsController>();
            assert_eq!(physics.apply_server_movement_flags(0, flags), None);
        };
        assert_eq!(wind_position(&mut app), None);
        glide(&mut app, true);
        assert_eq!(wind_position(&mut app), Some(position));
        let flight = elytra_motion(
            app.world().resource::<ClientWorld>(),
            app.world().resource::<LocalPhysicsController>(),
        )
        .unwrap();
        assert_eq!(flight.displacement, [0.0, dy, 0.0]);
        glide(&mut app, false);
        assert_eq!(wind_position(&mut app), None);
        glide(&mut app, true);
        for on_ground in [true, false] {
            app.world_mut()
                .resource_mut::<LocalPhysicsController>()
                .apply_server_actor_position(position, Some(on_ground));
            assert_eq!(wind_position(&mut app), (!on_ground).then_some(position));
        }
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .session_mut()
            .dimension_transfer
            .begin(
                1,
                1,
                protocol::ChangeDimensionEvent {
                    dimension: 1,
                    ..Default::default()
                },
                1,
                true,
                std::time::Duration::ZERO,
            );
        assert_eq!(wind_position(&mut app), None);
        drop(app.world_mut().resource_mut::<ClientWorld>().end_session());
        assert_eq!(wind_position(&mut app), None);
    }

    /// Audio is timed inside its own systems; a span opened around the chain also counted every
    /// system the single-threaded executor ran between its first and last system.
    #[test]
    fn pump_attributes_its_own_work_to_the_audio_stage() {
        use bevy::prelude::{App, Update};
        let profiler = render_scene::RuntimeStageProfiler::new(true);
        let mut app = App::new();
        app.insert_resource(profiler.clone())
            .init_resource::<Time>()
            .init_resource::<Time<bevy::prelude::Real>>()
            .init_resource::<LocalViewPose>()
            .init_resource::<AudioSettings>()
            .init_resource::<AudioEngine>()
            .add_systems(Update, pump_audio);
        app.update();
        app.update();
        let snapshot = profiler
            .take_snapshot_if_due(std::time::Duration::ZERO)
            .expect("enabled profiler");
        assert_eq!(
            snapshot.samples[render_scene::RuntimeStage::Audio as usize].count,
            2
        );
    }
}

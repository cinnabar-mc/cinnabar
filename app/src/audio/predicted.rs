//! Borrows gameplay observations for predicted sound presentation.
use bevy::prelude::{Local, MessageReader, Res, ResMut, Time};
use client_audio::audio::AudioEngine;
use client_audio::audio::predicted::{LocalBlockCue, MiningAudio};
use {
    crate::particles::ParticleInbox,
    client_interaction::{
        item_use::ItemUseRuntime, movement::PhysicsCollisionRegistries,
        survival_mining::SurvivalMiningRuntime,
    },
    client_presentation::local_player::LocalViewPose,
    session_world::ClientWorld,
};

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_block_cues(
    cues: MessageReader<LocalBlockCue>,
    time: Res<Time>,
    world: Res<ClientWorld>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    survival: Option<Res<SurvivalMiningRuntime>>,
    engine: ResMut<AudioEngine>,
    mining: Local<MiningAudio>,
    mut mining_active: Local<bool>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    let active = survival
        .as_deref()
        .and_then(SurvivalMiningRuntime::destroying_target)
        .is_some();
    // Run once more to retire the previous target, including after a bank outage.
    if !active && !*mining_active && cues.is_empty() {
        return;
    }
    if world.stream().is_none() || collisions.is_none() {
        *mining_active = false;
    } else if engine.has_bank() {
        *mining_active = active;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::Audio));
    client_audio::audio::predicted::drive_block_cues(
        cues,
        time,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        collisions
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::CollisionLookup),
        survival
            .as_deref()
            .map(|value| value as &dyn client_audio::observations::MiningObservation),
        engine,
        mining,
    );
}

/// Voices the local player's attack sounds from its eye in the frame the attack is sent.
pub(crate) fn drive_attack_cues(
    cues: MessageReader<client_audio::audio::predicted::LocalAttackCue>,
    world: Res<ClientWorld>,
    view: Res<LocalViewPose>,
    engine: ResMut<AudioEngine>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    if cues.is_empty() {
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::Audio));
    client_audio::audio::predicted::drive_attack_cues(
        cues,
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        view.eye_translation(),
        engine,
    );
}

/// Voices the local player's eating and drinking in the frame each due use tick is sent.
pub(crate) fn drive_consume_audio(
    mut item_use: Option<ResMut<ItemUseRuntime>>,
    world: Res<ClientWorld>,
    view: Res<LocalViewPose>,
    engine: ResMut<AudioEngine>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
    eating: bevy::prelude::MessageWriter<client_audio::audio::predicted::LocalEatingCue>,
) {
    let Some(step) = item_use
        .as_deref_mut()
        .and_then(|runtime| runtime.take_consume_step())
    else {
        return;
    };
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::Audio));
    client_audio::audio::predicted::drive_consume_audio(
        Some(step),
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        view.eye_translation(),
        engine,
        eating,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_actor_audio(
    world: Res<ClientWorld>,
    mut inbox: Option<ResMut<ParticleInbox>>,
    engine: ResMut<AudioEngine>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::Audio));
    client_audio::audio::predicted::drive_actor_audio(
        client_audio::observations::WorldObservation {
            stream: world.stream(),
        },
        inbox
            .as_deref_mut()
            .map(|value| value as &mut dyn client_audio::observations::ParticleAudioObservation),
        engine,
    );
}

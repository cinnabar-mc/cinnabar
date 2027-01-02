use bevy::prelude::{App, IntoScheduleConfigs, MessageWriter, Res, ResMut, Update};
use client_audio::audio_ingress::SequencedAudioEvent;
use session_world::ClientWorld;

pub(super) fn configure(app: &mut App) {
    app.add_systems(
        Update,
        drain_actor_audio
            .after(client_state::ClientFrameSet::ActorPreparation)
            .before(super::systems::ingest_audio_events),
    );
}

pub(crate) fn drain_actor_audio(
    mut world: ResMut<ClientWorld>,
    mut messages: MessageWriter<SequencedAudioEvent>,
    profiler: Option<Res<render_scene::RuntimeStageProfiler>>,
) {
    if world
        .stream()
        .is_none_or(|stream| stream.authority().committed_audio_count() == 0)
    {
        return;
    }
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::Audio));
    if let Some(stream) = world.stream_mut() {
        client_audio::audio_ingress::drain_committed_audio(stream, |event| {
            messages.write(event);
        });
    }
}

#[cfg(test)]
#[path = "synchronized_tests.rs"]
mod tests;

//! Borrows session identity for the presentation audio lane.
use bevy::prelude::*;
use client_audio::audio_ingress::SequencedAudioEvent;
use client_audio::session_audio::{SessionAudio, SessionAudioCatalog};

/// Borrows current owner facts and forwards them at the existing system boundary.
pub(crate) fn drain_sequenced_audio_into_session(
    messages: MessageReader<SequencedAudioEvent>,
    clock: Res<client_presentation::environment::WorldClock>,
    client_world: Res<session_world::ClientWorld>,
    catalog: Res<SessionAudioCatalog>,
    session: ResMut<SessionAudio>,
) {
    client_audio::session_audio::drain_sequenced_audio_into_session(
        messages,
        client_audio::observations::SessionObservation(clock.session_generation()),
        client_audio::observations::WorldObservation {
            stream: client_world.stream(),
        },
        catalog,
        session,
    );
}

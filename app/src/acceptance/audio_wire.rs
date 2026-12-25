//! Feeds committed audio from the active stream to the optional wire evidence.
use ::acceptance::audio_wire::WireEvidence;
use bevy::prelude::{MessageReader, Res, ResMut};
use client_audio::audio_ingress::SequencedAudioEvent;

/// Records only events the current stream produced; messages read without a stream are dropped.
pub(crate) fn observe_audio_wire(
    mut messages: MessageReader<SequencedAudioEvent>,
    client_world: Res<session_world::ClientWorld>,
    wire: Option<ResMut<WireEvidence>>,
) {
    let Some(mut wire) = wire else {
        return;
    };
    let stream_id = client_world
        .stream()
        .map(|stream| stream.authority().actor_session_id());
    wire.bind(stream_id);
    let Some(stream_id) = stream_id else {
        messages.clear();
        return;
    };
    for event in messages.read() {
        if event.origin_stream_session_id == stream_id {
            wire.emit(stream_id, event);
        }
    }
}

#[cfg(test)]
mod tests;

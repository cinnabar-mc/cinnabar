use chunk_pipeline::WorldStream;
use client_presentation::local_player_camera_receipt::{CameraOwner, CameraPublicationAttempt};

/// Chooses the current render camera, falling back to the caller's current actor position.
pub(crate) fn sub_chunk_request_center(
    stream: &WorldStream,
    publication: Option<&CameraPublicationAttempt>,
    session_generation: u64,
    actor_position: [f32; 3],
) -> Option<[i32; 3]> {
    if stream.local_player_runtime_id() == 0 {
        return None;
    }
    let owner = CameraOwner::current(
        stream,
        simulation_clock::identity::SessionGeneration::new(session_generation),
    );
    let position = publication
        .and_then(CameraPublicationAttempt::published)
        .filter(|camera| camera.owner == owner)
        .map_or(actor_position, |camera| {
            camera.transform.translation.to_array()
        });
    if !position[0].is_finite() || !position[2].is_finite() {
        return None;
    }
    Some([
        (position[0].floor() as i32).div_euclid(16),
        0,
        (position[2].floor() as i32).div_euclid(16),
    ])
}

/// Bound packet work even when successive columns need different origins.
const PACKETS_PER_FRAME: usize = 4;

/// Sends the nearest ready intents until the frame budget or transport fills.
pub(crate) fn flush_sub_chunk_requests(
    stream: &mut WorldStream,
    mut intent_budget: usize,
    center: [i32; 3],
    mut send: impl FnMut(
        render_api::sub_chunk_requests::SubChunkRequestReceipt,
        protocol::Packet,
    ) -> Result<u64, client_session::PacketSendError>,
) -> Result<usize, String> {
    let mut sent = 0;
    stream.prioritize_sub_chunk_requests(center);
    while sent < PACKETS_PER_FRAME && intent_budget != 0 {
        let Some(batch) = stream.prepare_sub_chunk_request(center, intent_budget) else {
            break;
        };
        let packet = protocol::request_sub_chunks(
            batch.receipt.dimension,
            batch.center,
            batch.receipt.members.iter().map(|member| member.position),
        )
        .expect("bounded current request members have admitted offsets");
        let queued_reply_sequence = match send(batch.receipt.clone(), packet) {
            Ok(sequence) => sequence,
            Err(error) => {
                let closed = error.is_closed();
                if stream.retry_sub_chunk_request_front(batch).is_err() {
                    return Err(
                        "failed to restore an unsent SubChunkRequest to the bounded FIFO"
                            .to_owned(),
                    );
                }
                if closed {
                    return Err(
                        "failed to send SubChunkRequest: network command channel is closed"
                            .to_owned(),
                    );
                }
                break;
            }
        };
        intent_budget -= batch.intent_count();
        stream.record_sub_chunk_request_transport_pending(&batch, queued_reply_sequence);
        sent += 1;
    }
    Ok(sent)
}

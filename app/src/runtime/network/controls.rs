use super::session::NetworkControlEvent;
use crate::game_session::EndCause;
use bevy::{
    log::{error, warn},
    prelude::ResMut,
};
use client_interaction::movement::MovementTicker;
use client_session::{NetworkFailureOrigin, SessionTransferTarget, session_failure_display};
use client_shell::ui_resources::UiRuntimeResource;
use session_world::{ClientWorld, TransferNotice};

/// Applies acknowledgements and telemetry, or returns a terminal event for retirement.
pub(super) fn apply(
    control: NetworkControlEvent,
    client_world: &mut ClientWorld,
    ui_runtime: &mut ResMut<UiRuntimeResource>,
    movement: &mut ResMut<MovementTicker>,
) -> Option<(EndCause, u64)> {
    Some(match control {
        NetworkControlEvent::Bootstrap { .. } => {
            unreachable!("bootstrap is applied before control routing")
        }
        NetworkControlEvent::StartupInitializationSent => {
            if let Some(session) = client_world.session.as_mut() {
                session.joining = false;
            }
            return None;
        }
        NetworkControlEvent::SubChunkRequestSent { receipt, sent_at } => {
            if let Some(stream) = client_world.stream_mut() {
                stream.acknowledge_sub_chunk_request_sent(&receipt, sent_at);
            }
            return None;
        }
        NetworkControlEvent::ChatPacketSent { session, sequence } => {
            if !ui_runtime.acknowledge_chat_send(session, sequence) {
                warn!(
                    session,
                    sequence, "ignored unrelated chat send acknowledgement"
                );
            }
            return None;
        }
        NetworkControlEvent::ChatPacketSendFailed {
            session,
            sequence,
            message,
        } => {
            if ui_runtime.fail_chat_send(session, sequence) {
                error!(session, sequence, "chat packet send failed: {message}");
            } else {
                warn!(
                    session,
                    sequence, "ignored unrelated chat send failure: {message}"
                );
            }
            return None;
        }
        NetworkControlEvent::PhysicsPacketSent { identity } => {
            if !movement.acknowledge_physics_send(identity) {
                warn!(
                    session_generation = identity.session_generation.get(),
                    tick = identity.tick.get(),
                    admission_id = identity.admission_id,
                    reanchor_epoch = identity.reanchor_epoch.get(),
                    "ignored stale, duplicate, or out-of-order physics send acknowledgement"
                );
            }
            return None;
        }
        NetworkControlEvent::PhysicsPacketCancelled {
            identity,
            definitely_unsent,
        } => {
            if !movement.resolve_cancelled_physics_send(identity, definitely_unsent) {
                warn!(
                    session_generation = identity.session_generation.get(),
                    tick = identity.tick.get(),
                    admission_id = identity.admission_id,
                    reanchor_epoch = identity.reanchor_epoch.get(),
                    definitely_unsent,
                    "ignored stale, duplicate, or out-of-order physics cancellation"
                );
            }
            return None;
        }
        NetworkControlEvent::BlobCacheTelemetry { enabled, stats } => {
            client_world.connection.blob_cache_enabled = enabled;
            client_world.connection.blob_cache = stats;
            return None;
        }
        NetworkControlEvent::Failed {
            message,
            decode_error_count,
            server_disconnect,
            origin,
        } => {
            #[cfg(target_os = "ios")]
            if origin != NetworkFailureOrigin::Startup
                && server_disconnect.as_ref().is_none_or(|event| {
                    launcher::menu::disconnect::is_timeout_reason(&event.reason)
                })
            {
                client_world.connection.resume.transport_failed();
            }
            (
                EndCause::Failed {
                    failure: session_failure_display(&message, server_disconnect.as_ref()),
                    remote_close: origin == NetworkFailureOrigin::Receive,
                },
                decode_error_count,
            )
        }
        NetworkControlEvent::Transferred {
            target:
                SessionTransferTarget {
                    host,
                    port,
                    loopback,
                },
            decode_error_count,
        } => (
            EndCause::Transferred(TransferNotice {
                host,
                port,
                loopback,
            }),
            decode_error_count,
        ),
        NetworkControlEvent::Stopped { decode_error_count } => {
            (EndCause::Stopped, decode_error_count)
        }
    })
}

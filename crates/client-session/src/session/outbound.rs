//! Writes delimited packet batches without waiting on inbound traffic.
//!
//! Frame completion submits batch delimiters for ordinary packets and latency replies.

use super::*;
use simulation_clock::identity::PositionAuthorityGeneration;
use tokio::sync::oneshot;

/// The write half of a play session, owned by the outbound task.
pub(super) trait OutboundSession: Send + 'static {
    type Error: std::fmt::Display + Send;

    /// Writes `packets` as one batch behind every batch already written; resolves only once
    /// the batch is flushed, so receipts never describe an unsent packet.
    fn send_batch(
        &mut self,
        packets: Vec<Packet>,
        opportunity: Option<simulation_clock::Moment>,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Whether a stalled startup can still send initialization in a batch.
    fn initialization_pending(&self) -> bool {
        false
    }

    /// Takes the one-shot loading-end and initialization packets.
    fn take_finish_loading(&mut self) -> Vec<Packet> {
        Vec::new()
    }
}

impl OutboundSession for protocol::PlayOutbound {
    type Error = protocol::ProtocolError;

    async fn send_batch(
        &mut self,
        packets: Vec<Packet>,
        opportunity: Option<simulation_clock::Moment>,
    ) -> Result<(), Self::Error> {
        protocol::PlayOutbound::send_batch(self, packets, opportunity).await
    }

    fn take_finish_loading(&mut self) -> Vec<Packet> {
        protocol::PlayOutbound::take_finish_loading(self)
    }

    fn initialization_pending(&self) -> bool {
        protocol::PlayOutbound::initialization_pending(self)
    }
}

/// Work the outbound task hands to the pump because it touches inbound session state.
pub(super) enum PumpHook {
    /// Stops inbound decoding; a transfer batch is written only after the pump acknowledges.
    PauseInbound(oneshot::Sender<()>),
    FastTransferSent(ChatPacketSend),
    /// The transfer batch's receipts are published; inbound decoding may resume.
    ResumeInbound,
    /// Returns the command receiver so it stays open until the pump queues its terminal event.
    SendFailed {
        message: String,
        chats: Vec<ChatPacketSend>,
        commands: mpsc::Receiver<NetworkCommand>,
    },
    CommandsClosed,
}

pub(super) struct OutboundRuntime<O, P, F, W> {
    pub(super) outbound: O,
    pub(super) commands: mpsc::Receiver<NetworkCommand>,
    pub(super) control_event_tx: mpsc::Sender<NetworkControlEvent<P>>,
    pub(super) hooks: mpsc::UnboundedSender<PumpHook>,
    pub(super) shutdown_rx: watch::Receiver<bool>,
    pub(super) experience_gate: Arc<experience::ExperienceGate>,
    pub(super) trace_line: F,
    pub(super) write_trace: W,
    pub(super) fast_transfer_action_marker: Option<&'static str>,
}

struct QueuedPacket {
    packet: Packet,
    joining: bool,
    sub_chunk: Option<SubChunkRequestReceipt>,
    chat: Option<ChatPacketSend>,
    physics: Option<PhysicsSendIdentity>,
    physics_reanchor: Option<watch::Receiver<PositionAuthorityGeneration>>,
    interaction: Option<InteractionPacketGuard>,
}

impl QueuedPacket {
    fn plain(packet: Packet) -> Self {
        Self {
            packet,
            joining: false,
            sub_chunk: None,
            chat: None,
            physics: None,
            physics_reanchor: None,
            interaction: None,
        }
    }
}

/// What to publish for one packet once its batch is written.
struct Receipt {
    sub_chunk: Option<SubChunkRequestReceipt>,
    chat: Option<ChatPacketSend>,
    physics: Option<PhysicsSendIdentity>,
    trace_line: Option<String>,
}

struct FlushFailure {
    message: String,
    chats: Vec<ChatPacketSend>,
}

enum Flush {
    Written,
    Stopped,
    Failed(FlushFailure),
}

pub(super) async fn run_outbound<O, P, F, W>(runtime: OutboundRuntime<O, P, F, W>)
where
    O: OutboundSession,
    F: FnMut(u64, &Packet) -> Option<String>,
    W: FnMut(&str),
{
    let OutboundRuntime {
        mut outbound,
        mut commands,
        control_event_tx,
        hooks,
        mut shutdown_rx,
        experience_gate,
        mut trace_line,
        mut write_trace,
        fast_transfer_action_marker,
    } = runtime;
    let mut frame = Vec::new();
    let clock_origin = Instant::now();
    loop {
        let command = tokio::select! {
            biased;
            _ = wait_for_shutdown(&mut shutdown_rx) => return,
            command = commands.recv() => command,
        };
        let (flush, closed, cache_opportunity) = match command {
            None => (true, true, false),
            Some(NetworkCommand::FlushFrame { cache_opportunity }) => {
                (true, false, cache_opportunity)
            }
            Some(NetworkCommand::FinishLoading) => {
                frame.extend(
                    outbound
                        .take_finish_loading()
                        .into_iter()
                        .map(QueuedPacket::plain),
                );
                (false, false, false)
            }
            Some(NetworkCommand::Send {
                packet,
                sub_chunk,
                chat,
                physics,
                physics_reanchor,
                interaction,
            }) => {
                // Initialization can split a frame or end the preceding batch during recovery.
                frame.push(QueuedPacket {
                    packet,
                    joining: outbound.initialization_pending(),
                    sub_chunk,
                    chat,
                    physics,
                    physics_reanchor,
                    interaction,
                });
                (false, false, false)
            }
        };
        if flush {
            // A closed queue still writes what its last frame queued.
            let flushed = flush_frame(
                &mut outbound,
                std::mem::take(&mut frame),
                cache_opportunity.then_some(clock_origin),
                &control_event_tx,
                &hooks,
                &mut shutdown_rx,
                &experience_gate,
                (&mut trace_line, &mut write_trace),
                fast_transfer_action_marker,
            )
            .await;
            match flushed {
                Flush::Written => {}
                Flush::Stopped => return,
                Flush::Failed(failure) => {
                    let _ = hooks.send(PumpHook::SendFailed {
                        message: failure.message,
                        chats: failure.chats,
                        commands,
                    });
                    return;
                }
            }
        }
        if closed {
            let _ = hooks.send(PumpHook::CommandsClosed);
            return;
        }
    }
}

#[allow(clippy::too_many_arguments)] // The task's distinct endpoints stay explicit.
async fn flush_frame<O, P, F, W>(
    outbound: &mut O,
    frame: Vec<QueuedPacket>,
    opportunity: Option<Instant>,
    control_event_tx: &mpsc::Sender<NetworkControlEvent<P>>,
    hooks: &mpsc::UnboundedSender<PumpHook>,
    shutdown_rx: &mut watch::Receiver<bool>,
    experience_gate: &experience::ExperienceGate,
    (trace_line, write_trace): (&mut F, &mut W),
    fast_transfer_action_marker: Option<&'static str>,
) -> Flush
where
    O: OutboundSession,
    F: FnMut(u64, &Packet) -> Option<String>,
    W: FnMut(&str),
{
    let mut packets = Vec::with_capacity(frame.len());
    let mut receipts = Vec::with_capacity(frame.len());
    for queued in frame {
        if protocol::is_experience_packet(&queued.packet) && !experience_gate.enabled() {
            continue;
        }
        // Building the batch is the last point where a physics packet is provably unsent.
        if let (Some(identity), Some(reanchor)) = (queued.physics, queued.physics_reanchor.as_ref())
            && *reanchor.borrow() != identity.reanchor_epoch
        {
            if !send_control_event_or_cancel(
                control_event_tx,
                shutdown_rx,
                NetworkControlEvent::PhysicsPacketCancelled {
                    identity,
                    definitely_unsent: true,
                },
            )
            .await
            {
                return Flush::Stopped;
            }
            continue;
        }
        let (preceding, mut packet) =
            finalize_interaction_packet(queued.packet, queued.interaction);
        if queued.joining {
            packet.suppress_joining_rotation();
        }
        // Traces are formatted from the final packet and published only after the write.
        let line = queued
            .physics
            .and_then(|identity| trace_line(identity.session_generation.get(), &packet));
        packets.extend(preceding);
        packets.push(packet);
        receipts.push(Receipt {
            sub_chunk: queued.sub_chunk,
            chat: queued.chat,
            physics: queued.physics,
            trace_line: line,
        });
    }
    if packets.is_empty() && opportunity.is_none() {
        return Flush::Written;
    }
    let transfers = receipts.iter().any(|receipt| {
        receipt
            .chat
            .is_some_and(|chat| chat.fast_transfer_action.is_some())
    });
    if transfers {
        let (paused, acknowledged) = oneshot::channel();
        if hooks.send(PumpHook::PauseInbound(paused)).is_err()
            || !matches!(
                wait_for_send_or_cancel(acknowledged, shutdown_rx).await,
                Some(Ok(()))
            )
        {
            return Flush::Stopped;
        }
    }
    let traced = bridge::latency_trace::active().map(|trace| {
        let tick = receipts
            .iter()
            .filter_map(|receipt| receipt.physics)
            .map(|identity| identity.tick.get() as i64)
            .max()
            .unwrap_or(-1);
        (trace, trace.now(), packets.len() as i64, tick)
    });
    let now = opportunity.map(|origin| simulation_clock::Moment::from_elapsed(origin.elapsed()));
    // The peer can receive an acknowledgment and send its next notice before this flush
    // resolves. Retire the acknowledged epochs before handing the batch to the transport.
    for packet in &packets {
        if let Some(epoch) = protocol::experience_world_ack(packet) {
            experience_gate.acknowledged(epoch);
        }
    }
    let initialization_pending = outbound.initialization_pending();
    match wait_for_send_or_cancel(outbound.send_batch(packets, now), shutdown_rx).await {
        None => Flush::Stopped,
        Some(Err(error)) => Flush::Failed(FlushFailure {
            message: error.to_string(),
            chats: receipts.iter().filter_map(|receipt| receipt.chat).collect(),
        }),
        Some(Ok(())) => {
            if let Some((trace, begun, count, tick)) = traced {
                trace.record(
                    bridge::latency_trace::kind::OUTBOUND_FLUSH,
                    &[begun, trace.now(), count, tick],
                );
            }
            // Presentation takes its packets before the write. Only recovery takes them inside it.
            if initialization_pending
                && !outbound.initialization_pending()
                && !send_control_event_or_cancel(
                    control_event_tx,
                    shutdown_rx,
                    NetworkControlEvent::StartupInitializationSent,
                )
                .await
            {
                return Flush::Stopped;
            }
            for receipt in receipts {
                if !publish_receipt(
                    receipt,
                    control_event_tx,
                    hooks,
                    shutdown_rx,
                    write_trace,
                    fast_transfer_action_marker,
                )
                .await
                {
                    return Flush::Stopped;
                }
            }
            if transfers && hooks.send(PumpHook::ResumeInbound).is_err() {
                return Flush::Stopped;
            }
            Flush::Written
        }
    }
}

async fn publish_receipt<P, W: FnMut(&str)>(
    receipt: Receipt,
    control_event_tx: &mpsc::Sender<NetworkControlEvent<P>>,
    hooks: &mpsc::UnboundedSender<PumpHook>,
    shutdown_rx: &mut watch::Receiver<bool>,
    write_trace: &mut W,
    fast_transfer_action_marker: Option<&'static str>,
) -> bool {
    if let Some(line) = receipt.trace_line {
        write_trace(&line);
    }
    if let Some(identity) = receipt.physics
        && !send_control_event_or_cancel(
            control_event_tx,
            shutdown_rx,
            NetworkControlEvent::PhysicsPacketSent { identity },
        )
        .await
    {
        return false;
    }
    if let Some(marker) = receipt.chat.and_then(|chat| {
        let marker_name = fast_transfer_action_marker?;
        chat.fast_transfer_action.map(|action| {
            let sent_unix_ms = web_time::SystemTime::now()
                .duration_since(web_time::UNIX_EPOCH)
                .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
                .unwrap_or(0);
            action.marker(marker_name, chat.session, chat.sequence, sent_unix_ms)
        })
    }) {
        write_stdout_marker(&mut std::io::stdout().lock(), &marker);
    }
    if let Some(sub_chunk) = receipt.sub_chunk
        && !send_control_event_or_cancel(
            control_event_tx,
            shutdown_rx,
            NetworkControlEvent::SubChunkRequestSent {
                receipt: sub_chunk,
                sent_at: Instant::now(),
            },
        )
        .await
    {
        return false;
    }
    match receipt.chat {
        // The pump owns the world FIFO the transfer barrier joins, so it publishes the receipt.
        Some(chat) if chat.fast_transfer_action.is_some() => {
            hooks.send(PumpHook::FastTransferSent(chat)).is_ok()
        }
        Some(chat) => {
            send_control_event_or_cancel(
                control_event_tx,
                shutdown_rx,
                NetworkControlEvent::ChatPacketSent {
                    session: chat.session,
                    sequence: chat.sequence,
                },
            )
            .await
        }
        None => true,
    }
}

fn finalize_interaction_packet(
    packet: Packet,
    interaction: Option<InteractionPacketGuard>,
) -> (Vec<Packet>, Packet) {
    match interaction {
        Some(guard) => guard.sanitize(packet),
        None => (Vec::new(), packet),
    }
}

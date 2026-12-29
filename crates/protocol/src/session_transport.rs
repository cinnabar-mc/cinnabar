use std::collections::VecDeque;
use std::future::{Future, poll_fn};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, ready};

use crate::codec::SessionFailure;
#[cfg(not(target_arch = "wasm32"))]
use crate::packet_relay::PacketRelay;
use crate::packet_relay::{BatchWriter, RelayLink, put_entry};
use crate::packet_tap::{PacketBody, PacketDirection, PacketOutcome, PacketRecordId, PacketTap};
use crate::raw_packet::{RawBatch, RawPacket, UnknownPacket, decode_batch_body};
use crate::session_wire::{CoreMessage, SessionDisconnect, SessionTransfer};
use crate::{Packet, ProtocolError, SessionError};
use bridge::{BridgeError, FrameQueue, FramedReader};
use bytes::{Bytes, BytesMut};

/// A server may batch a whole pack transfer, a large item registry or a full roster's skins, so
/// this is everything the core can send in one frame behind its kind byte.
pub(crate) const MAX_SESSION_BATCH_BYTES: usize = bridge::contract::MAX_CORE_FRAME_LEN - 1;
/// Bounds frames read while packs prepare or the world consumer is full; past it the core waits.
pub(crate) const MAX_READ_AHEAD_BYTES: usize = 64 * 1024 * 1024;
/// Groups retained startup packets without imposing a limit on incoming server batches.
pub(crate) const STARTUP_BATCH_PACKETS: usize = 1_600;
/// Bounds packet metadata expanded at once while the rest of a batch stays encoded.
const RAW_PACKET_WINDOW: usize = 256;

/// Best-effort: tells the core whether this client applied (or reverted) the
/// newest attempt's handed-off packs; returns whether the core recorded it.
#[cfg(not(target_arch = "wasm32"))]
pub async fn report_pack_application(socket_dir: &Path, applied: bool) -> bool {
    let Ok(status) = bridge::read_status(socket_dir).await else {
        return false;
    };
    bridge::report_pack_application(socket_dir, status.pack_admission.attempt_id, applied)
        .await
        .is_ok()
}

/// What the core delivers next: a server packet, or the terminal message that ends the session.
pub(crate) enum Inbound {
    Packet(RawPacket),
    Terminal(Terminal),
}

/// The core's last message on a session, standing for the server's own Transfer or Disconnect.
#[derive(Clone)]
pub(crate) enum Terminal {
    Transfer(SessionTransfer),
    Disconnect(SessionDisconnect),
}

/// A handed-off session's packets and its send FIFO.
///
/// The handed-off startup packets come first; each later Batch frame is split in place, without
/// copying. A terminal Transfer or Disconnect ends the stream. A send is retained from its first
/// poll until flushed, strictly in order, so cancellation neither loses nor repeats it. An
/// optional [`PacketTap`] sees each received packet once, as its batch window is split (see
/// [`crate::packet_tap`] for what that time measures), and each sent packet once.
pub(crate) struct SessionTransport<R = FramedReader> {
    reader: R,
    received_batches: Option<Arc<AtomicU64>>,
    timers: bridge::tasks::Timers,
    writer: BatchWriter,
    relay: Option<RelayLink>,
    relaying: Option<Relaying>,
    prefer_injected: bool, // alternate ready upstream frames and relay injections
    startup: VecDeque<Bytes>, // startup batch bodies, read before any core frame
    received: VecDeque<RawPacket>, // packets split from a batch but not yet read
    pending_batch: Option<(u64, u32, RawBatch)>, // frame, next slot and validated unread entries
    ahead: VecDeque<Option<Result<Bytes, BridgeError>>>, // reader items `read_ahead` took
    joining: bool,         // retain the relay startup budget through spawn
    ahead_bytes: usize,    // frame bytes held in `ahead`
    restored: Restored,    // the prefix of `received` put back at spawn
    ended: bool,           // a terminal message was read
    terminal: Option<Terminal>, // retained until earlier raw packets drain
    blob_scan: blob_intake::BlobScan,
    sending: VecDeque<InFlightSend>,
    tap: Option<Arc<dyn PacketTap>>,
    current: Option<CurrentPacket>, // the tapped packet the session is processing
    split_frames: u64,              // batch frames split so far; startup batches count as 0
    unknown_packets: u64,           // well-formed entries skipped for an undefined packet ID
    delivered: crate::packet_tap::PacketOrigin, // frame and index of the packet `recv` returned last
}

/// Packets [`SessionTransport::prepend`] put back that play has not read yet.
#[derive(Default)]
struct Restored {
    packets: usize,
    bytes: usize,
}

impl Restored {
    /// Releases the charge of `packet`, taken from `index` of the received queue.
    fn take(&mut self, index: usize, packet: &RawPacket) {
        if index < self.packets {
            self.packets -= 1;
            self.bytes = self.bytes.saturating_sub(packet.held_bytes());
        }
    }
}

/// The original frame stays available for policy checks and pass-through after cancellation.
struct Relaying {
    body: Bytes,
    frame: u64,
    response: tokio::sync::oneshot::Receiver<Option<Bytes>>,
}

/// The last delivered packet, kept until the session asks for the next one so an outcome
/// report can name it.
struct CurrentPacket {
    record: PacketRecordId,
    packet_id: u32,
    body: Bytes,
}

/// The next upstream frame or synthetic batch, selected without starving either source.
enum IncomingFrame {
    Core(Option<Result<Bytes, BridgeError>>),
    Injected(Bytes),
}

type FrameSend = Pin<Box<dyn Future<Output = Result<(), BridgeError>> + Send>>;

/// A send retained across cancellation until its frame is flushed.
struct InFlightSend {
    // Only reached through `&mut`; the mutex just keeps the transport `Sync`.
    write: Mutex<FrameSend>,
}

impl InFlightSend {
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BridgeError>> {
        self.write
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()
            .poll(cx)
    }
}

impl<R: bridge::FrameRead> SessionTransport<R> {
    /// Continues a handed-off session; the `startup` packets, each with its header, come first.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn new(reader: R, frames: FrameQueue, startup: &[Bytes]) -> Self {
        Self::with_timers(reader, frames, startup, bridge::tasks::Timers::tokio())
    }

    /// Continues prepared I/O with deadlines registered by its host.
    pub(crate) fn with_timers(
        reader: R,
        frames: FrameQueue,
        startup: &[Bytes],
        timers: bridge::tasks::Timers,
    ) -> Self {
        Self {
            reader,
            received_batches: None,
            timers,
            writer: BatchWriter::direct(frames),
            relay: None,
            relaying: None,
            prefer_injected: false,
            startup: startup_batches(startup).into(),
            received: VecDeque::new(),
            pending_batch: None,
            ahead: VecDeque::new(),
            ahead_bytes: 0,
            restored: Restored::default(),
            joining: true,
            ended: false,
            terminal: None,
            blob_scan: Default::default(),
            sending: VecDeque::new(),
            tap: None,
            current: None,
            split_frames: 0,
            unknown_packets: 0,
            delivered: Default::default(),
        }
    }

    /// Passes later batches through `relay` and starts its timed work on this runtime.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn set_relay(&mut self, relay: Arc<dyn PacketRelay>) {
        let (link, writer) = RelayLink::start(relay, self.writer.queue(), self.tap.clone());
        self.relay = Some(link);
        self.writer = writer;
    }

    /// Switches later server batches to the play budget after the login owner observes spawn.
    pub(crate) fn finish_startup(&mut self) {
        self.joining = false;
    }

    /// Registers one host deadline without restarting it on each packet.
    pub(crate) fn sleep(&self, duration: std::time::Duration) -> bridge::tasks::Timer {
        self.timers.sleep(duration)
    }

    /// Exposes the queue for capacity-controlled transport fixtures.
    #[cfg(test)]
    pub(crate) fn frame_queue(&self) -> FrameQueue {
        self.writer.queue()
    }

    /// The latency-trace connection, frame and in-frame index of the packet [`Self::recv`]
    /// returned last; frames count the core's batch frames from 1, startup packets are frame 0.
    pub(crate) fn trace_position(&self) -> (u64, u64, u32) {
        (
            self.reader.trace_conn(),
            self.delivered.trace.0,
            self.delivered.trace.1,
        )
    }

    /// The last delivered packet's numeric provenance, retained after its observer settles.
    pub(crate) fn packet_origin(&self) -> crate::packet_tap::PacketOrigin {
        self.delivered
    }

    /// Reports every packet this transport delivers or sends to `tap`.
    pub(crate) fn with_tap(mut self, tap: Option<Arc<dyn PacketTap>>) -> Self {
        self.writer = self.writer.clone().with_tap(tap.clone());
        self.tap = tap;
        self
    }

    /// The writer this transport's own sends share with detached outbound batches.
    pub(crate) fn batch_writer(&self) -> BatchWriter {
        self.writer.clone()
    }

    /// Returns the next packet or terminal message; cancelling the wait loses nothing.
    ///
    /// Asking for the next packet settles the previous one: an outcome reported later no longer
    /// names it.
    pub(crate) async fn recv(&mut self) -> Result<Inbound, SessionError> {
        self.current = None;
        loop {
            if let Some(packet) = self.received.pop_front() {
                self.blob_scan.consume_front(&packet);
                self.restored.take(0, &packet);
                self.observe(&packet);
                return Ok(Inbound::Packet(packet));
            }
            if let Some(terminal) = self.terminal.take() {
                return Ok(Inbound::Terminal(terminal));
            }
            self.receive_more().await?;
        }
    }

    /// Expands the next batch window before reading any later startup, relayed or core frame.
    async fn receive_more(&mut self) -> Result<(), SessionError> {
        // Packets restored at spawn can leave room for millions; play needs one window.
        if self.received.is_empty() {
            self.received.shrink_to(RAW_PACKET_WINDOW);
        }
        if let Some(inflight) = &mut self.relaying {
            let replaced = (&mut inflight.response).await.unwrap_or_default();
            let Relaying { body, frame, .. } = self.relaying.take().expect("awaited relay");
            if let Some(replaced) = replaced
                && self
                    .relay
                    .as_ref()
                    .is_some_and(|relay| relay.valid(&replaced))
            {
                self.receive_relayed(body, replaced, frame);
                return Ok(());
            }
            return self.split_batch(body, frame);
        }
        if self.pending_batch.is_some() {
            self.receive_window();
            return Ok(());
        }
        if let Some(batch) = self.startup.pop_front() {
            return self.receive_server_batch(batch, 0);
        }
        if self.ended {
            return Err(SessionFailure::ConnectionClosed.into());
        }
        let next = match poll_fn(|cx| self.poll_next_frame(cx)).await {
            IncomingFrame::Core(next) => next,
            IncomingFrame::Injected(body) => {
                self.receive_relayed(Bytes::new(), body, 0);
                return Ok(());
            }
        };
        let frame = match next {
            Some(Ok(frame)) => frame,
            Some(Err(error)) => return Err(SessionFailure::Transport(error).into()),
            None => return Err(SessionFailure::ConnectionClosed.into()),
        };
        if let Some(body) = crate::session_wire::batch_frame_body(&frame) {
            self.split_frames += 1;
            return self.receive_server_batch(body, self.split_frames);
        }
        self.terminal = Some(
            match crate::session_wire::decode_core_message(frame)
                .map_err(SessionFailure::Transport)?
            {
                CoreMessage::Transfer(transfer) => Terminal::Transfer(transfer),
                CoreMessage::Disconnect(disconnect) => Terminal::Disconnect(disconnect),
                CoreMessage::Handoff(_) | CoreMessage::PackData { .. } | CoreMessage::Batch(_) => {
                    return Err(
                        SessionFailure::Transport(BridgeError::InvalidSessionMessage {
                            reason: "setup message after the handoff",
                        })
                        .into(),
                    );
                }
            },
        );
        self.ended = true;
        Ok(())
    }

    /// Inspects the core terminal retained by read-ahead without consuming or reordering frames.
    /// Startup may abandon preparation on this boundary; play must retain ordinary FIFO delivery.
    pub(crate) fn buffered_startup_terminal(&self) -> Result<Option<Terminal>, SessionError> {
        if let Some(terminal) = &self.terminal {
            return Ok(Some(terminal.clone()));
        }
        let Some(Some(Ok(frame))) = self.ahead.back() else {
            return Ok(None);
        };
        if crate::session_wire::batch_frame_body(frame).is_some() {
            return Ok(None);
        }
        Ok(
            match crate::session_wire::decode_core_message(frame.clone())
                .map_err(SessionFailure::Transport)?
            {
                CoreMessage::Transfer(transfer) => Some(Terminal::Transfer(transfer)),
                CoreMessage::Disconnect(disconnect) => Some(Terminal::Disconnect(disconnect)),
                _ => None,
            },
        )
    }

    pub(crate) fn track_received_batches(&mut self, counter: Arc<AtomicU64>) {
        self.received_batches = Some(counter);
    }

    /// Count each batch at the bridge boundary, before read-ahead or packet decoding.
    fn poll_reader(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BridgeError>>> {
        let next = ready!(Pin::new(&mut self.reader).poll_next(cx));
        if let Some(counter) = &self.received_batches
            && !ends_session(&next)
        {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        Poll::Ready(next)
    }

    /// Alternates ready sources, including upstream frames retained during read-ahead.
    fn poll_next_frame(&mut self, cx: &mut Context<'_>) -> Poll<IncomingFrame> {
        if self.prefer_injected
            && let Some(relay) = &mut self.relay
            && let Poll::Ready(Some(body)) = relay.injected.poll_recv(cx)
        {
            self.prefer_injected = false;
            return Poll::Ready(IncomingFrame::Injected(body));
        }
        let upstream = match self.ahead.pop_front() {
            Some(next) => {
                if let Some(Ok(frame)) = &next {
                    self.ahead_bytes -= frame.len();
                }
                Poll::Ready(next)
            }
            None => self.poll_reader(cx),
        };
        if let Poll::Ready(next) = upstream {
            self.prefer_injected = true;
            return Poll::Ready(IncomingFrame::Core(next));
        }
        if let Some(relay) = &mut self.relay
            && let Poll::Ready(Some(body)) = relay.injected.poll_recv(cx)
        {
            self.prefer_injected = false;
            return Poll::Ready(IncomingFrame::Injected(body));
        }
        Poll::Pending
    }

    /// Queues a relay-produced body in place of the `server` body it replaces, if any, keeping
    /// that body's policy packets and logging malformed relay output instead of ending the session.
    /// The server's own body is queued when its policy and the replacement exceed the batch limit.
    /// Synthetic injections have frame 0 because they have no upstream frame position.
    fn receive_relayed(&mut self, server: Bytes, body: Bytes, frame: u64) {
        let body = crate::server_policy::keep_server_policy(server, body, MAX_SESSION_BATCH_BYTES);
        if let Err(error) = self.split_batch(body, frame) {
            tracing::warn!(%error, "dropping a relayed batch that does not decode");
        }
    }

    /// Startup and live server bodies share the same relay before packet decoding and observation.
    fn receive_server_batch(&mut self, body: Bytes, frame: u64) -> Result<(), SessionError> {
        if let Some(response) = self
            .relay
            .as_ref()
            .and_then(|relay| relay.inbound(&body, self.joining))
        {
            self.relaying = Some(Relaying {
                body,
                frame,
                response,
            });
            return Ok(());
        }
        self.split_batch(body, frame)
    }

    /// Reads core frames ahead of [`Self::recv`], unparsed, until `max_bytes` are held or the core
    /// ends the session, so short preparation or world-admission pauses do not block the core.
    /// Cancelling the wait loses nothing.
    pub(crate) async fn read_ahead(&mut self, max_bytes: usize) {
        while poll_fn(|cx| self.poll_read_ahead_one(max_bytes, cx)).await {}
    }

    /// Stages at most one unparsed reader item, retaining partial frames across cancellation.
    /// Returns false at the shared byte bound or a terminal, error or EOF marker. As with
    /// `read_ahead`, accepting a whole frame may cross the bound by that frame's size.
    pub(crate) fn poll_read_ahead_one(
        &mut self,
        max_bytes: usize,
        cx: &mut Context<'_>,
    ) -> Poll<bool> {
        if self.held_ahead(max_bytes) >= max_bytes
            || self.ended
            || self.ahead.back().is_some_and(ends_session)
        {
            return Poll::Ready(false);
        }
        let next = ready!(self.poll_reader(cx));
        if let Some(Ok(frame)) = &next {
            self.ahead_bytes += frame.len();
        }
        let more = self.held_ahead(max_bytes) < max_bytes && !ends_session(&next);
        self.ahead.push_back(next);
        Poll::Ready(more)
    }

    /// Bytes read before play asked for them, as charged against `max_bytes`. Scanned and
    /// restored packets are both prefixes of the received queue, so the longer one covers the
    /// other. Restored ones leave a quarter free, so a transfer or disconnect behind them is seen.
    fn held_ahead(&self, max_bytes: usize) -> usize {
        let restored = self.restored.bytes.min(max_bytes - max_bytes / 4);
        self.ahead_bytes
            .saturating_add(self.blob_scan.bytes.max(restored))
    }

    /// Puts `packets` back ahead of every unread packet, in their order. The tap has already
    /// seen them and does not see them again. They count toward the read-ahead bound.
    pub(crate) fn prepend(&mut self, packets: Vec<RawPacket>) {
        self.blob_scan = Default::default();
        self.restored.packets += packets.len();
        self.restored.bytes += packets.iter().map(RawPacket::held_bytes).sum::<usize>();
        let mut restored = VecDeque::from(packets);
        restored.append(&mut self.received);
        self.received = restored;
    }

    /// Releases the observed body once decoding and validation have succeeded.
    pub(crate) fn accept_current(&mut self) {
        self.current = None;
    }

    /// Keeps a detached packet's observer view on the same bounded allocation.
    pub(crate) fn compact_current(&mut self, packet: &RawPacket) {
        if let Some(current) = &mut self.current
            && packet.record == Some(current.record)
            && (current.body.as_ptr() != packet.body().as_ptr()
                || current.body.len() != packet.body().len())
        {
            current.body = packet.body().clone();
        }
    }

    /// Returns capture-only correspondence storage when this session records packets.
    pub(crate) fn pick_trace(&self) -> Option<Arc<crate::capture::PickTrace>> {
        self.tap.as_ref()?.pick_trace()
    }

    /// Reports `outcome` for the packet the session is processing: the one [`Self::recv`]
    /// returned last. Only the first report after each delivery counts.
    pub(crate) fn reject_current(&mut self, outcome: PacketOutcome) {
        if let (Some(tap), Some(current)) = (&self.tap, self.current.take()) {
            tap.reject(
                current.record,
                current.packet_id,
                outcome,
                PacketBody::whole(&current.body),
            );
        }
    }

    /// Retains the delivered packet's numeric provenance and makes its observer current.
    fn observe(&mut self, packet: &RawPacket) {
        self.delivered = crate::packet_tap::PacketOrigin {
            trace: packet.trace_position,
            capture_sequence: if self.pick_trace().is_some() {
                packet.record.map_or(0, |record| record.0)
            } else {
                0
            },
        };
        if self.tap.is_none() {
            return;
        }
        self.current = packet.record.map(|record| CurrentPacket {
            record,
            packet_id: packet.id as u32,
            body: packet.body().clone(),
        });
    }

    /// Validates the whole batch before retaining its first window; malformed batches are
    /// reported whole without delivering or recording any of their entries.
    fn split_batch(&mut self, body: Bytes, frame: u64) -> Result<(), SessionError> {
        let len = body.len();
        let packets = decode_batch_body(body, MAX_SESSION_BATCH_BYTES).inspect_err(|_| {
            if let Some(tap) = &self.tap {
                tap.reject_batch(len);
            }
        })?;
        self.pending_batch = Some((frame, 0, packets));
        self.receive_window();
        Ok(())
    }

    /// Expands one bounded window, preserving batch slots and recording each packet once.
    /// Entries with an ID this protocol does not define are recorded as skipped and dropped.
    fn receive_window(&mut self) {
        let Some((frame, slot, packets)) = &mut self.pending_batch else {
            return;
        };
        for _ in 0..RAW_PACKET_WINDOW {
            let Some(entry) = packets.next_entry() else {
                break;
            };
            let index = *slot;
            *slot += 1;
            let mut packet = match entry {
                Ok(packet) => packet,
                Err(unknown) => {
                    self.unknown_packets += 1;
                    skip_unknown(self.tap.as_deref(), &unknown, self.unknown_packets);
                    continue;
                }
            };
            packet.trace_position = (*frame, index);
            if let Some(tap) = &self.tap {
                let record = tap.record(
                    PacketDirection::Clientbound,
                    packet.id as u32,
                    PacketBody::whole(packet.body()),
                );
                packet.record = Some(record);
            }
            self.received.push_back(packet);
        }
        if packets.remaining() == 0 {
            self.pending_batch = None;
        }
    }

    /// Number of well-formed server packets skipped because this protocol does not define their ID.
    pub(crate) const fn unknown_packet_count(&self) -> u64 {
        self.unknown_packets
    }

    /// Writes `packets` as one Batch frame after every send retained before it, resolving once
    /// it is flushed. An empty list sends nothing.
    pub(crate) async fn send(&mut self, packets: &[Packet]) -> Result<(), ProtocolError> {
        if packets.is_empty() {
            return Ok(());
        }
        let Some(frame) = batch_frame(packets) else {
            return Ok(());
        };
        let writer = self.writer.clone();
        self.sending.push_back(InFlightSend {
            write: Mutex::new(Box::pin(async move { writer.send(frame).await })),
        });
        self.drain_send().await
    }

    /// Completes every send retained across cancellation, in order.
    pub(crate) async fn drain_send(&mut self) -> Result<(), ProtocolError> {
        poll_fn(|cx| self.poll_drain_send(cx))
            .await
            .map_err(|error| SessionFailure::Transport(error).into())
    }

    fn poll_drain_send(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BridgeError>> {
        while let Some(front) = self.sending.front_mut() {
            let result = ready!(front.poll(cx));
            self.sending.pop_front();
            if result.is_err() {
                self.sending.clear();
                return Poll::Ready(result);
            }
        }
        Poll::Ready(Ok(()))
    }
}

/// Records an entry whose packet ID this protocol does not define as skipped, warning on the
/// session's first one; `count` includes it.
fn skip_unknown(tap: Option<&dyn PacketTap>, unknown: &UnknownPacket, count: u64) {
    if let Some(tap) = tap {
        let body = PacketBody::whole(&unknown.body);
        let record = tap.record(PacketDirection::Clientbound, unknown.id, body);
        tap.reject(record, unknown.id, PacketOutcome::Skipped, body);
    }
    if count == 1 {
        tracing::warn!(
            packet_id = unknown.id,
            body_len = unknown.body.len(),
            "skipping a server packet with an ID this protocol does not define"
        );
    } else {
        tracing::debug!(
            packet_id = unknown.id,
            count,
            "skipping an unknown packet ID"
        );
    }
}

/// Whether a reader item ends the session: a terminal message, a failure or the close.
fn ends_session(next: &Option<Result<Bytes, BridgeError>>) -> bool {
    !matches!(next, Some(Ok(frame)) if crate::session_wire::batch_frame_body(frame).is_some())
}

/// One Batch frame holding `packets`, each length-prefixed as a Bedrock batch carries it. A
/// packet the codec refuses is logged and left out so the rest still go in order; `None` when
/// none encodes.
pub(crate) fn batch_frame(packets: &[Packet]) -> Option<Bytes> {
    batch_frame_observed(packets, |_, _| {})
}

/// Encodes capture correspondence only for entries the batch encoder successfully appends.
pub(crate) fn batch_frame_with_picks(
    packets: &[Packet],
) -> Option<(Bytes, Vec<crate::packet_tap::PickEntry>)> {
    let mut picks = Vec::new();
    let frame = batch_frame_observed(packets, |packet, entry| {
        picks.push(crate::packet_tap::PickEntry {
            frame: Bytes::copy_from_slice(entry),
            state: packet.pick.as_deref().copied(),
        });
    })?;
    Some((frame, picks))
}

/// Keeps successful encoding and optional capture observation at the same packet boundary.
fn batch_frame_observed(
    packets: &[Packet],
    mut encoded: impl FnMut(&Packet, &[u8]),
) -> Option<Bytes> {
    let mut frame = vec![bridge::contract::KIND_BATCH];
    for packet in packets {
        let start = frame.len();
        match crate::codec::encode_entry(packet, &mut frame) {
            Ok(()) => encoded(packet, &frame[start..]),
            Err(error) => {
                tracing::warn!(packet = ?packet.kind(), %error, "skipping an outbound packet that failed to encode")
            }
        }
    }
    (frame.len() > 1).then(|| Bytes::from(frame))
}

/// Groups the startup packets, which may span many upstream batches, into batch bodies that each
/// stay within the local grouping size and byte bound; a packet larger than the byte bound keeps a
/// body of its own, which is refused as it would be from the server.
fn startup_batches(packets: &[Bytes]) -> Vec<Bytes> {
    let mut batches = Vec::new();
    let mut batch = BytesMut::new();
    let mut count = 0;
    for packet in packets {
        let length = u32::try_from(packet.len()).expect("a frame bounds its packets");
        let entry = varuint32_len(length) + packet.len();
        if count != 0
            && (count == STARTUP_BATCH_PACKETS || batch.len() + entry > MAX_SESSION_BATCH_BYTES)
        {
            batches.push(std::mem::take(&mut batch).freeze());
            count = 0;
        }
        put_entry(&mut batch, packet);
        count += 1;
    }
    if count != 0 {
        batches.push(batch.freeze());
    }
    batches
}

fn varuint32_len(value: u32) -> usize {
    (32 - value.max(1).leading_zeros() as usize).div_ceil(7)
}

#[cfg(test)]
pub(crate) mod tests;

mod blob_intake;

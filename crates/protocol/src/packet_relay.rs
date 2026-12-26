//! An optional trusted relay between the session and the core. It sees every batch body, in the
//! session contract's batch form, before decoding and after encoding, and may inject its own.

use crate::packet_tap::PacketTap;
use crate::session_wire::SessionIdentity;
use bridge::{BridgeError, FrameQueue, FrameWritten};
use bytes::{BufMut, Bytes, BytesMut};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc, oneshot};

/// How often a relay's timed work runs: one client tick.
pub const RELAY_TICK: Duration = Duration::from_millis(50);
/// Injected client-bound bodies waiting for the session to read them.
#[cfg(not(target_arch = "wasm32"))]
const INJECTED_CAPACITY: usize = 64;

/// A batch body is each packet as a varuint32 byte length followed by the encoded packet,
/// header included. Every call may block briefly and is serialized by the session, so the
/// relay observes client batches in the order they are written.
pub trait PacketRelay: Send + Sync {
    /// Begins the session from its identity, the Connect's client data JSON and the startup
    /// packets through StartGame as one body; returns resource packs to add. Runs off the async
    /// runtime, once. These packets subsequently pass through `inbound_startup` in wire order so startup
    /// state and any replacements use the same handler as later server traffic.
    fn start(
        &self,
        identity: &SessionIdentity,
        client_data: &str,
        startup: &[u8],
    ) -> Vec<RelayPack>;
    /// Server bodies through spawn may initialize registries; the host gives them its join budget.
    fn inbound_startup(&self, body: &[u8]) -> Option<Vec<u8>> {
        self.inbound(body)
    }
    /// A server batch body: `None` forwards it, a replacement takes its place and an empty one
    /// drops it.
    fn inbound(&self, body: &[u8]) -> Option<Vec<u8>>;
    /// A client batch body, with the same replacement rules as [`Self::inbound`].
    fn outbound(&self, body: &[u8]) -> Option<Vec<u8>>;
    /// Timed work, about once per [`RELAY_TICK`]; runs off the async runtime.
    fn tick(&self) -> RelayOutput;
    /// Ends the session without waiting for the relay.
    fn stop(&self);
}

/// A resource pack archive the relay adds to the session.
pub struct RelayPack {
    pub archive: Vec<u8>,
    /// Applies above the server's packs rather than below them.
    pub above_server: bool,
}

/// Batch bodies a relay sends on its own; an empty body sends nothing.
#[derive(Default)]
pub struct RelayOutput {
    pub to_client: Vec<u8>,
    pub to_server: Vec<u8>,
}

/// The reader, gated writer and ticker each retain at most one outstanding call.
#[cfg_attr(
    target_arch = "wasm32",
    allow(dead_code, reason = "only native sessions install a relay worker")
)]
enum Call {
    Incoming(Bytes, bool, oneshot::Sender<Option<Bytes>>),
    Outgoing(
        Bytes,
        oneshot::Sender<Option<Bytes>>,
        Arc<OwnedMutexGuard<()>>,
    ),
    #[cfg(not(target_arch = "wasm32"))]
    Tick(oneshot::Sender<RelayOutput>),
}

/// Serializes blocking guest calls in submission order without parking a runtime worker.
#[cfg(not(target_arch = "wasm32"))]
fn serve(relay: Arc<dyn PacketRelay>, requests: std::sync::mpsc::Receiver<Call>) {
    for request in requests {
        match request {
            Call::Incoming(body, startup, reply) => {
                let output = if startup {
                    relay.inbound_startup(&body)
                } else {
                    relay.inbound(&body)
                };
                let _ = reply.send(output.map(Bytes::from));
            }
            Call::Outgoing(body, reply, _gate) => {
                let _ = reply.send(relay.outbound(&body).map(Bytes::from));
            }
            Call::Tick(reply) => {
                let _ = reply.send(relay.tick());
            }
        }
    }
}

/// The relay and the gate that keeps its view of client batches in write order.
struct Shared {
    relay: Arc<dyn PacketRelay>,
    gate: Arc<Mutex<()>>,
    calls: std::sync::mpsc::Sender<Call>,
    active: AtomicBool,
}

impl Shared {
    /// Disables a faulty relay once; all later original batches bypass it.
    fn disable(&self) {
        if self.active.swap(false, Ordering::AcqRel) {
            tracing::warn!("packet relay produced malformed data; packets now pass through");
            self.relay.stop();
        }
    }

    /// Checks synthetic or replacement framing using the session's packet decoder.
    fn valid(&self, body: Bytes) -> bool {
        if crate::raw_packet::decode_batch_body(
            body,
            crate::session_transport::MAX_SESSION_BATCH_BYTES,
        )
        .is_err()
        {
            self.disable();
            return false;
        }
        self.active.load(Ordering::Acquire)
    }
}

/// A relay's final frame, retaining its write-order gate until queue admission.
pub(crate) struct PreparedBatch {
    pub(crate) frame: Bytes,
    pub(crate) replaced: bool,
    _gate: Option<Arc<OwnedMutexGuard<()>>>,
}

/// Writes whole client batch frames to the core, through the relay when one is set.
#[derive(Clone)]
pub(crate) struct BatchWriter {
    frames: FrameQueue,
    relay: Option<Arc<Shared>>,
    tap: Option<Arc<dyn PacketTap>>,
}

impl BatchWriter {
    /// A writer without a relay; frames go straight to the queue.
    pub(crate) fn direct(frames: FrameQueue) -> Self {
        Self {
            frames,
            relay: None,
            tap: None,
        }
    }

    /// Reports every accepted server-bound batch after any relay replacement.
    pub(crate) fn with_tap(mut self, tap: Option<Arc<dyn PacketTap>>) -> Self {
        self.tap = tap;
        self
    }

    /// Whether preparing pick diagnostics can produce capture records.
    pub(crate) fn captures_picks(&self) -> bool {
        self.tap
            .as_ref()
            .is_some_and(|tap| tap.pick_trace().is_some())
    }

    /// Records the final batch body, including batches injected by the relay.
    fn record(&self, frame: &Bytes) {
        if let Some(tap) = &self.tap {
            crate::packet_tap::record_serverbound(tap.as_ref(), frame);
        }
    }

    /// The core connection's frame queue.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(crate) fn queue(&self) -> FrameQueue {
        self.frames.clone()
    }

    /// Writes one Batch frame after every frame accepted before it and resolves once flushed.
    /// A relay sees its body first; a batch it drops resolves at once.
    pub(crate) async fn send(&self, frame: Bytes) -> Result<(), BridgeError> {
        if let Some(written) = self.accept(frame).await? {
            written.await?;
        }
        Ok(())
    }

    /// Accepts one final frame and records it once, retaining the flush ticket across cancellation.
    pub(crate) async fn accept(&self, frame: Bytes) -> Result<Option<FrameWritten>, BridgeError> {
        let Some(prepared) = self.prepare(frame).await else {
            return Ok(None);
        };
        self.accept_prepared(prepared.frame.clone()).await.map(Some)
    }

    /// Runs the relay once, keeping its replacement and FIFO gate separate from capacity waits.
    pub(crate) async fn prepare(&self, frame: Bytes) -> Option<PreparedBatch> {
        let Some(shared) = &self.relay else {
            return Some(PreparedBatch {
                frame,
                replaced: false,
                _gate: None,
            });
        };
        // A cancelled send cannot queue another guest call while this one still runs.
        let gate = Arc::new(Arc::clone(&shared.gate).lock_owned().await);
        if !shared.active.load(Ordering::Acquire) {
            return Some(PreparedBatch {
                frame,
                replaced: false,
                _gate: Some(gate),
            });
        }
        let mut replaced = false;
        let (reply, result) = oneshot::channel();
        let _ = shared
            .calls
            .send(Call::Outgoing(frame.slice(1..), reply, Arc::clone(&gate)));
        let frame = match result.await.unwrap_or_default() {
            None => frame,
            Some(body) => {
                if !shared.valid(body.clone()) {
                    frame
                } else if body.is_empty() {
                    return None;
                } else {
                    replaced = true;
                    batch_frame_from_body(&body)
                }
            }
        };
        Some(PreparedBatch {
            frame,
            replaced,
            _gate: Some(gate),
        })
    }

    /// Admits and records already relayed bytes without invoking the guest again.
    pub(crate) async fn accept_prepared(&self, frame: Bytes) -> Result<FrameWritten, BridgeError> {
        let written = self.frames.accept(frame.clone()).await?;
        self.record(&frame);
        Ok(written)
    }

    /// Admits final relay bytes and associates unchanged packet entries with their frozen picks.
    pub(crate) async fn accept_prepared_picks(
        &self,
        frame: Bytes,
        picks: Vec<crate::packet_tap::PickEntry>,
        replaced: bool,
    ) -> Result<FrameWritten, BridgeError> {
        if picks.is_empty() {
            return self.accept_prepared(frame).await;
        }
        let written = self.frames.accept(frame.clone()).await?;
        if let Some(tap) = &self.tap {
            crate::packet_tap::record_serverbound_picks(tap.as_ref(), &frame, &picks, replaced);
        }
        Ok(written)
    }

    /// Accepts a relay's own server-bound body in write order, without relaying it again.
    #[cfg(not(target_arch = "wasm32"))]
    async fn inject(&self, shared: &Shared, body: &[u8]) -> Result<(), BridgeError> {
        let _gate = shared.gate.lock().await;
        let frame = batch_frame_from_body(body);
        self.frames.accept(frame.clone()).await?;
        self.record(&frame);
        Ok(())
    }
}

/// The session side of a running relay: client-bound injections and the tick task.
pub(crate) struct RelayLink {
    shared: Arc<Shared>,
    pub(crate) injected: mpsc::Receiver<Bytes>,
    ticker: tokio::task::JoinHandle<()>,
}

impl RelayLink {
    /// Starts the tick task on the current runtime and routes `frames` through the relay.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn start(
        relay: Arc<dyn PacketRelay>,
        frames: FrameQueue,
        tap: Option<Arc<dyn PacketTap>>,
    ) -> (Self, BatchWriter) {
        let (calls, requests) = std::sync::mpsc::channel();
        let worker = Arc::clone(&relay);
        let started = std::thread::Builder::new()
            .name("packet-relay".into())
            .spawn(move || serve(worker, requests));
        if let Err(error) = &started {
            tracing::warn!(%error, "packet relay unavailable; packets pass through");
        }
        let shared = Arc::new(Shared {
            calls,
            relay: Arc::clone(&relay),
            gate: Arc::new(Mutex::new(())),
            active: AtomicBool::new(started.is_ok()),
        });
        let writer = BatchWriter {
            frames,
            relay: Some(Arc::clone(&shared)),
            tap,
        };
        let (inject, injected) = mpsc::channel(INJECTED_CAPACITY);
        let ticker = tokio::spawn(run_ticks(Arc::clone(&shared), writer.clone(), inject));
        let link = Self {
            shared,
            injected,
            ticker,
        };
        (link, writer)
    }

    /// Retains the response separately so cancellation never resubmits a server batch.
    pub(crate) fn inbound(
        &self,
        body: &Bytes,
        startup: bool,
    ) -> Option<oneshot::Receiver<Option<Bytes>>> {
        if !self.shared.active.load(Ordering::Acquire) {
            return None;
        }
        let (reply, result) = oneshot::channel();
        self.shared
            .calls
            .send(Call::Incoming(body.clone(), startup, reply))
            .ok()?;
        Some(result)
    }

    /// Rejects malformed replacements before they can consume the original packet.
    pub(crate) fn valid(&self, body: &Bytes) -> bool {
        self.shared.valid(body.clone())
    }
}

impl Drop for RelayLink {
    fn drop(&mut self) {
        self.ticker.abort();
        self.shared.relay.stop();
    }
}

/// Runs the relay's timed work until the session or the core connection ends.
#[cfg(not(target_arch = "wasm32"))]
async fn run_ticks(shared: Arc<Shared>, writer: BatchWriter, inject: mpsc::Sender<Bytes>) {
    let mut interval = tokio::time::interval(RELAY_TICK);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        if !shared.active.load(Ordering::Acquire) {
            return;
        }
        let (reply, result) = oneshot::channel();
        let _ = shared.calls.send(Call::Tick(reply));
        let Ok(output) = result.await else {
            return;
        };
        let to_client = Bytes::from(output.to_client);
        let to_server = Bytes::from(output.to_server);
        if !shared.valid(to_client.clone()) || !shared.valid(to_server.clone()) {
            return;
        }
        if !to_client.is_empty() && inject.send(to_client).await.is_err() {
            return;
        }
        if !to_server.is_empty() && writer.inject(&shared, &to_server).await.is_err() {
            return;
        }
    }
}

/// Starts a relay for a handed-off session off the async runtime and returns its packs.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) async fn start(
    relay: Arc<dyn PacketRelay>,
    identity: SessionIdentity,
    client_data: String,
    startup: &[Bytes],
) -> Vec<RelayPack> {
    let startup = batch_body(startup);
    tokio::task::spawn_blocking(move || relay.start(&identity, &client_data, &startup))
        .await
        .unwrap_or_default()
}

/// Joins packets, each with its header, into one batch body.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn batch_body(packets: &[Bytes]) -> Bytes {
    let mut body = BytesMut::new();
    for packet in packets {
        put_entry(&mut body, packet);
    }
    body.freeze()
}

/// Appends one packet with its varuint32 length prefix, as a batch body carries it.
pub(crate) fn put_entry(body: &mut BytesMut, packet: &[u8]) {
    let mut length = u32::try_from(packet.len()).expect("a frame bounds its packets");
    while length >= 0x80 {
        body.put_u8(length as u8 | 0x80);
        length >>= 7;
    }
    body.put_u8(length as u8);
    body.extend_from_slice(packet);
}

/// One Batch frame carrying `body`.
fn batch_frame_from_body(body: &[u8]) -> Bytes {
    let mut frame = Vec::with_capacity(body.len() + 1);
    frame.push(bridge::contract::KIND_BATCH);
    frame.extend_from_slice(body);
    frame.into()
}

#[cfg(all(test, unix))]
pub(crate) mod tests;

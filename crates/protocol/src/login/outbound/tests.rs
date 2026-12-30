use super::*;
use bedrock_protocol_1_26_70::{packets, wire};
use bytes::Bytes;
use futures::task::noop_waker;
use std::time::Duration;
use tokio::io::{AsyncReadExt, DuplexStream};

type TestSession<R = tokio::io::Empty> = PlaySession<bridge::FramedReader<R>>;

/// Prepares the real bounded FIFO with an explicitly polled socket writer.
fn session() -> (TestSession, DuplexStream, impl Future<Output = ()>) {
    session_reading(tokio::io::empty())
}

/// Prepares [`session`] over `read`, so a test can keep the inbound connection idle.
fn session_reading<R: tokio::io::AsyncRead + Unpin>(
    read: R,
) -> (TestSession<R>, DuplexStream, impl Future<Output = ()>) {
    let (write, peer) = tokio::io::duplex(128 * 1024);
    let (reader, frames, writer) =
        bridge::tasks::prepare_connection(read, write, bridge::FrameLimits::CLIENT);
    let transport = crate::session_transport::SessionTransport::new(reader, frames, &[]);
    (
        PlaySession::new(transport, Some(crate::ClientBlobCache::default()), 1, false),
        peer,
        writer,
    )
}

/// Classifies one real cached candidate through the receive-side prefetch owner.
async fn classify<R: tokio::io::AsyncRead + Unpin>(
    session: &mut TestSession<R>,
    hash: u64,
    x: i32,
) {
    let mut packet = crate::login::tests::cached_level_chunk(vec![hash]);
    packet.chunk_position.x = wire::ZigZag32(x);
    session.pending_blob_prefetch = Some((Packet::new(packet), 32));
    session.finish_blob_prefetch().await.unwrap();
}

/// Polls a future once without giving the writer implicit progress or reading a clock.
fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    let waker = noop_waker();
    future.poll(&mut Context::from_waker(&waker))
}

/// Reads one whole bridge frame already flushed by the explicitly polled writer.
async fn read_frame(peer: &mut DuplexStream) -> Bytes {
    let size = peer.read_u32().await.unwrap();
    let mut frame = vec![0; size as usize];
    peer.read_exact(&mut frame).await.unwrap();
    frame.into()
}

/// Decodes the real protocol batch without assuming a particular encoded packet layout.
fn decode(frame: Bytes) -> Vec<Packet> {
    let body = crate::session_wire::batch_frame_body(&frame).expect("batch frame");
    crate::raw_packet::decode_batch_body(body, crate::session_transport::MAX_SESSION_BATCH_BYTES)
        .unwrap()
        .map(|raw| raw.decode().unwrap())
        .collect()
}

/// Produces an ordinary packet whose presence must survive status retirement.
fn ordinary() -> Packet {
    Packet::new(packets::SetTime {
        time: wire::ZigZag32(7),
    })
}

/// Places a decoded raw packet ahead of the fixture's reader through the real ingress FIFO.
fn queue_packet<R: tokio::io::AsyncRead + Unpin>(session: &mut TestSession<R>, packet: Packet) {
    let frame = crate::session_transport::batch_frame(&[packet]).unwrap();
    let body = crate::session_wire::batch_frame_body(&frame).unwrap();
    let raw = crate::raw_packet::decode_batch_body(
        body,
        crate::session_transport::MAX_SESSION_BATCH_BYTES,
    )
    .unwrap();
    session.transport.prepend(raw.collect());
}

#[tokio::test]
async fn ordinary_frames_do_not_drain_and_status_only_opportunities_combine_classifications() {
    let (mut session, mut peer, writer) = session();
    classify(&mut session, 1, 0).await;
    classify(&mut session, 2, 1).await;
    let mut outbound = session.outbound().unwrap();
    let mut writer = std::pin::pin!(writer);
    {
        let mut send = std::pin::pin!(outbound.send_batch(vec![ordinary()], None));
        assert!(poll_once(send.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
    }
    let frame = decode(read_frame(&mut peer).await);
    assert_eq!(frame.len(), 1);
    assert!(matches!(*frame[0].data, packets::Packet::SetTime(_)));
    {
        let mut send = std::pin::pin!(outbound.send_batch(Vec::new(), Some(Moment::default())));
        assert!(poll_once(send.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
    }
    let frame = decode(read_frame(&mut peer).await);
    assert_eq!(frame.len(), 1);
    let packets::Packet::ClientCacheBlobStatus(status) = &*frame[0].data else {
        panic!("status")
    };
    assert_eq!(status.missing_ids, [wire::U64LE(1), wire::U64LE(2)]);
    assert!(status.found_ids.is_empty());
    outbound
        .send_batch(
            Vec::new(),
            Some(Moment::from_elapsed(Duration::from_secs(1))),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn reset_before_acceptance_retires_only_status_and_preserves_the_ordinary_batch() {
    let (mut session, mut peer, writer) = session();
    let frames = session.transport.frame_queue();
    let mut fillers = 0;
    loop {
        let mut accept = std::pin::pin!(frames.accept(Bytes::from_static(b"filler")));
        match poll_once(accept.as_mut()) {
            Poll::Ready(Ok(_)) => fillers += 1,
            Poll::Pending => break,
            Poll::Ready(Err(error)) => panic!("{error}"),
        }
    }
    classify(&mut session, 1, 0).await;
    let mut outbound = session.outbound().unwrap();
    {
        let mut send =
            std::pin::pin!(outbound.send_batch(vec![ordinary()], Some(Moment::default())));
        assert!(poll_once(send.as_mut()).is_pending());
    }
    session.reset_blob_cache_pending();
    classify(&mut session, 2, 1).await;
    let mut writer = std::pin::pin!(writer);
    assert!(poll_once(writer.as_mut()).is_pending());
    for _ in 0..fillers {
        assert_eq!(read_frame(&mut peer).await, b"filler"[..]);
    }
    {
        let mut resume = std::pin::pin!(outbound.send_batch(Vec::new(), None));
        assert!(poll_once(resume.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        assert!(matches!(poll_once(resume.as_mut()), Poll::Ready(Ok(()))));
    }
    let frame = decode(read_frame(&mut peer).await);
    assert_eq!(frame.len(), 1);
    assert!(matches!(*frame[0].data, packets::Packet::SetTime(_)));
    {
        let mut send = std::pin::pin!(outbound.send_batch(Vec::new(), Some(Moment::default())));
        assert!(poll_once(send.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
    }
    let frame = decode(read_frame(&mut peer).await);
    let packets::Packet::ClientCacheBlobStatus(status) = &*frame[0].data else {
        panic!("status")
    };
    assert_eq!(status.missing_ids, [wire::U64LE(2)]);
}

/// Waits for the asynchronous guest while keeping the socket writer paused.
#[cfg(unix)]
async fn finish_guest(outbound: &mut PlayOutbound) {
    poll_fn(|cx| {
        let pending = outbound.pending.front_mut().expect("retained send");
        assert!(
            pending
                .poll(&outbound.writer, &outbound.cache_status, cx)
                .is_pending()
        );
        if matches!(pending.state, BatchState::Preparing(_)) {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn reset_before_acceptance_preserves_the_first_relay_replacement() {
    use crate::packet_relay::tests::{FakeRelay, body};
    use crate::session_transport::tests::RecordingTap;
    use std::sync::Arc;

    for replace in [false, true] {
        let (mut session, mut peer, writer) = session();
        let relay = Arc::new(FakeRelay::default());
        if replace {
            relay.state().outbound_replies = [Some(body(&[42])), Some(body(&[99]))].into();
        }
        let tap = Arc::new(RecordingTap::default());
        session.transport = session.transport.with_tap(Some(tap.clone()));
        session.transport.set_relay(relay.clone());
        let frames = session.transport.frame_queue();
        let mut fillers = 0;
        loop {
            let mut accept = std::pin::pin!(frames.accept(Bytes::from_static(b"filler")));
            match poll_once(accept.as_mut()) {
                Poll::Ready(Ok(_)) => fillers += 1,
                Poll::Pending => break,
                Poll::Ready(Err(error)) => panic!("{error}"),
            }
        }
        classify(&mut session, 1, 0).await;
        let mut outbound = session.outbound().unwrap();
        {
            let mut send =
                std::pin::pin!(outbound.send_batch(vec![ordinary()], Some(Moment::default())));
            assert!(poll_once(send.as_mut()).is_pending());
        }
        finish_guest(&mut outbound).await;
        assert_eq!(relay.state().outbound.len(), 1);
        session.reset_blob_cache_pending();
        // Repeated epoch changes must neither replay the guest nor discard its replacement.
        for _ in 0..2 {
            {
                let mut resume = std::pin::pin!(outbound.send_batch(Vec::new(), None));
                assert!(poll_once(resume.as_mut()).is_pending());
            }
            session.reset_blob_cache_pending();
        }
        assert_eq!(relay.state().outbound.len(), 1);
        let mut writer = std::pin::pin!(writer);
        assert!(poll_once(writer.as_mut()).is_pending());
        for _ in 0..fillers {
            assert_eq!(read_frame(&mut peer).await, b"filler"[..]);
        }
        {
            let mut resume = std::pin::pin!(outbound.send_batch(Vec::new(), None));
            assert!(poll_once(resume.as_mut()).is_pending());
            assert!(poll_once(writer.as_mut()).is_pending());
            assert!(matches!(poll_once(resume.as_mut()), Poll::Ready(Ok(()))));
        }
        let packets = decode(read_frame(&mut peer).await);
        assert_eq!(packets.len(), 1);
        let expected = if replace { 42 } else { 7 };
        assert!(
            matches!(&*packets[0].data, packets::Packet::SetTime(time) if time.time.0 == expected)
        );
        assert_eq!(relay.state().outbound.len(), 1);
        assert_eq!(tap.events().len(), 1);
    }
}

#[tokio::test]
async fn cancelled_accepted_batches_flush_once_and_later_classifications_follow_the_epoch() {
    for rotate in [false, true] {
        let (mut session, mut peer, writer) = session();
        classify(&mut session, 1, 0).await;
        let mut outbound = session.outbound().unwrap();
        {
            let mut send =
                std::pin::pin!(outbound.send_batch(vec![ordinary()], Some(Moment::default())));
            assert!(poll_once(send.as_mut()).is_pending());
        }
        classify(&mut session, 9, 1).await;
        if rotate {
            session.reset_blob_cache_pending();
        }
        classify(&mut session, 2, 2).await;
        let mut writer = std::pin::pin!(writer);
        assert!(poll_once(writer.as_mut()).is_pending());
        outbound.send_batch(Vec::new(), None).await.unwrap();
        let frame = decode(read_frame(&mut peer).await);
        assert_eq!(frame.len(), 2);
        assert!(matches!(*frame[0].data, packets::Packet::SetTime(_)));
        let packets::Packet::ClientCacheBlobStatus(status) = &*frame[1].data else {
            panic!("status")
        };
        assert_eq!(status.missing_ids, [wire::U64LE(1)]);
        {
            let mut send = std::pin::pin!(outbound.send_batch(
                Vec::new(),
                Some(Moment::from_elapsed(Duration::from_secs(1)))
            ));
            assert!(poll_once(send.as_mut()).is_pending());
            assert!(poll_once(writer.as_mut()).is_pending());
            assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
        }
        let frame = decode(read_frame(&mut peer).await);
        assert_eq!(frame.len(), 1);
        let packets::Packet::ClientCacheBlobStatus(status) = &*frame[0].data else {
            panic!("status")
        };
        let expected = if rotate {
            vec![wire::U64LE(2)]
        } else {
            vec![wire::U64LE(9), wire::U64LE(2)]
        };
        assert_eq!(status.missing_ids, expected);
        outbound.send_batch(Vec::new(), None).await.unwrap();
    }
}

#[tokio::test]
async fn cancelled_accepted_write_reports_writer_failure_on_resume() {
    let (mut session, _peer, writer) = session();
    classify(&mut session, 1, 0).await;
    let mut outbound = session.outbound().unwrap();
    {
        let mut send =
            std::pin::pin!(outbound.send_batch(vec![ordinary()], Some(Moment::default())));
        assert!(poll_once(send.as_mut()).is_pending());
    }
    drop(writer);
    assert!(outbound.send_batch(Vec::new(), None).await.is_err());
}

#[tokio::test]
async fn full_status_intake_keeps_the_next_prefetch_unclassified_across_cancellation() {
    let (mut session, _peer, _writer) = session();
    let cache = session.blob_cache.as_ref().unwrap().cache().clone();
    let hit = cache.insert(b"ready").unwrap();
    let hashes: Vec<_> = (0..crate::MAX_CLIENT_BLOB_HASHES_PER_PACKET as u64).collect();
    assert!(!hashes.contains(&hit));
    let seed = crate::BlobCacheResolver::new(cache.clone())
        .accept_cached_packet(Packet::new(crate::login::tests::cached_level_chunk(
            hashes.clone(),
        )))
        .unwrap();
    for _ in (0..crate::MAX_CLIENT_BLOB_PENDING_BYTES / size_of::<u64>()).step_by(hashes.len()) {
        session.cache_status.lock().unwrap().push(seed.clone());
    }
    session.pending_blob_prefetch = Some((
        Packet::new(crate::login::tests::cached_level_chunk(vec![hit])),
        32,
    ));
    for _ in 0..2 {
        let mut receive = std::pin::pin!(session.recv_world_ingress_with_blob_cache(0));
        assert!(poll_once(receive.as_mut()).is_pending());
    }
    assert_eq!(session.blob_cache_stats().hashes_classified, 0);
    let selected = session
        .cache_status
        .lock()
        .unwrap()
        .select(Moment::default())
        .unwrap();
    assert_eq!(
        selected.missing_ids,
        hashes.into_iter().map(wire::U64LE).collect::<Vec<_>>()
    );
    {
        let mut receive = std::pin::pin!(session.recv_world_ingress_with_blob_cache(0));
        assert!(matches!(
            poll_once(receive.as_mut()),
            Poll::Ready(Ok(crate::login::WorldIngress::LevelChunk(_, _)))
        ));
    }
    assert_eq!(session.blob_cache_stats().hashes_classified, 1);
}

#[tokio::test]
async fn fast_transfer_arming_preserves_hits_and_confirmed_candidates_retire_them() {
    for candidate_cached in [None, Some(false), Some(true)] {
        let (mut session, mut peer, writer) = session();
        let cache = session.blob_cache.as_ref().unwrap().cache().clone();
        let old = cache.insert(b"old").unwrap();
        let new = cache.insert(b"new").unwrap();
        classify(&mut session, old, 0).await;
        assert!(session.blob_cache.as_mut().unwrap().pop_ready().is_some());
        assert_eq!(session.blob_cache_stats().pending_transactions, 0);
        session.arm_blob_cache_reset_for_fast_transfer();
        if let Some(cached) = candidate_cached {
            let mut candidate = crate::login::tests::cached_level_chunk(vec![new]);
            candidate.chunk_position.x = wire::ZigZag32(1);
            candidate.cache_enabled = cached;
            queue_packet(&mut session, Packet::new(candidate));
            let mut receive = std::pin::pin!(session.recv_world_ingress_with_blob_cache(0));
            assert!(matches!(
                poll_once(receive.as_mut()),
                Poll::Ready(Ok(crate::login::WorldIngress::LevelChunk(_, _)))
            ));
        }
        let mut outbound = session.outbound().unwrap();
        let mut writer = std::pin::pin!(writer);
        let mut send = std::pin::pin!(outbound.send_batch(Vec::new(), Some(Moment::default())));
        if candidate_cached == Some(false) {
            assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
        } else {
            assert!(poll_once(send.as_mut()).is_pending());
            assert!(poll_once(writer.as_mut()).is_pending());
            assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
            let frame = decode(read_frame(&mut peer).await);
            let packets::Packet::ClientCacheBlobStatus(status) = &*frame[0].data else {
                panic!("status")
            };
            assert!(status.missing_ids.is_empty());
            assert_eq!(
                status.found_ids,
                [wire::U64LE(if candidate_cached.is_some() {
                    new
                } else {
                    old
                })]
            );
        }
    }
}

#[tokio::test]
async fn dimension_and_terminal_boundaries_retire_queued_hit_only_status() {
    for terminal in [false, true] {
        let (mut session, _peer, _writer) = session();
        let hash = session
            .blob_cache
            .as_ref()
            .unwrap()
            .cache()
            .insert(b"hit")
            .unwrap();
        classify(&mut session, hash, 0).await;
        assert!(session.blob_cache.as_mut().unwrap().pop_ready().is_some());
        if terminal {
            assert!(
                session
                    .absorb_terminal(crate::session_transport::Terminal::Disconnect(
                        crate::session_wire::SessionDisconnect {
                            reason: 0,
                            message: String::new(),
                            filtered_message: String::new(),
                            hide_screen: true,
                        }
                    ))
                    .unwrap()
            );
        } else {
            queue_packet(
                &mut session,
                Packet::new(packets::ChangeDimension::default()),
            );
            let mut receive = std::pin::pin!(session.recv_world_ingress_with_blob_cache(0));
            assert!(matches!(
                poll_once(receive.as_mut()),
                Poll::Ready(Ok(crate::login::WorldIngress::Event(
                    crate::WorldEvent::ChangeDimension(_)
                )))
            ));
        }
        let mut outbound = session.outbound().unwrap();
        let mut send = std::pin::pin!(outbound.send_batch(Vec::new(), Some(Moment::default())));
        assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
    }
}

/// Detached sends must retain the reactor replacement and its single flush across cancellation.
#[cfg(unix)]
#[tokio::test]
async fn relay_replacements_survive_cancelled_outbound_flushes() {
    use crate::packet_relay::tests::{FakeRelay, body};
    use crate::session_transport::tests::RecordingTap;
    use std::sync::Arc;
    let (mut session, mut peer, writer) = session();
    let relay = Arc::new(FakeRelay::default());
    relay.state().outbound_replies.push_back(Some(body(&[42])));
    let tap = Arc::new(RecordingTap::default());
    session.transport = session.transport.with_tap(Some(tap.clone()));
    session.transport.set_relay(relay.clone());
    let mut outbound = session.outbound().unwrap();
    {
        let mut send = std::pin::pin!(outbound.send_batch(vec![ordinary()], None));
        assert!(poll_once(send.as_mut()).is_pending());
    }
    finish_guest(&mut outbound).await;
    assert_eq!(relay.state().outbound.len(), 1);
    let mut writer = std::pin::pin!(writer);
    assert!(poll_once(writer.as_mut()).is_pending());
    outbound.send_batch(Vec::new(), None).await.unwrap();
    let packets = decode(read_frame(&mut peer).await);
    assert!(matches!(&*packets[0].data, packets::Packet::SetTime(time) if time.time.0 == 42));
    assert_eq!(relay.state().outbound.len(), 1);
    assert_eq!(
        tap.events().len(),
        1,
        "only the accepted replacement is recorded"
    );
}

/// A capture tap exercises the real sender without a disk writer or account state.
struct PickCaptureTap {
    trace: std::sync::Arc<crate::capture::PickTrace>,
    capture: Mutex<crate::capture::CaptureWriter<Vec<u8>>>,
    sequence: std::sync::atomic::AtomicU64,
}

impl PickCaptureTap {
    /// Starts a numeric-only in-memory capture using the current protocol and format.
    fn new() -> Self {
        Self {
            trace: std::sync::Arc::default(),
            capture: Mutex::new(
                crate::capture::CaptureWriter::new(
                    Vec::new(),
                    crate::capture::CaptureHeader {
                        protocol_version: crate::PROTOCOL_VERSION,
                        started_unix_ms: 0,
                    },
                )
                .unwrap(),
            ),
            sequence: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Records a packet and optional pick under the same deterministic sequence and timestamp.
    fn record_pick(
        &self,
        direction: crate::packet_tap::PacketDirection,
        packet_id: u32,
        body: crate::packet_tap::PacketBody<'_>,
        state: Option<crate::capture::PickState>,
    ) -> crate::packet_tap::PacketRecordId {
        let sequence = self
            .sequence
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let packet = crate::capture::CaptureRecord::Packet {
            sequence,
            direction,
            packet_id,
            elapsed_us: 0,
            body: Bytes::copy_from_slice(body.as_slice()),
        };
        let pick = state.map(|state| crate::capture::CaptureRecord::Pick {
            packet_sequence: sequence,
            elapsed_us: 0,
            state,
        });
        self.capture
            .lock()
            .unwrap()
            .write_pair(&packet, pick.as_ref())
            .unwrap();
        crate::packet_tap::PacketRecordId(sequence)
    }
}

impl crate::packet_tap::PacketTap for PickCaptureTap {
    fn record(
        &self,
        direction: crate::packet_tap::PacketDirection,
        packet_id: u32,
        body: crate::packet_tap::PacketBody<'_>,
    ) -> crate::packet_tap::PacketRecordId {
        self.record_pick(direction, packet_id, body, None)
    }
    fn record_with_pick(
        &self,
        direction: crate::packet_tap::PacketDirection,
        packet_id: u32,
        body: crate::packet_tap::PacketBody<'_>,
        state: crate::capture::PickState,
    ) -> crate::packet_tap::PacketRecordId {
        self.record_pick(direction, packet_id, body, Some(state))
    }
    fn pick_trace(&self) -> Option<std::sync::Arc<crate::capture::PickTrace>> {
        Some(self.trace.clone())
    }
    fn reject(
        &self,
        _: crate::packet_tap::PacketRecordId,
        _: u32,
        _: crate::packet_tap::PacketOutcome,
        _: crate::packet_tap::PacketBody<'_>,
    ) {
    }
    fn reject_batch(&self, _: usize) {}
}

#[tokio::test]
async fn sent_attacks_and_mouseovers_keep_their_matching_frozen_picks_once() {
    let (mut session, mut peer, writer) = session();
    let tap = std::sync::Arc::new(PickCaptureTap::new());
    session.transport = session.transport.with_tap(Some(tap.clone()));
    let mut outbound = session.outbound().unwrap();
    let state = crate::capture::PickState {
        target: 42,
        hit: [0.0, 1.0, -2.0],
        pick_frame: [1, 10],
        press_frame: [1, 11],
        transaction_frame: [1, 12],
        ..Default::default()
    };
    let attack = captured_attack(state);
    let mut hover = crate::entity_hover_packet(Some((state.target, state.hit)));
    hover.capture_pick(state);
    let mut writer = std::pin::pin!(writer);
    {
        let mut send = std::pin::pin!(outbound.send_batch(
            vec![
                crate::session_transport::tests::unencodable_packet(),
                attack,
                ordinary(),
                hover
            ],
            None
        ));
        assert!(poll_once(send.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        assert!(matches!(poll_once(send.as_mut()), Poll::Ready(Ok(()))));
    }
    outbound.send_batch(Vec::new(), None).await.unwrap();
    let decoded = decode(read_frame(&mut peer).await);
    assert!(crate::is_actor_attack(&decoded[0]));
    assert_eq!(decoded.len(), 3);
    drop(outbound);
    drop(session);
    let capture = std::sync::Arc::try_unwrap(tap)
        .ok()
        .unwrap()
        .capture
        .into_inner()
        .unwrap()
        .into_inner();
    let file = crate::capture::read_capture(Bytes::from(capture)).unwrap();
    assert!(matches!(&file.records[..], [
        crate::capture::CaptureRecord::Packet { sequence: 1, .. },
        crate::capture::CaptureRecord::Pick { packet_sequence: 1, state: first, .. },
        crate::capture::CaptureRecord::Packet { sequence: 2, .. },
        crate::capture::CaptureRecord::Packet { sequence: 3, .. },
        crate::capture::CaptureRecord::Pick { packet_sequence: 3, state: last, .. },
    ] if *first == state && *last == state));
}

/// Builds a real actor transaction with capture metadata outside its wire payload.
fn captured_attack(state: crate::capture::PickState) -> Packet {
    let stack = crate::NetworkItemStack::empty();
    let mut packet = crate::use_actor_packet(crate::ActorUseRequest {
        actor_runtime_id: state.target,
        action: crate::ActorUseAction::Attack,
        selected_slot: 0,
        selected_item: crate::VerifiedNetworkItemStack::try_new(stack.clone(), stack.nbt_digest)
            .unwrap(),
        player_position: state.eye,
        hit_position: state.hit,
    })
    .unwrap();
    packet.capture_pick(state);
    packet
}

#[test]
fn relay_replacements_do_not_guess_between_identical_packet_producers() {
    let first = crate::capture::PickState {
        target: 42,
        press_frame: [1, 10],
        ..Default::default()
    };
    let second = crate::capture::PickState {
        press_frame: [1, 11],
        ..first
    };
    for (replaced, second_state) in [
        (false, Some(second)),
        (true, Some(second)),
        (false, None),
        (true, None),
    ] {
        let tap = PickCaptureTap::new();
        let mut other = captured_attack(second);
        if second_state.is_none() {
            other.pick = None;
        }
        let packets = [captured_attack(first), other];
        let original = crate::session_transport::batch_frame(&packets).unwrap();
        let picks = wire::Frames::new(original.slice(1..), usize::MAX)
            .zip([Some(first), second_state])
            .map(|(entry, state)| crate::packet_tap::PickEntry {
                frame: entry.unwrap().frame().clone(),
                state,
            })
            .collect::<Vec<_>>();
        let output = if replaced {
            crate::session_transport::batch_frame(&packets[1..]).unwrap()
        } else {
            original
        };
        crate::packet_tap::record_serverbound_picks(&tap, &output, &picks, replaced);
        let bytes = tap.capture.into_inner().unwrap().into_inner();
        let file = crate::capture::read_capture(Bytes::from(bytes)).unwrap();
        let states = file
            .records
            .iter()
            .filter_map(|record| match record {
                crate::capture::CaptureRecord::Pick { state, .. } => Some(*state),
                _ => None,
            })
            .collect::<Vec<_>>();
        if replaced {
            assert!(states.is_empty());
            assert_eq!(file.records.len(), 1);
        } else {
            let expected = [Some(first), second_state]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            assert_eq!(states, expected);
            assert_eq!(file.records.len(), 2 + expected.len());
        }
    }
}

/// Only a flushed initialization for this player can release the join hold.
#[cfg(unix)]
#[tokio::test]
async fn startup_recovery_requires_the_relay_to_forward_initialization() {
    use crate::packet_relay::tests::{FakeRelay, body};
    use std::sync::Arc;

    let completion = |id| {
        let packets = crate::login::startup::loading_finished(id);
        crate::session_transport::batch_frame(&packets).unwrap()[1..].to_vec()
    };
    for (replacement, sent) in [
        (Vec::new(), false),
        (body(&[42]), false),
        (completion(2), false),
        (completion(1), true),
    ] {
        let (mut session, mut peer, writer) = session();
        let relay = Arc::new(FakeRelay::default());
        relay.state().outbound_replies = [None, Some(replacement.clone())].into();
        session.transport.set_relay(relay);
        classify(&mut session, 1, 0).await;
        let mut outbound = session.outbound().unwrap();
        let writer = tokio::spawn(writer);
        let start = Moment::default();
        outbound.send_batch(vec![], Some(start)).await.unwrap();
        read_frame(&mut peer).await;
        let expiry = start
            .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
            .unwrap();
        outbound
            .send_batch(vec![ordinary()], Some(expiry))
            .await
            .unwrap();
        assert_eq!(outbound.initialization_pending(), !sent);
        if !replacement.is_empty() {
            assert_eq!(&read_frame(&mut peer).await[1..], replacement);
        }
        assert!(poll_once(std::pin::pin!(read_frame(&mut peer))).is_pending());
        assert_eq!(initializes(&outbound.take_finish_loading()), !sent);
        writer.abort();
    }
}

#[tokio::test]
async fn cancelled_startup_recovery_waits_for_the_original_flush() {
    let (mut session, mut peer, writer) = session();
    classify(&mut session, 1, 0).await;
    let mut outbound = session.outbound().unwrap();
    let mut writer = std::pin::pin!(writer);
    let start = Moment::default();
    {
        let mut send = std::pin::pin!(outbound.send_batch(vec![], Some(start)));
        assert!(poll_once(send.as_mut()).is_pending());
        assert!(poll_once(writer.as_mut()).is_pending());
        send.await.unwrap();
    }
    read_frame(&mut peer).await;
    let expiry = start
        .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
        .unwrap();
    {
        let mut send = std::pin::pin!(outbound.send_batch(vec![], Some(expiry)));
        assert!(poll_once(send.as_mut()).is_pending());
    }
    assert!(outbound.initialization_pending());
    assert!(outbound.take_finish_loading().is_empty());
    assert!(poll_once(writer.as_mut()).is_pending());
    outbound.send_batch(vec![], None).await.unwrap();
    assert!(!outbound.initialization_pending());
    assert!(initializes(&decode(read_frame(&mut peer).await)));
    assert!(poll_once(std::pin::pin!(read_frame(&mut peer))).is_pending());
}

#[tokio::test]
async fn unanswered_startup_column_initializes_once_and_keeps_late_terrain() {
    let (mut session, mut peer, writer) = session();
    let body = Bytes::from_static(b"biome");
    let hash = crate::client_blob_hash(&body);
    classify(&mut session, hash, 2).await;
    let mut outbound = session.outbound().unwrap();
    let writer = tokio::spawn(writer);
    let start = Moment::from_elapsed(Duration::from_secs(30));
    outbound.send_batch(vec![], Some(start)).await.unwrap();
    let status = decode(read_frame(&mut peer).await);
    assert!(
        matches!(&*status[0].data, packets::Packet::ClientCacheBlobStatus(s) if s.missing_ids == [wire::U64LE(hash)])
    );
    let later = start
        .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
        .unwrap();
    let before = Moment::from_elapsed(later.elapsed_from_origin() - Duration::from_nanos(1));
    outbound
        .send_batch(vec![ordinary()], Some(before))
        .await
        .unwrap();
    assert_eq!(decode(read_frame(&mut peer).await).len(), 1);
    assert!(outbound.initialization_pending());
    outbound
        .send_batch(vec![ordinary()], Some(later))
        .await
        .unwrap();
    assert!(!outbound.initialization_pending());
    let frame = decode(read_frame(&mut peer).await);
    assert_eq!(frame.len(), 3);
    assert!(matches!(*frame[0].data, packets::Packet::SetTime(_)));
    assert!(matches!(
        *frame[1].data,
        packets::Packet::ServerboundLoadingScreen(_)
    ));
    assert!(
        matches!(&*frame[2].data, packets::Packet::SetLocalPlayerAsInitialized(p) if p.player_id.0 == 1)
    );
    assert!(outbound.take_finish_loading().is_empty());
    queue_packet(&mut session, blob_response(body));
    let crate::WorldEvent::LevelChunk(column) = session.recv_world_event(0).await.unwrap() else {
        panic!("late terrain was lost");
    };
    assert_eq!(column.x, 2);
    assert_eq!(session.blob_cache_stats().pending_transactions, 0);
    writer.abort();
}

fn blob_response(body: Bytes) -> Packet {
    Packet::new(packets::ClientCacheMissResponse {
        missing_blobs: vec![bedrock_protocol_1_26_70::types::MissingBlobData {
            blob_id: wire::U64LE(crate::client_blob_hash(&body)),
            blob_data: body,
        }],
    })
}

#[tokio::test]
async fn answered_startup_column_leaves_initialization_to_presentation() {
    let (mut session, mut peer, writer) = session();
    let writer = tokio::spawn(writer);
    let mut outbound = session.outbound().unwrap();
    let body = Bytes::from_static(b"biome");
    classify(&mut session, crate::client_blob_hash(&body), 2).await;
    let start = Moment::from_elapsed(Duration::from_secs(30));
    outbound.send_batch(vec![], Some(start)).await.unwrap();
    let status = decode(read_frame(&mut peer).await);
    assert!(matches!(
        *status[0].data,
        packets::Packet::ClientCacheBlobStatus(_)
    ));
    queue_packet(&mut session, blob_response(body));
    assert!(matches!(
        session.recv_world_event(0).await.unwrap(),
        crate::WorldEvent::LevelChunk(_)
    ));
    classify(&mut session, 42, 3).await;
    for seconds in [10, 20] {
        let later = start.checked_add(Duration::from_secs(seconds)).unwrap();
        outbound
            .send_batch(vec![ordinary()], Some(later))
            .await
            .unwrap();
        assert!(!initializes(&decode(read_frame(&mut peer).await)));
    }
    assert_eq!(outbound.take_finish_loading().len(), 2);
    writer.abort();
}

#[tokio::test]
async fn partial_startup_answer_still_initializes_after_the_recovery_interval() {
    let (inbound, _server) = tokio::io::duplex(1024);
    let (mut session, mut peer, writer) = session_reading(inbound);
    let writer = tokio::spawn(writer);
    let mut outbound = session.outbound().unwrap();
    let body = Bytes::from_static(b"biome");
    let column = crate::login::tests::cached_level_chunk(vec![42, crate::client_blob_hash(&body)]);
    session.pending_blob_prefetch = Some((Packet::new(column), 32));
    session.finish_blob_prefetch().await.unwrap();
    let start = Moment::from_elapsed(Duration::from_secs(30));
    outbound.send_batch(vec![], Some(start)).await.unwrap();
    decode(read_frame(&mut peer).await);
    queue_packet(&mut session, blob_response(body));
    assert!(poll_once(std::pin::pin!(session.recv_world_event(0))).is_pending());
    let stats = session.blob_cache_stats();
    assert_eq!((stats.admitted_blobs, stats.pending_transactions), (1, 1));
    let later = start
        .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
        .unwrap();
    outbound
        .send_batch(vec![ordinary()], Some(later))
        .await
        .unwrap();
    assert!(initializes(&decode(read_frame(&mut peer).await)));
    writer.abort();
}

#[tokio::test]
async fn a_completed_distant_column_restarts_the_wait_for_a_withheld_column() {
    let (inbound, _server) = tokio::io::duplex(1024);
    let (mut session, mut peer, writer) = session_reading(inbound);
    let writer = tokio::spawn(writer);
    let mut outbound = session.outbound().unwrap();
    let body = Bytes::from_static(b"biome");
    classify(&mut session, 41, 2).await;
    classify(&mut session, crate::client_blob_hash(&body), 3).await;
    let start = Moment::from_elapsed(Duration::from_secs(30));
    outbound.send_batch(vec![], Some(start)).await.unwrap();
    decode(read_frame(&mut peer).await);
    queue_packet(&mut session, blob_response(body));
    let _ = poll_once(std::pin::pin!(session.recv_world_event(0)));
    let stats = session.blob_cache_stats();
    assert_eq!((stats.admitted_blobs, stats.pending_transactions), (1, 1));
    let answered = start.checked_add(Duration::from_secs(1)).unwrap();
    let expiry = answered
        .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
        .unwrap();
    let before = Moment::from_elapsed(expiry.elapsed_from_origin() - Duration::from_nanos(1));
    for (at, expected) in [(answered, false), (before, false), (expiry, true)] {
        outbound
            .send_batch(vec![ordinary()], Some(at))
            .await
            .unwrap();
        assert_eq!(initializes(&decode(read_frame(&mut peer).await)), expected);
    }
    writer.abort();
}

#[tokio::test]
async fn dimension_reset_restarts_the_startup_wait_for_destination_terrain() {
    let (mut session, mut peer, writer) = session();
    let writer = tokio::spawn(writer);
    let mut outbound = session.outbound().unwrap();
    classify(&mut session, 41, 2).await;
    let start = Moment::from_elapsed(Duration::from_secs(30));
    outbound.send_batch(vec![], Some(start)).await.unwrap();
    decode(read_frame(&mut peer).await);
    session.reset_blob_cache_pending();
    classify(&mut session, 42, 3).await;
    let destination = start.checked_add(Duration::from_secs(10)).unwrap();
    let expiry = destination
        .checked_add(crate::login::blob_recovery::BLOB_RECOVERY_INTERVAL)
        .unwrap();
    let before = Moment::from_elapsed(expiry.elapsed_from_origin() - Duration::from_nanos(1));
    for (at, expected) in [(destination, false), (before, false), (expiry, true)] {
        outbound
            .send_batch(vec![ordinary()], Some(at))
            .await
            .unwrap();
        assert_eq!(initializes(&decode(read_frame(&mut peer).await)), expected);
    }
    writer.abort();
}

fn initializes(frame: &[Packet]) -> bool {
    frame.iter().any(|packet| {
        matches!(
            *packet.data,
            packets::Packet::SetLocalPlayerAsInitialized(_)
        )
    })
}

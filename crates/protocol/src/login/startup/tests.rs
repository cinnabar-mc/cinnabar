use bedrock_protocol_1_26_70::packets::SetTime;
use bedrock_protocol_1_26_70::wire;
use bytes::Bytes;

use super::*;
use crate::raw_packet::decode_batch_body;
use crate::session_transport::batch_frame;

fn body(packets: &[Packet]) -> Bytes {
    batch_frame(packets).unwrap().slice(1..)
}

/// A live reader with no incoming frames; only the host can end its drain deadline.
struct IdleFrames;

impl futures::Stream for IdleFrames {
    type Item = Result<Bytes, bridge::BridgeError>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}

impl bridge::FrameRead for IdleFrames {
    fn trace_conn(&self) -> u64 {
        0
    }
    fn set_trace_conn(&self, _: u64) {}
}

#[test]
fn startup_write_failure_uses_the_host_deadline_without_a_runtime() {
    use std::future::Future;
    let (_, frames, _writer) = bridge::tasks::prepare_connection(
        tokio::io::empty(),
        tokio::io::sink(),
        bridge::FrameLimits::CLIENT,
    );
    let timers = bridge::tasks::Timers(|duration| {
        assert_eq!(duration, super::super::WRITE_FAILURE_DRAIN);
        Box::pin(std::future::ready(()))
    });
    let mut transport = SessionTransport::with_timers(IdleFrames, frames, &[], timers);
    let mut drain = std::pin::pin!(startup_write_failure(
        &mut transport,
        SessionFailure::ConnectionClosed.into(),
        super::super::WRITE_FAILURE_DRAIN,
    ));
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(matches!(
        drain.as_mut().poll(&mut context),
        std::task::Poll::Ready(ProtocolError::Session(SessionError(
            SessionFailure::ConnectionClosed
        )))
    ));
}

/// A deferred packet no longer shares its batch, and the queue refuses more than its byte bound,
/// charging each packet's metadata so tiny packets cannot outgrow it.
#[test]
fn deferred_packets_are_detached_and_bounded() {
    let batch = body(&[1, 2].map(|time| {
        Packet::new(SetTime {
            time: wire::ZigZag32(time),
        })
    }));
    let packets = || decode_batch_body(batch.clone(), usize::MAX).unwrap();
    let range = batch.as_ptr() as usize..batch.as_ptr() as usize + batch.len();
    let held = batch.len() + 2 * size_of::<RawPacket>();
    let mut deferred = DeferredPackets::new(held);
    for raw in packets() {
        deferred.push(raw).unwrap();
    }
    for raw in deferred.into_packets() {
        assert!(
            !range.contains(&(raw.inner_frame().as_ptr() as usize)),
            "a deferred packet still holds its whole batch"
        );
    }

    let mut deferred = DeferredPackets::new(held - 1);
    let mut packets = packets();
    deferred.push(packets.next().unwrap()).unwrap();
    assert!(matches!(
        deferred.push(packets.next().unwrap()),
        Err(SessionError(SessionFailure::BatchTooLarge { actual, max }))
            if actual == held && max == held - 1
    ));
}

#[cfg(unix)]
mod session {
    use std::future::Future;

    use bedrock_protocol_1_26_70::packets::{
        ChunkRadiusUpdated, LevelChunk, NetworkChunkPublisherUpdate, PlayStatus, PlayerList,
        Transfer,
    };
    use bedrock_protocol_1_26_70::types::{
        ActorUniqueID, ItemData, PlayerListData, SerializedSkinRef, SkinImage,
    };

    use super::*;
    use crate::session_transport::STARTUP_BATCH_PACKETS;
    use crate::session_transport::tests::packet_bytes;
    use crate::session_transport::tests::unix::{Pair, pair, write_frame};

    const RUNTIME_ID: u64 = 42;

    fn start_game(runtime_id: u64) -> Packet {
        Packet::new(StartGame {
            runtime_id: ActorRuntimeID(runtime_id),
            ..Default::default()
        })
    }

    fn registry(name: &str, item_id: i16) -> Packet {
        Packet::new(ItemRegistry {
            item_data: vec![ItemData {
                item_name: name.into(),
                item_id: wire::I16LE(item_id),
                ..Default::default()
            }],
        })
    }

    fn radius(chunk_radius: i32) -> Packet {
        Packet::new(ChunkRadiusUpdated {
            chunk_radius: wire::ZigZag32(chunk_radius),
        })
    }

    fn player_spawn() -> Packet {
        Packet::new(PlayStatus {
            status: PlayStatusType::PlayerSpawn,
        })
    }

    fn set_time(time: i32) -> Packet {
        Packet::new(SetTime {
            time: wire::ZigZag32(time),
        })
    }

    /// A transport whose handoff ended at StartGame, with `batches` already sent by the core.
    async fn handed_off(name: &str, batches: &[Vec<Packet>]) -> Pair {
        let mut pair = pair(name, &[packet_bytes(&start_game(RUNTIME_ID))]).await;
        for batch in batches {
            write_frame(&mut pair.peer, &batch_frame(batch).unwrap()).await;
        }
        pair
    }

    /// Reads the next deferred time update from a native or injected session transport.
    async fn next_time<R: bridge::FrameRead>(transport: &mut SessionTransport<R>) -> i32 {
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("a deferred packet arrives before any terminal message")
        };
        let id = raw.id;
        let packets::Packet::SetTime(time) = *raw.decode().unwrap().data else {
            panic!("expected SetTime, got {id:?}")
        };
        time.time.0
    }

    /// Malformed relay framing cannot consume either irreplaceable spawn prerequisite.
    #[tokio::test]
    async fn malformed_replacements_preserve_start_game_and_item_registry() {
        use crate::packet_relay::tests::FakeRelay;
        use std::sync::Arc;
        for (name, replies) in [
            ("invalid-start-game", vec![Some(vec![0xff])]),
            ("invalid-item-registry", vec![None, Some(vec![0xff])]),
        ] {
            let relay = Arc::new(FakeRelay::default());
            relay.state().inbound_replies = replies.into();
            let mut pair = handed_off(
                name,
                &[vec![
                    registry("minecraft:shield", 355),
                    radius(16),
                    player_spawn(),
                    set_time(9),
                ]],
            )
            .await;
            pair.transport.set_relay(relay.clone());
            await_spawn(&mut pair.transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
                .await
                .expect("the original prerequisites still complete spawn");
            let Inbound::Packet(radius) = pair.transport.recv().await.unwrap() else {
                panic!("the deferred radius update arrives before SetTime")
            };
            assert_eq!(radius.id, PacketId::ChunkRadiusUpdated);
            assert_eq!(next_time(&mut pair.transport).await, 9);
            assert!(relay.state().stopped);
            assert_eq!(
                relay.state().inbound.len(),
                if name == "invalid-start-game" { 1 } else { 2 }
            );
        }
    }

    /// Options received during spawn retain their position in the play ingress stream.
    #[tokio::test]
    async fn inventory_options_survive_startup_and_reach_world_ingress() {
        let options = Packet::new(packets::SetPlayerInventoryOptions::default());
        let Pair { transport, .. } = &mut handed_off(
            "inventory-options-startup",
            &[vec![
                options,
                registry("minecraft:shield", 355),
                radius(16),
                player_spawn(),
                crate::inventory_options_packet(crate::InventoryOptions {
                    filtering: true,
                    ..Default::default()
                }),
                set_time(9),
            ]],
        )
        .await;
        await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
            .await
            .unwrap();
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("options packet")
        };
        let event =
            crate::login::decode_world_raw_with(raw, 0, crate::login::decode_test_raw).unwrap();
        assert!(
            matches!(event, Some(crate::WorldEvent::Inventory(_))),
            "inventory options must reach play ingress"
        );
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("radius packet")
        };
        assert_eq!(raw.id, PacketId::ChunkRadiusUpdated);
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("later options packet")
        };
        assert_eq!(
            crate::login::decode_world_raw_with(raw, 0, crate::login::decode_test_raw).unwrap(),
            Some(crate::WorldEvent::Inventory(
                crate::InventoryEvent::Options(crate::InventoryOptions {
                    filtering: true,
                    ..Default::default()
                })
            ))
        );
        assert_eq!(next_time(transport).await, 9);
    }

    /// A terminal core message of `kind` with its JSON body.
    fn terminal(kind: u8, json: &str) -> Vec<u8> {
        let mut message = vec![kind];
        message.extend_from_slice(json.as_bytes());
        message
    }

    const TRANSFER_JSON: &str =
        r#"{"address":"next.example.test","port":19133,"reload_world":false}"#;

    /// The first registry stays; later empty or custom-only tables are ignored.
    #[tokio::test]
    async fn spawn_keeps_the_first_item_registry() {
        let Pair { transport, .. } = &mut handed_off(
            "first-registry",
            &[vec![
                registry("minecraft:shield", 355),
                Packet::new(ItemRegistry::default()),
                registry("minecraft:shield", 900),
                radius(16),
                player_spawn(),
            ]],
        )
        .await;
        let mut first = None;
        let spawned = await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, registry| {
            first = Some(registry)
        })
        .await
        .expect("repeats stay nonfatal");
        assert_eq!(spawned.runtime_id, RUNTIME_ID);
        let first = first.expect("the startup facts were delivered");
        assert_eq!(first.item_data.len(), 1);
        assert_eq!(first.item_data[0].item_id.0, 355);
    }

    /// A missing radius reply does not hold terrain or delay spawn after the required packets.
    #[tokio::test]
    async fn spawn_without_radius_reply_preserves_terrain_and_request() {
        use tokio::io::AsyncReadExt;

        let chunk = Packet::new(LevelChunk::default());
        let startup = [
            start_game(RUNTIME_ID),
            start_game(RUNTIME_ID),
            registry("minecraft:shield", 355),
            set_time(1),
            chunk.clone(),
            player_spawn(),
            set_time(2),
        ]
        .iter()
        .map(packet_bytes)
        .collect::<Vec<_>>();
        let (output, mut sent) = tokio::io::duplex(8192);
        let (reader, frames, writer) = bridge::tasks::prepare_connection(
            tokio::io::empty(),
            output,
            bridge::FrameLimits::CLIENT,
        );
        let writer = tokio::spawn(writer);
        let mut transport = SessionTransport::new(reader, frames, &startup);
        let view_distance = 23;
        let mut delivered = 0;
        let spawned = await_spawn(&mut transport, view_distance, |start, registry| {
            delivered += 1;
            assert_eq!(start.runtime_id.0, RUNTIME_ID);
            assert_eq!(registry.item_data[0].item_id.0, 355);
        })
        .await
        .expect("spawn must complete without reading past the required packets to EOF");
        assert_eq!(spawned.runtime_id, RUNTIME_ID);
        assert!(spawned.terrain_before_spawn);
        assert_eq!(delivered, 1);
        assert_eq!(next_time(&mut transport).await, 1);
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("deferred terrain precedes unread packets");
        };
        assert_eq!(raw.decode().unwrap(), chunk);
        assert_eq!(next_time(&mut transport).await, 2);

        drop(transport);
        writer.await.unwrap();
        let mut actual = Vec::new();
        sent.read_to_end(&mut actual).await.unwrap();
        let frame = batch_frame(&loading_started(view_distance)).unwrap();
        let mut expected = (frame.len() as u32).to_be_bytes().to_vec();
        expected.extend_from_slice(&frame);
        assert_eq!(actual, expected, "request and loading start are sent once");
    }

    /// The startup facts reach the owner while the spawn sequence still waits for PlayerSpawn.
    #[tokio::test]
    async fn startup_facts_arrive_before_player_spawn() {
        let Pair {
            transport, peer, ..
        } = &mut handed_off("early-facts", &[vec![registry("minecraft:shield", 355)]]).await;
        let (delivered, facts) = tokio::sync::oneshot::channel();
        let spawn = await_spawn(transport, DEFAULT_CHUNK_RADIUS, move |start, _| {
            let _ = delivered.send(start.runtime_id.0);
        });
        let core = async {
            let runtime_id = facts.await.expect("startup facts before PlayerSpawn");
            write_frame(peer, &batch_frame(&[radius(16), player_spawn()]).unwrap()).await;
            runtime_id
        };
        let joined =
            tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(spawn, core) }).await;
        let (spawned, runtime_id) = joined.expect("the facts waited for PlayerSpawn");
        assert_eq!(runtime_id, RUNTIME_ID);
        spawned.expect("spawn");
    }

    /// Optional packets are deferred to play in order, ahead of a packet the spawning batch
    /// still held, even when they span several local startup groups.
    #[tokio::test]
    async fn deferred_packets_keep_their_order_across_batches() {
        let half = STARTUP_BATCH_PACKETS / 2;
        let mut second: Vec<Packet> = (half..=STARTUP_BATCH_PACKETS)
            .map(|time| set_time(time as i32))
            .collect();
        second.extend([
            registry("minecraft:shield", 355),
            radius(16),
            player_spawn(),
            set_time(-1),
        ]);
        let first = (0..half).map(|time| set_time(time as i32)).collect();
        let Pair { transport, .. } = &mut handed_off("fifo", &[first, second]).await;
        await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
            .await
            .expect("spawn");
        for expected in 0..=STARTUP_BATCH_PACKETS {
            assert_eq!(next_time(transport).await, expected as i32);
        }
        let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
            panic!("the radius reply is deferred")
        };
        assert_eq!(raw.id, PacketId::ChunkRadiusUpdated);
        assert_eq!(next_time(transport).await, -1);
    }

    /// Dragonfly answers with PlayerSpawn alone and streams terrain only after initialization.
    #[tokio::test]
    async fn spawn_reports_whether_terrain_preceded_it() {
        for (name, terrain, expected) in [
            ("no-terrain", None, false),
            (
                "terrain",
                Some(Packet::new(NetworkChunkPublisherUpdate::default())),
                true,
            ),
        ] {
            let mut batch: Vec<Packet> = terrain.into_iter().collect();
            batch.extend([
                registry("minecraft:shield", 355),
                radius(16),
                player_spawn(),
            ]);
            let Pair { transport, .. } = &mut handed_off(name, &[batch]).await;
            let spawned = await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
                .await
                .expect("spawn");
            assert_eq!(spawned.terrain_before_spawn, expected);
        }
    }

    /// The spawn sequence requests the radius and starts loading once, right after StartGame.
    #[tokio::test]
    async fn spawn_requests_the_radius_once_after_start_game() {
        use tokio::io::AsyncReadExt;
        let Pair {
            transport, peer, ..
        } = &mut handed_off(
            "radius-request",
            &[vec![
                start_game(RUNTIME_ID),
                registry("minecraft:shield", 355),
                radius(16),
                player_spawn(),
            ]],
        )
        .await;
        await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
            .await
            .expect("spawn");
        let length = peer.read_u32().await.unwrap();
        let mut frame = vec![0; length as usize];
        peer.read_exact(&mut frame).await.unwrap();
        assert_eq!(
            frame,
            batch_frame(&loading_started(DEFAULT_CHUNK_RADIUS)).unwrap()
        );
        let more = tokio::time::timeout(Duration::from_millis(100), peer.read_u8()).await;
        assert!(more.is_err(), "the radius request is sent once");
    }

    #[tokio::test]
    async fn malformed_spawn_prerequisites_end_the_join() {
        for (name, batch, expected) in [
            (
                "conflicting-start",
                vec![start_game(RUNTIME_ID + 1)],
                "conflicting StartGame runtime entity ID",
            ),
            (
                "zero-radius",
                vec![radius(0)],
                "invalid updated chunk radius 0",
            ),
        ] {
            let Pair { transport, .. } = &mut handed_off(name, &[batch]).await;
            let error = match await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {}).await {
                Ok(_) => panic!("{name} spawned"),
                Err(error) => error,
            };
            assert!(error.to_string().contains(expected), "{name}: {error}");
        }
    }

    /// A full server lists every player's skin before PlayerSpawn, in one batch the core relays as
    /// one frame; the join keeps them all.
    #[tokio::test]
    async fn spawn_defers_a_full_roster_of_player_skins() {
        const PLAYERS: usize = 65;
        const SIDE: u32 = render_api::MAX_STANDARD_SKIN_SIDE;
        let listed = |player: i64, image_bytes: Bytes| {
            Packet::new(PlayerList {
                entries: vec![PlayerListData::AddEntry {
                    play_fab_id: Default::default(),
                    action: Default::default(),
                    uuid: Default::default(),
                    actor_unique_id: ActorUniqueID(player),
                    player_name: Default::default(),
                    xbl_xuid: Default::default(),
                    platform_online_id: Default::default(),
                    build_platform: Default::default(),
                    serialized_skin: Box::new(SerializedSkinRef {
                        is_persona: true,
                        image_data: SkinImage {
                            width: wire::U32LE(SIDE),
                            height: wire::U32LE(SIDE),
                            image_bytes,
                        },
                        ..Default::default()
                    }),
                    is_teacher: false,
                    is_host: false,
                    is_sub_client: false,
                    player_color: Default::default(),
                }],
            })
        };
        let pixels = Bytes::from(vec![7; (SIDE * SIDE * 4) as usize]);
        let roster: Vec<_> = (0..PLAYERS)
            .map(|player| listed(player as i64, pixels.clone()))
            .collect();
        let frame = batch_frame(&roster).unwrap();
        assert!(frame.len() > bridge::MAX_FRAME_LEN);
        let Pair {
            transport, peer, ..
        } = &mut handed_off("deferred-roster", &[]).await;
        // The core keeps writing while the client reads; the batch does not fit a socket buffer.
        let core = async {
            write_frame(peer, &frame).await;
            let rest = [
                registry("minecraft:shield", 355),
                radius(16),
                player_spawn(),
            ];
            write_frame(peer, &batch_frame(&rest).unwrap()).await;
        };
        // A failed join stops reading, so it must fail here rather than leave the core writing.
        let spawn = async {
            await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {})
                .await
                .expect("a full roster still spawns");
        };
        tokio::join!(spawn, core);
        for player in 0..PLAYERS {
            let Inbound::Packet(raw) = transport.recv().await.unwrap() else {
                panic!("the roster arrives before any terminal message")
            };
            let packets::Packet::PlayerList(list) = *raw.decode().unwrap().data else {
                panic!("expected player {player}'s list entry")
            };
            let PlayerListData::AddEntry {
                actor_unique_id,
                serialized_skin,
                ..
            } = &list.entries[0]
            else {
                panic!("expected an added player")
            };
            assert_eq!(actor_unique_id.0, player as i64);
            assert_eq!(serialized_skin.image_data.image_bytes, pixels);
        }
    }

    /// A transfer during spawn ends the join with its target, from the core or in a batch; an
    /// unusable in-batch target is skipped.
    #[tokio::test]
    async fn spawn_ends_with_a_startup_transfer() {
        for from_core in [false, true] {
            let name = format!("startup-transfer-{from_core}");
            let mut pair = handed_off(&name, &[]).await;
            if from_core {
                write_frame(&mut pair.peer, &terminal(5, TRANSFER_JSON)).await;
            } else {
                let transfer = |address: &str| {
                    Packet::new(Transfer {
                        server_address: address.into(),
                        server_port: wire::U16LE(19133),
                        ..Default::default()
                    })
                };
                let batch = [transfer(""), transfer("next.example.test")];
                write_frame(&mut pair.peer, &batch_frame(&batch).unwrap()).await;
            }
            let target =
                match await_spawn(&mut pair.transport, DEFAULT_CHUNK_RADIUS, |_, _| {}).await {
                    Ok(_) => panic!("a startup transfer spawned"),
                    Err(error) => error.server_transfer().expect("a server transfer"),
                };
            assert_eq!(
                (target.host.as_str(), target.port),
                ("next.example.test", 19133)
            );
        }
    }

    /// A disconnect during spawn keeps the server's texts, unless its screen is hidden.
    #[tokio::test]
    async fn spawn_ends_with_a_startup_disconnect() {
        for hide_screen in [false, true] {
            let name = format!("startup-disconnect-{hide_screen}");
            let mut pair = handed_off(&name, &[]).await;
            let json = format!(
                r#"{{"reason":25,"message":"full","filtered_message":"","hide_screen":{hide_screen}}}"#
            );
            write_frame(&mut pair.peer, &terminal(6, &json)).await;
            let disconnect =
                match await_spawn(&mut pair.transport, DEFAULT_CHUNK_RADIUS, |_, _| {}).await {
                    Ok(_) => panic!("a startup disconnect spawned"),
                    Err(error) => error.server_disconnect().expect("a server disconnect"),
                };
            assert_eq!(disconnect.reason, "ServerFull");
            let expected = (!hide_screen).then_some("full");
            assert_eq!(disconnect.message.as_deref(), expected);
        }
    }

    /// Without its prerequisites the spawn wait stays pending until its owner drops it.
    #[tokio::test]
    async fn spawn_wait_remains_cancellable() {
        let Pair { transport, .. } = &mut handed_off("cancellable", &[]).await;
        let wait = tokio::time::timeout(
            Duration::from_millis(100),
            await_spawn(transport, DEFAULT_CHUNK_RADIUS, |_, _| {}),
        )
        .await;
        assert!(wait.is_err(), "the wait ended without spawn prerequisites");
    }

    /// A failed startup write reports a transfer or disconnect that arrives instead.
    #[tokio::test]
    async fn startup_write_failure_surfaces_the_terminal_message() {
        let write_error = || ProtocolError::from(SessionFailure::ConnectionClosed);
        let Pair {
            transport, peer, ..
        } = &mut handed_off("write-failure-disconnect", &[]).await;
        write_frame(
            peer,
            &batch_frame(&[Packet::new(Disconnect::default())]).unwrap(),
        )
        .await;
        let error =
            startup_write_failure(transport, write_error(), crate::WRITE_FAILURE_DRAIN).await;
        assert!(error.server_disconnect().is_some(), "{error}");

        let Pair {
            transport, peer, ..
        } = &mut handed_off("write-failure-transfer", &[]).await;
        write_frame(peer, &terminal(5, TRANSFER_JSON)).await;
        let error =
            startup_write_failure(transport, write_error(), crate::WRITE_FAILURE_DRAIN).await;
        assert!(error.server_transfer().is_some(), "{error}");
    }

    /// The drain gives up at its deadline and stays cancellable before it.
    #[tokio::test]
    async fn startup_write_failure_drain_obeys_its_deadline() {
        let Pair { transport, .. } = &mut handed_off("write-failure-deadline", &[]).await;
        let error = startup_write_failure(
            transport,
            ProtocolError::from(SessionFailure::ConnectionClosed),
            Duration::ZERO,
        )
        .await;
        assert!(matches!(
            error,
            ProtocolError::Session(SessionError(SessionFailure::ConnectionClosed))
        ));
        let mut drain = std::pin::pin!(startup_write_failure(
            transport,
            ProtocolError::from(SessionFailure::ConnectionClosed),
            crate::WRITE_FAILURE_DRAIN,
        ));
        assert!(
            std::future::poll_fn(|cx| std::task::Poll::Ready(drain.as_mut().poll(cx)))
                .await
                .is_pending()
        );
    }
}

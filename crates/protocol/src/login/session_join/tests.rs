use std::path::{Path, PathBuf};

use bedrock_protocol_1_26_70::enums::PlayStatusType;
use bedrock_protocol_1_26_70::packets::{
    self, ChunkRadiusUpdated, ItemRegistry, PlayStatus, SetTime, StartGame,
};
use bedrock_protocol_1_26_70::types::{ActorRuntimeID, ItemData};
use bedrock_protocol_1_26_70::wire;
use bytes::{BufMut, Bytes, BytesMut};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};

use super::*;
use crate::Packet;

const RUNTIME_ID: u64 = 7;

/// A core that speaks the session endpoint's frames to one client.
struct FakeCore<S = UnixStream> {
    stream: S,
}

impl FakeCore<UnixStream> {
    async fn accept(listener: &UnixListener) -> Self {
        let (stream, _) = listener.accept().await.expect("client connects");
        Self { stream }
    }
}

impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin> FakeCore<S> {
    async fn send(&mut self, frame: Bytes) {
        self.stream.write_u32(frame.len() as u32).await.unwrap();
        self.stream.write_all(&frame).await.expect("core writes");
    }

    async fn receive(&mut self) -> Bytes {
        let length = self.stream.read_u32().await.expect("client frame");
        let mut frame = vec![0; length as usize];
        self.stream
            .read_exact(&mut frame)
            .await
            .expect("readable frame");
        frame.into()
    }

    /// Reads one client Batch frame as packets.
    async fn receive_packets(&mut self) -> Vec<Packet> {
        let frame = self.receive().await;
        assert_eq!(
            frame[0], 2,
            "the client sends only batches after its Connect"
        );
        let mut bedrock = BytesMut::from(&[0xfe][..]);
        bedrock.extend_from_slice(&frame[1..]);
        crate::codec::decode_batch(bedrock.freeze()).expect("client batch decodes")
    }
}

/// A socket directory removed when the test ends.
struct SocketDir(PathBuf);

impl SocketDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("cinnabar-join-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(bridge::session_endpoint_path(&self.0));
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn listen(dir: &Path) -> UnixListener {
    UnixListener::bind(bridge::session_endpoint_path(dir)).expect("bind session endpoint")
}

/// One packet's bytes, header included, as a batch carries it.
fn packet_bytes(packet: &Packet) -> Bytes {
    let batch = crate::codec::encode(packet).unwrap();
    let CoreMessage::Batch(mut packets) = crate::session_wire::decode_core_message(
        crate::session_wire::batch_frame_from_bedrock(&batch).unwrap(),
    )
    .unwrap() else {
        unreachable!("a Batch frame decodes as a batch")
    };
    packets.remove(0)
}

fn batch_frame(packets: &[Packet]) -> Bytes {
    let mut frame = BytesMut::from(&[2u8][..]);
    for packet in packets {
        let batch = crate::codec::encode(packet).unwrap();
        frame.extend_from_slice(&batch[1..]);
    }
    frame.freeze()
}

fn handoff_frame(metadata: serde_json::Value, startup: &[Packet]) -> Bytes {
    let metadata = serde_json::to_vec(&metadata).unwrap();
    let mut frame = BytesMut::new();
    frame.put_u8(3);
    frame.put_u32(metadata.len() as u32);
    frame.extend_from_slice(&metadata);
    for packet in startup {
        let bytes = packet_bytes(packet);
        let mut length = bytes.len() as u32;
        while length >= 0x80 {
            frame.put_u8(length as u8 | 0x80);
            length >>= 7;
        }
        frame.put_u8(length as u8);
        frame.extend_from_slice(&bytes);
    }
    frame.freeze()
}

fn pack_frame(index: u32, bytes: &[u8]) -> Bytes {
    let mut frame = BytesMut::new();
    frame.put_u8(4);
    frame.put_u32(index);
    frame.extend_from_slice(bytes);
    frame.freeze()
}

fn start_game() -> Packet {
    crate::Packet::new(StartGame {
        runtime_id: ActorRuntimeID(RUNTIME_ID),
        ..Default::default()
    })
}

fn spawn_prerequisites() -> Vec<Packet> {
    vec![
        crate::Packet::new(ItemRegistry {
            item_data: vec![ItemData {
                item_name: "minecraft:shield".into(),
                item_id: wire::I16LE(355),
                ..Default::default()
            }],
        }),
        crate::Packet::new(ChunkRadiusUpdated {
            chunk_radius: wire::ZigZag32(8),
        }),
        crate::Packet::new(PlayStatus {
            status: PlayStatusType::PlayerSpawn,
        }),
    ]
}

/// Keeps the handed-off packs and startup facts for the test to inspect.
fn keep_prepared(
    packs: ResourcePackHandoff,
    game_data: GameData,
) -> (ResourcePackHandoff, GameData) {
    (packs, game_data)
}

/// The same metadata a scripted pack negotiation produces in the core.
fn pack_metadata() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../fixtures/session/pack_metadata.json")).unwrap()
}

fn identity(display_name: &str) -> serde_json::Value {
    serde_json::json!({"display_name": display_name, "xuid": "", "uuid": "00000000-0000-4000-8000-000000000001"})
}

/// The join sends one targetless Connect, then carries the handed-off archives in stack order with
/// their sub-packs, content keys and required bit, and initializes only once presentation is ready.
#[tokio::test]
async fn joins_with_the_handed_off_packs_and_waits_for_presentation() {
    for cached in [false, true] {
        check_handed_off_packs(cached).await;
    }
}

/// Exercises a complete join with streamed packs and with a mixed cache/stream stack.
async fn check_handed_off_packs(cached: bool) {
    use sha2::{Digest, Sha256};
    let dir = SocketDir::new("packs");
    let cache_root = dir.path().join("cache");
    std::fs::create_dir(&cache_root).unwrap();
    let cache_root = cache_root.canonicalize().unwrap();
    let archive = cache_root.join("pack.mcpack");
    std::fs::write(&archive, b"abcde").unwrap();
    let reference = cached.then(|| serde_json::json!({"path": archive, "sha256": <[u8; 32]>::from(Sha256::digest(b"abcde"))}));
    let settings = LoginSettings {
        resource_pack_cache_dir: Some(cache_root),
        view_distance_chunks: if cached { 35 } else { 8 },
        signed_in_client_random_id: cached.then(|| crate::ClientRandomId::new(i64::MIN).unwrap()),
        ..Default::default()
    };
    let listener = listen(dir.path());
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        let connect = core.receive().await;
        assert_eq!(connect[0], 1, "the first frame is the Connect");
        let request: serde_json::Value = serde_json::from_slice(&connect[1..]).unwrap();
        assert!(
            request.get("target").is_none(),
            "the join follows the core's selection"
        );
        assert_eq!(request["protocol"], crate::PROTOCOL_VERSION);
        assert_eq!(request["client_data"]["ThirdPartyName"], "Fixture");
        assert_eq!(request["client_data"]["ClientRandomId"].as_i64(), Some(-7));
        let signed_in = request.get("signed_in_client_random_id");
        assert_eq!(
            signed_in.map(|id| id.as_i64().unwrap()),
            cached.then_some(i64::MIN),
            "the core gets the signed-in ID beside the saved one, only when there is one"
        );
        let mut start = StartGame {
            runtime_id: ActorRuntimeID(RUNTIME_ID),
            ..Default::default()
        };
        start.settings.base_game_version = "1.21.0".into();
        start.settings.experiments.toggles.push(
            bedrock_protocol_1_26_70::types::LevelExperimentToggle {
                name: "other".into(),
                enabled: true,
            },
        );
        core.send(handoff_frame(
            serde_json::json!({
                "identity": {"display_name": "Account Player", "xuid": "2535", "uuid": "00000000-0000-4000-8000-000000000001"}, "client_cache": false, "packs_required": true,
                "stack_required": false, "pack_metadata": pack_metadata(), "friend_destination": "realm",
                "packs": [
                    {"uuid": "00112233-4455-6677-8899-aabbccddeeff", "version": "1.0.0", "sub_pack": "high", "content_key": "a2V5LWE=", "size": 5, "cache": reference},
                    {"uuid": "11223344-5566-7788-99aa-bbccddeeff00", "version": "2.0.0", "sub_pack": "", "content_key": "", "size": 3},
                ],
            }),
            &[Packet::new(start)],
        ))
        .await;
        if !cached {
            core.send(pack_frame(0, b"ab")).await;
            core.send(pack_frame(0, b"cde")).await;
        }
        core.send(pack_frame(1, b"xyz")).await;
        let spawn_requests = core.receive_packets().await;
        let expected = crate::request_chunk_radius_packet(
            settings.view_distance_chunks,
            render_api::MAX_VIEW_RADIUS_CHUNKS as u8,
        );
        assert_eq!(spawn_requests.len(), 2);
        assert_eq!(
            spawn_requests[0], expected,
            "the first request uses the selected radius"
        );
        assert!(matches!(
            &*spawn_requests[1].data,
            packets::Packet::ServerboundLoadingScreen(_)
        ));
        core.send(batch_frame(&spawn_prerequisites())).await;
        core
    };
    let join = LoginSequence::connect_session(
        dir.path(),
        "Fixture",
        crate::ClientRandomId::new(-7).unwrap(),
        Some(ClientBlobCache::default()),
        None,
        &settings,
        None,
        None,
        keep_prepared,
    );
    let (joined, mut core) = tokio::join!(join, core);
    let (mut session, (handoff, game_data)) = joined.expect("join");
    assert_eq!(
        serde_json::to_value(game_data.pack_metadata.as_deref()).unwrap(),
        pack_metadata()
    );
    assert_eq!(game_data.settings.base_game_version, "1.21.0");
    assert_eq!(
        &*game_data.settings.experiments,
        &[(Arc::from("other"), true)]
    );
    assert!(!game_data.settings.experiments_previously_used);
    assert_eq!(session.identity().display_name, "Account Player");
    assert_eq!(session.identity().xuid, "2535");
    assert_eq!(
        session.friend_destination(),
        Some(bridge::FriendDestination::Realm)
    );
    assert_eq!(game_data.world.local_player_runtime_id, RUNTIME_ID);
    assert!(
        !session.blob_cache_enabled(),
        "a cache serves only an upstream login that advertised one"
    );

    assert!(handoff.required());
    assert!(!handoff.stack_required());
    let archives: Vec<_> = handoff
        .into_archives()
        .into_iter()
        .map(|archive| {
            (
                archive.pack_id.to_string(),
                archive.version,
                archive.sub_pack_name,
                archive.content_key.expose().to_vec(),
                archive.archive.into_bytes(),
            )
        })
        .collect();
    assert_eq!(
        archives,
        [
            (
                "00112233-4455-6677-8899-aabbccddeeff".to_owned(),
                "1.0.0".to_owned(),
                "high".to_owned(),
                b"key-a".to_vec(),
                b"abcde".to_vec()
            ),
            (
                "11223344-5566-7788-99aa-bbccddeeff00".to_owned(),
                "2.0.0".to_owned(),
                String::new(),
                Vec::new(),
                b"xyz".to_vec()
            ),
        ]
    );

    // Nothing initializes the player until the owner reports the world presented.
    let early = tokio::time::timeout(std::time::Duration::from_millis(100), core.receive()).await;
    assert!(early.is_err(), "the client initialized before presentation");
    session.finish_loading().await.expect("presentation ready");
    let finish = core.receive_packets().await;
    assert!(finish.iter().any(|packet| matches!(
        &*packet.data,
        packets::Packet::SetLocalPlayerAsInitialized(initialized)
            if initialized.player_id.0 == RUNTIME_ID
    )));
}

/// More startup packets than one batch may hold, as servers sending many packets before StartGame
/// produce, still join.
#[tokio::test]
async fn a_startup_longer_than_one_batch_still_joins() {
    let dir = SocketDir::new("long-startup");
    let settings = LoginSettings::default();
    let listener = listen(dir.path());
    let mut startup: Vec<Packet> = (0..2_000)
        .map(|time| {
            crate::Packet::new(SetTime {
                time: wire::ZigZag32(time),
            })
        })
        .collect();
    startup.push(start_game());
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        core.send(handoff_frame(
            serde_json::json!({"identity": identity("Fixture"), "client_cache": false, "packs_required": false, "packs": []}),
            &startup,
        ))
        .await;
        core.receive_packets().await;
        core.send(batch_frame(&spawn_prerequisites())).await;
        core
    };
    let (joined, _core) = tokio::join!(
        LoginSequence::connect_session(
            dir.path(),
            "Fixture",
            crate::ClientRandomId::new(-7).unwrap(),
            None,
            None,
            &settings,
            None,
            None,
            keep_prepared,
        ),
        core
    );
    let (_, (_, game_data)) = joined.expect("a long startup joins");
    assert_eq!(game_data.world.local_player_runtime_id, RUNTIME_ID);
}

/// Pack preparation starts once StartGame and the item registry arrive, before PlayerSpawn, so a
/// slow preparation overlaps the server's spawn instead of following it.
#[tokio::test]
async fn pack_preparation_starts_before_player_spawn() {
    let dir = SocketDir::new("early-preparation");
    let settings = LoginSettings::default();
    let listener = listen(dir.path());
    let (started, preparing) = tokio::sync::oneshot::channel();
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        core.send(handoff_frame(
            serde_json::json!({"identity": identity("Fixture"), "client_cache": false, "packs_required": false, "packs": []}),
            &[start_game()],
        ))
        .await;
        core.receive_packets().await;
        let [registry, radius, spawn] = <[Packet; 3]>::try_from(spawn_prerequisites()).unwrap();
        core.send(batch_frame(&[registry])).await;
        let runtime_id = preparing
            .await
            .expect("preparation started before PlayerSpawn");
        core.send(batch_frame(&[radius, spawn])).await;
        (core, runtime_id)
    };
    let join = LoginSequence::connect_session(
        dir.path(),
        "Fixture",
        crate::ClientRandomId::new(-7).unwrap(),
        None,
        None,
        &settings,
        None,
        None,
        move |_, game_data| {
            let _ = started.send(game_data.world.local_player_runtime_id);
        },
    );
    let joined = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(join, core)
    })
    .await;
    let (joined, (_core, runtime_id)) = joined.expect("preparation waited for PlayerSpawn");
    joined.expect("join");
    assert_eq!(runtime_id, RUNTIME_ID);
}

/// While packs prepare after spawn, the session keeps being read, so the server's backlog never
/// blocks the core, and it reaches play in order once preparation finishes.
#[tokio::test]
async fn the_session_is_read_while_packs_prepare() {
    const BACKLOG: usize = 64;
    let dir = SocketDir::new("read-while-preparing");
    let settings = LoginSettings::default();
    let listener = listen(dir.path());
    let (release, released) = std::sync::mpsc::channel::<()>();
    let backlog = |index: usize| {
        crate::Packet::new(packets::ScriptMessage {
            message_id: index.to_string().into(),
            message_value: vec![0; 64 * 1024].into(),
        })
    };
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        core.send(handoff_frame(
            serde_json::json!({"identity": identity("Fixture"), "client_cache": false, "packs_required": false, "packs": []}),
            &[start_game()],
        ))
        .await;
        core.receive_packets().await;
        core.send(batch_frame(&spawn_prerequisites())).await;
        let written = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            for index in 0..BACKLOG {
                core.send(batch_frame(&[backlog(index)])).await;
            }
        })
        .await;
        release.send(()).unwrap();
        assert!(written.is_ok(), "the core blocked while packs prepared");
        core
    };
    let join = LoginSequence::connect_session(
        dir.path(),
        "Fixture",
        crate::ClientRandomId::new(-7).unwrap(),
        None,
        None,
        &settings,
        None,
        None,
        move |_, _| released.recv().unwrap(),
    );
    let (joined, _core) = tokio::join!(join, core);
    let (mut session, ()) = joined.expect("join");
    let mut order = Vec::new();
    while order.len() < BACKLOG {
        let crate::session_transport::Inbound::Packet(raw) =
            session.transport.recv().await.unwrap()
        else {
            panic!("the backlog precedes any terminal message")
        };
        if let packets::Packet::ScriptMessage(message) = *raw.decode().unwrap().data {
            order.push(message.message_id);
        }
    }
    let expected: Vec<wire::Str> = (0..BACKLOG).map(|index| index.to_string().into()).collect();
    assert_eq!(order, expected);
}

/// A join the core could not make ends with the server's disconnect screen text.
#[tokio::test]
async fn a_disconnect_before_the_handoff_is_a_server_disconnect() {
    let dir = SocketDir::new("disconnect");
    let settings = LoginSettings::default();
    let listener = listen(dir.path());
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        let mut frame = BytesMut::from(&[6u8][..]);
        frame.extend_from_slice(
            br#"{"reason":25,"message":"disconnectionScreen.serverFull","filtered_message":"","hide_screen":false}"#,
        );
        core.send(frame.freeze()).await;
        core
    };
    let (joined, _core) = tokio::join!(
        LoginSequence::connect_session(
            dir.path(),
            "Fixture",
            crate::ClientRandomId::new(-7).unwrap(),
            None,
            None,
            &settings,
            None,
            None,
            keep_prepared,
        ),
        core
    );
    let error = joined.err().expect("the join ends");
    let disconnect = error.server_disconnect().expect("a server disconnect");
    assert_eq!(
        disconnect.message.as_deref(),
        Some("disconnectionScreen.serverFull")
    );
    assert_eq!(disconnect.reason, "ServerFull");
}

/// A transfer before the handoff is followed like a login-time transfer.
#[tokio::test]
async fn a_transfer_before_the_handoff_is_a_server_transfer() {
    let dir = SocketDir::new("transfer");
    let settings = LoginSettings::default();
    let listener = listen(dir.path());
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        let mut frame = BytesMut::from(&[5u8][..]);
        frame.extend_from_slice(
            br#"{"address":"next.example.test","port":19133,"reload_world":false}"#,
        );
        core.send(frame.freeze()).await;
        core
    };
    let (joined, _core) = tokio::join!(
        LoginSequence::connect_session(
            dir.path(),
            "Fixture",
            crate::ClientRandomId::new(-7).unwrap(),
            None,
            None,
            &settings,
            None,
            None,
            keep_prepared,
        ),
        core
    );
    let target = joined
        .err()
        .and_then(|error| error.server_transfer())
        .expect("a server transfer");
    assert_eq!(
        (target.host.as_str(), target.port),
        ("next.example.test", 19133)
    );
}

/// Invalid cache references fail the join before the client starts its spawn sequence.
#[tokio::test]
async fn invalid_cached_archive_is_reported_as_a_join_error() {
    let dir = SocketDir::new("bad-cache");
    let cache_root = dir.path().canonicalize().unwrap();
    let path = cache_root.join("archive.mcpack");
    std::fs::write(&path, b"bad").unwrap();
    let listener = listen(dir.path());
    let settings = LoginSettings {
        resource_pack_cache_dir: Some(cache_root),
        ..Default::default()
    };
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        core.send(handoff_frame(serde_json::json!({
            "identity": identity("Fixture"), "client_cache": false, "packs_required": true,
            "packs": [{"uuid": "00112233-4455-6677-8899-aabbccddeeff", "version": "1.0.0", "sub_pack": "", "content_key": "", "size": 3,
                "cache": {"path": path, "sha256": vec![0; 32]}}]
        }), &[start_game()])).await;
        core
    };
    let join = LoginSequence::connect_session(
        dir.path(),
        "Fixture",
        ClientRandomId::new(-7).unwrap(),
        None,
        None,
        &settings,
        None,
        None,
        keep_prepared,
    );
    let (result, _core) = tokio::join!(join, core);
    match result {
        Err(error) => assert!(error.to_string().contains("cached archive hash"), "{error}"),
        Ok(_) => panic!("a corrupt cached archive joined"),
    }
}

/// Decoded startup packets that invalidate the join retain their rejection evidence.
#[tokio::test]
async fn invalid_spawn_prerequisites_are_recorded_as_failed() {
    use crate::packet_tap::PacketOutcome;
    use crate::session_transport::tests::{RecordingTap, TapEvent};
    use std::sync::Arc;

    for (name, invalid) in [
        (
            "zero-radius",
            Packet::new(ChunkRadiusUpdated {
                chunk_radius: wire::ZigZag32(0),
            }),
        ),
        (
            "conflicting-id",
            Packet::new(StartGame {
                runtime_id: ActorRuntimeID(RUNTIME_ID + 1),
                ..Default::default()
            }),
        ),
    ] {
        let dir = SocketDir::new(name);
        let listener = listen(dir.path());
        let settings = LoginSettings::default();
        let tap = Arc::new(RecordingTap::default());
        let expected = packet_bytes(&invalid);
        let mut reader = wire::Reader::new(&expected);
        let packet_id = reader.read_var_u32().unwrap();
        let body = &expected[reader.position()..];
        let core = async {
            let mut core = FakeCore::accept(&listener).await;
            core.receive().await;
            core.send(handoff_frame(
                serde_json::json!({"identity": identity("Fixture"), "client_cache": false, "packs_required": false, "packs": []}),
                &[start_game()],
            )).await;
            core.receive_packets().await;
            core.send(batch_frame(&[invalid])).await;
            core
        };
        let (result, _core) = tokio::join!(
            LoginSequence::connect_session(
                dir.path(),
                "Fixture",
                crate::ClientRandomId::new(-7).unwrap(),
                None,
                None,
                &settings,
                None,
                Some(tap.clone()),
                keep_prepared,
            ),
            core,
        );
        assert!(matches!(result, Err(ProtocolError::Session(ref error))
            if matches!(error.0, SessionFailure::UnexpectedStartup(_))));
        assert!(
            tap.events().iter().any(|event| matches!(event,
                TapEvent::Reject(_, id, PacketOutcome::Failed, rejected)
                    if *id == packet_id && rejected.as_slice() == body
            )),
            "{name} lost its rejection evidence"
        );
    }
}

/// A relay starts from the identity, the Connect's client data and the startup packets as one
/// body, adds its packs to the handoff, and sees the client's own spawn sequence.
#[tokio::test]
async fn a_relay_starts_with_the_session_and_adds_its_packs() {
    use crate::packet_relay::tests::FakeRelay;
    use crate::packet_tap::PacketDirection;
    use crate::session_transport::tests::{RecordingTap, TapEvent};
    let dir = SocketDir::new("relay");
    let settings = LoginSettings {
        server_address: "game.example.test:19132".into(),
        ..Default::default()
    };
    let listener = listen(dir.path());
    let startup = [
        crate::Packet::new(SetTime {
            time: wire::ZigZag32(4),
        }),
        start_game(),
    ];
    let core = async {
        let mut core = FakeCore::accept(&listener).await;
        core.receive().await;
        core.send(handoff_frame(
            serde_json::json!({"identity": identity("Fixture"), "client_cache": false, "packs_required": false, "packs": []}),
            &startup,
        ))
        .await;
        core.receive_packets().await;
        core.send(batch_frame(&spawn_prerequisites())).await;
        core
    };
    let relay = Arc::new(FakeRelay::default());
    let tap = Arc::new(RecordingTap::default());
    relay.state().packs = vec![(b"pack".to_vec(), true)];
    let (joined, mut core) = tokio::join!(
        LoginSequence::connect_session(
            dir.path(),
            "Fixture",
            crate::ClientRandomId::new(-7).unwrap(),
            None,
            None,
            &settings,
            Some(relay.clone()),
            Some(tap.clone()),
            keep_prepared,
        ),
        core
    );
    let (mut session, (mut handoff, _)) = joined.expect("a relayed session joins");
    let packs = handoff.take_relay_packs();
    assert_eq!(packs.len(), 1);
    assert_eq!(
        (packs[0].archive.as_slice(), packs[0].above_server),
        (&b"pack"[..], true)
    );
    {
        let state = relay.state();
        let (identity, client_data, body) = state.started.as_ref().expect("the relay started");
        assert_eq!(identity.display_name, "Fixture");
        let client_data: serde_json::Value = serde_json::from_str(client_data).unwrap();
        assert_eq!(client_data["ThirdPartyName"], "Fixture");
        assert_eq!(
            client_data["ServerAddress"],
            settings.server_address.as_str()
        );
        let expected = batch_frame(&startup);
        assert_eq!(
            &body[..],
            &expected[1..],
            "the startup arrives as one batch body"
        );
        assert_eq!(
            state.inbound.first().map(Vec::as_slice),
            Some(&expected[1..]),
            "startup must pass through the inbound handler before the spawn sequence"
        );
        let spawn_batch = batch_frame(&spawn_prerequisites());
        assert_eq!(
            state.startup_inbound,
            vec![body.clone(), spawn_batch[1..].to_vec()],
            "registry and spawn packets after the handoff still belong to login"
        );
        assert!(
            !state.outbound.is_empty() && !state.inbound.is_empty(),
            "the relay sees the spawn sequence both ways"
        );
    }

    let live = [crate::Packet::new(SetTime {
        time: wire::ZigZag32(99),
    })];
    core.send(batch_frame(&live)).await;
    loop {
        let packet = session.recv().await.expect("live packet after login");
        if matches!(&*packet.data, packets::Packet::SetTime(value) if value.time.0 == 99) {
            break;
        }
    }
    let state = relay.state();
    assert_eq!(
        state.startup_inbound.len(),
        2,
        "play does not keep the startup budget"
    );
    assert_eq!(state.inbound.last().unwrap(), &batch_frame(&live)[1..]);
    let received_times = tap
        .events()
        .into_iter()
        .filter_map(|event| match event {
            TapEvent::Record(PacketDirection::Clientbound, id, _)
                if id == packets::PacketId::SetTime as u32 =>
            {
                Some(id)
            }
            _ => None,
        })
        .count();
    assert_eq!(
        received_times, 2,
        "startup and live relay packets are each recorded once"
    );
}
mod prepared;

mod preparation_terminal;

#[test]
fn offer_and_stack_requirements_survive_the_session_handoff_separately() {
    for (offer, stack) in [(false, true), (true, false), (false, false), (true, true)] {
        let handoff = serde_json::from_value(serde_json::json!({
            "identity": identity("Fixture"), "client_cache": false,
            "packs_required": offer || stack, "stack_required": stack, "packs": []
        }))
        .unwrap();
        let packs = resource_pack_handoff(&handoff, vec![]).unwrap();
        assert_eq!(packs.required(), offer || stack);
        assert_eq!(packs.stack_required(), stack);
    }
}

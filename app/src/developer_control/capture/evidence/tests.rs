use developer_control::camera::{CameraPath, Keyframe};
use serde_json::{Value, json};
use video_encode::Codec;

use super::*;
use crate::block_use::published_tests::attack_hit_position_tests::{attack, attack_fixture};

const SERVER: &str = "play.example.net:19132";
/// The one remote actor in [`attack_fixture`].
const TARGET: u64 = 99;

fn settings(path: &Path) -> RecordSettings {
    RecordSettings {
        path: path.to_owned(),
        fps: 60,
        codec: Codec::H264,
        encoder: Default::default(),
        size: None,
        fixed_clock: false,
        audio: false,
    }
}

/// A world on a remote server with one actor in reach. Attacks need the packets' receiver.
fn world() -> (World, client_session::CapturedPackets) {
    let (mut world, packets) = attack_fixture(7.5);
    world.insert_resource(SessionController::default().with_address(Some(SERVER)));
    world.init_resource::<Time<Real>>();
    (world, packets)
}

fn evidence(world: &mut World) -> Evidence {
    let settings = settings(Path::new("clip.mp4"));
    Evidence::new(world, &settings, UVec2::new(1080, 1920))
}

fn kinds(evidence: &Evidence) -> Vec<Value> {
    evidence
        .log
        .events()
        .iter()
        .map(|event| serde_json::to_value(&event.kind).unwrap())
        .collect()
}

fn status(world: &mut World, kind: protocol::ActorStatusKind) {
    let mut client = world.resource_mut::<ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    let event = protocol::ActorEvent::Status(protocol::ActorStatusEvent {
        runtime_id: TARGET,
        kind,
        data: 0,
    });
    stream
        .submit(sequence, protocol::WorldEvent::Actor(event))
        .unwrap();
    stream.poll([4.5, 2.620_01, 8.5], 0);
    assert_eq!(stream.committed_sequence(), sequence);
}

#[test]
fn only_the_players_own_attacks_make_hits_and_kills() {
    let (mut world, _packets) = world();
    let mut evidence = evidence(&mut world);
    status(&mut world, protocol::ActorStatusKind::Hurt);
    evidence.watch_combat(&world);
    evidence.observe(&world, 0);
    assert!(kinds(&evidence).is_empty(), "someone else's hit");
    attack(&mut world);
    assert_eq!(last_attack(&world).unwrap().hit.runtime_id, TARGET);
    evidence.watch_combat(&world);
    evidence.observe(&world, 1);
    status(&mut world, protocol::ActorStatusKind::Hurt);
    evidence.watch_combat(&world);
    evidence.observe(&world, 2);
    status(&mut world, protocol::ActorStatusKind::Death);
    evidence.watch_combat(&world);
    evidence.observe(&world, 3);
    evidence.watch_combat(&world);
    evidence.observe(&world, 4);
    let kinds = kinds(&evidence);
    let names: Vec<_> = kinds.iter().map(|kind| kind["kind"].clone()).collect();
    assert_eq!(names, [json!("combat_hit"), json!("kill")]);
    assert_eq!(evidence.log.events()[1].frame_index, 3);
}

/// The client remembers only its latest attack, and a slow recording captures frames rarely.
#[test]
fn a_hit_between_captured_frames_is_kept_for_the_next_one() {
    let (mut world, _packets) = world();
    let mut evidence = evidence(&mut world);
    attack(&mut world);
    assert_eq!(last_attack(&world).unwrap().hit.runtime_id, TARGET);
    evidence.watch_combat(&world);
    world.insert_resource(client_interaction::melee::MeleeRuntime::default());
    status(&mut world, protocol::ActorStatusKind::Hurt);
    evidence.watch_combat(&world);
    evidence.observe(&world, 7);
    assert_eq!(kinds(&evidence)[0]["kind"], "combat_hit");
    assert_eq!(evidence.log.events()[0].frame_index, 7);
}

#[test]
fn a_status_from_before_an_attack_is_not_its_hit() {
    let (mut world, _packets) = world();
    let mut evidence = evidence(&mut world);
    status(&mut world, protocol::ActorStatusKind::Hurt);
    attack(&mut world);
    assert_eq!(last_attack(&world).unwrap().hit.runtime_id, TARGET);
    evidence.watch_combat(&world);
    evidence.watch_combat(&world);
    evidence.observe(&world, 0);
    assert!(kinds(&evidence).is_empty(), "{:?}", kinds(&evidence));
}

/// Servers reuse actor ids, so a death after a transfer may be a stranger's.
#[test]
fn an_attack_earns_nothing_in_the_next_session() {
    use client_shell::ui_resources::UiRuntimeResource;
    use client_ui::ui_runtime::UiRuntime;
    let (mut world, _packets) = world();
    let mut evidence = evidence(&mut world);
    attack(&mut world);
    assert_eq!(last_attack(&world).unwrap().hit.runtime_id, TARGET);
    world.insert_resource(UiRuntimeResource(UiRuntime::new(1)));
    evidence.watch_combat(&world);
    let (mut next, _next_packets) = self::world();
    world.insert_resource(next.remove_resource::<ClientWorld>().unwrap());
    world.insert_resource(UiRuntimeResource(UiRuntime::new(2)));
    status(&mut world, protocol::ActorStatusKind::Death);
    evidence.watch_combat(&world);
    evidence.observe(&world, 0);
    assert!(kinds(&evidence).is_empty(), "{:?}", kinds(&evidence));
}

#[test]
fn a_camera_path_logs_each_keyframe_it_reaches_after_recording_starts() {
    let (mut world, _packets) = world();
    let keyframe = |t: f32| Keyframe {
        t,
        position: [t, 64.0, 0.0],
        yaw: 0.0,
        pitch: 0.0,
        fov: None,
        easing: None,
    };
    let path = CameraPath {
        keyframes: vec![keyframe(0.0), keyframe(1.0), keyframe(2.0)],
        easing: Default::default(),
        looping: false,
        hide_hand: false,
    };
    world.insert_resource(ScriptedCamera::playing(path.clone(), 10.0, 0.5));
    let mut evidence = evidence(&mut world);
    for (frame, elapsed) in [(0, 0.6), (1, 1.0), (2, 1.5)] {
        world.insert_resource(ScriptedCamera::playing(path.clone(), 10.0, elapsed));
        evidence.observe(&world, frame);
    }
    world.insert_resource(ScriptedCamera::playing(path, 30.0, 0.0));
    evidence.observe(&world, 3);
    let reached: Vec<_> = kinds(&evidence)
        .iter()
        .map(|kind| kind["index"].clone())
        .collect();
    assert_eq!(reached, [json!(1), json!(0)], "a new path starts over");
}

#[test]
fn a_shader_pack_is_reported_only_while_a_camera_draws_it() {
    let (mut world, _packets) = world();
    let camera = world.spawn(FlyCamera::default()).id();
    let mut evidence = evidence(&mut world);
    world.insert_resource(ShaderPackStatus::Ready("/packs/Dusk.zip".into()));
    evidence.observe(&world, 0);
    assert!(kinds(&evidence).is_empty(), "loaded but not drawn");
    world.entity_mut(camera).insert(ShaderPackRendering);
    evidence.observe(&world, 1);
    world.entity_mut(camera).remove::<ShaderPackRendering>();
    evidence.observe(&world, 2);
    let shader = |name: Value| json!({ "kind": "shader_toggled", "shader_pack": name });
    assert_eq!(
        kinds(&evidence),
        [shader(json!("Dusk")), shader(json!(null))]
    );
}

/// Everything written for a remote session, searched for what must never leave the machine.
#[test]
fn written_sidecars_never_hold_the_server_or_a_private_name() {
    let directory = tempfile::tempdir().unwrap();
    let video = directory.path().join("clip.mp4");
    let (mut world, _packets) = world();
    world.spawn((FlyCamera::default(), ShaderPackRendering));
    world.insert_resource(ShaderPackStatus::Ready(
        "/Users/someone/packs/play.example.net 10.1.2.3 me@example.org.zip".into(),
    ));
    let mut evidence = Evidence::new(&mut world, &settings(&video), UVec2::new(1080, 1920));
    evidence.record_frame_time(&world);
    evidence.observe(&world, 0);
    let outcome = Outcome {
        encoder: video_encode::Encoder::Software,
        size: evidence.size(),
        frames: 1,
        dropped_frames: 0,
        filled_frames: 0,
        complete: true,
    };
    let written = evidence.write(&video, outcome).unwrap();
    let manifest = std::fs::read_to_string(&written.paths.manifest).unwrap();
    let events = std::fs::read_to_string(&written.paths.events).unwrap();
    let document: Value = serde_json::from_str(&manifest).unwrap();
    assert_eq!(document["server_type"], "remote");
    assert_eq!(
        document["resolution"],
        json!({ "width": 1080, "height": 1920 })
    );
    for private in ["example", "19132", "10.1.2.3", "someone", "/packs"] {
        assert!(!manifest.contains(private), "{private} in {manifest}");
        assert!(!events.contains(private), "{private} in {events}");
    }
}

#[test]
fn a_loopback_server_is_local_and_leaving_does_not_forget_a_remote_one() {
    let (mut world, _packets) = world();
    world.insert_resource(SessionController::default().with_address(Some("127.0.0.1:19132")));
    assert_eq!(server_type(&world), ServerType::Local);
    let mut evidence = evidence(&mut world);
    assert_eq!(evidence.server_type, ServerType::Local);
    world.insert_resource(SessionController::default().with_address(Some(SERVER)));
    evidence.observe(&world, 0);
    world.insert_resource(ClientWorld::default());
    assert_eq!(server_type(&world), ServerType::None);
    evidence.observe(&world, 1);
    assert_eq!(evidence.server_type, ServerType::Remote);
}

/// Applying global packs changes what is drawn; choosing them in settings does not yet.
#[test]
fn a_pack_change_is_reported_when_applied_and_not_while_staged() {
    let (mut world, _packets) = world();
    let id = uuid::Uuid::from_u128(7);
    let pack = resource_pack::InstalledPack {
        id,
        version: [1, 0, 0],
        name: "Faithful from play.example.net".into(),
        description: String::new(),
        min_engine_version: None,
        subpacks: Vec::new(),
        revision: 0,
    };
    let applied = resource_pack::ActivePack {
        settings: Default::default(),
        id,
        subpack: String::new(),
        revision: 0,
    };
    let show = |world: &mut World, snapshot: launcher::global_resources::Snapshot| {
        let mut menu = client_shell::menu::MenuRuntime::new(false, 2, "Player".into());
        menu.content.global_resources = std::sync::Arc::new(snapshot);
        world.insert_resource(menu);
    };
    show(&mut world, Default::default());
    let mut evidence = evidence(&mut world);
    show(
        &mut world,
        launcher::global_resources::Snapshot {
            active: vec![pack.clone()],
            applied_selection: Some(vec![applied.clone()]),
            ..Default::default()
        },
    );
    evidence.observe(&world, 0);
    show(
        &mut world,
        launcher::global_resources::Snapshot {
            available: vec![pack],
            applied_selection: Some(vec![applied]),
            ..Default::default()
        },
    );
    evidence.observe(&world, 1);
    let kinds = kinds(&evidence);
    assert_eq!(kinds.len(), 1, "{kinds:?}");
    assert_eq!(kinds[0]["kind"], "pack_changed");
    let reported = &kinds[0]["resource_packs"][0];
    assert_eq!(reported["source"], "global");
    assert_eq!(reported["id"], id.to_string());
    let name = reported["name"].as_str().unwrap();
    assert!(name.starts_with("Faithful"), "{name}");
    assert!(!name.contains("example"), "{name}");
}

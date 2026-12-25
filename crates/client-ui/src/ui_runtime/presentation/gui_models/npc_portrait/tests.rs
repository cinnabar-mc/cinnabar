use super::super::super::super::UiRuntime;
use super::*;
use protocol::{ActorMetadata, ActorMetadataValue};

const WINDOW: [u32; 2] = [80, 96];
const NPC_RUNTIME_ID: u64 = 2;

/// A pack whose NPC is a plain two-block pillar.
fn pack() -> Arc<assets::SessionEntityPack> {
    let mut texture = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([24, 204, 176, 255]))
        .write_to(&mut texture, image::ImageFormat::Png)
        .unwrap();
    let files = vec![
        (
            "entity/guide.json".into(),
            br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{
                "identifier":"test:guide","materials":{"default":"entity"},
                "textures":{"default":"textures/entity/guide"},
                "geometry":{"default":"geometry.guide"},
                "render_controllers":["controller.render.guide"]}}}"#
                .to_vec(),
        ),
        (
            "models/entity/guide.geo.json".into(),
            br#"{"format_version":"1.12.0","minecraft:geometry":[{
                "description":{"identifier":"geometry.guide","texture_width":64,"texture_height":64},
                "bones":[{"name":"body","pivot":[0,0,0],
                    "cubes":[{"origin":[-4,0,-4],"size":[8,32,8],"uv":[0,0]}]}]}]}"#
                .to_vec(),
        ),
        (
            "render_controllers/guide.json".into(),
            br#"{"format_version":"1.8.0","render_controllers":{"controller.render.guide":{
                "geometry":"Geometry.default","materials":[{"*":"Material.default"}],
                "textures":["Texture.default"]}}}"#
                .to_vec(),
        ),
        ("textures/entity/guide.png".into(), texture.into_inner()),
    ];
    let compiled = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .expect("original fixture compiles");
    Arc::new(assets::SessionEntityPack {
        assets: Arc::new(assets::RuntimeEntityAssets::from_compiled(compiled.entities).unwrap()),
        textures: compiled.textures.into(),
        bindings: compiled.bindings.into(),
        equipment: None,
        material_report: None,
    })
}

/// A world holding the pack's NPC, looking away, with vanilla's portrait offsets.
fn world(pack: &assets::SessionEntityPack, marked: bool) -> chunk_pipeline::WorldStream {
    let mut stream = super::super::live_player::tests::player_stream(
        Arc::clone(&pack.assets),
        Arc::clone(&pack.assets),
    );
    let data = r#"{"portrait_offsets":{"translate":[-7,50,0],"scale":[1.75,1.75,1.75]}}"#;
    let metadata = [
        ActorMetadata {
            key: protocol_ids::ActorDataKey::HasNPC.wire_value(),
            value: ActorMetadataValue::Byte(i8::from(marked)),
        },
        ActorMetadata {
            key: protocol_ids::ActorDataKey::NPCData.wire_value(),
            value: ActorMetadataValue::String(data.into()),
        },
    ];
    stream
        .submit(
            2,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: NPC_RUNTIME_ID,
                kind: protocol::ActorKind::Entity {
                    identifier: "test:guide".into(),
                },
                position: [0.0, 0.0, 3.0],
                velocity: [0.0; 3],
                pitch: 20.0,
                yaw: 135.0,
                head_yaw: 135.0,
                body_yaw: 135.0,
                held_item: Default::default(),
                metadata: Arc::from(metadata),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(1);
    stream
}

/// The dialogue's portrait window alone, in the corner of a one-to-one screen.
fn presentation() -> UiPresentationRuntime {
    let screen = serde_json::json!({"namespace":"npc_interact","npc_screen":{
        "type":"screen","controls":[{"window":{
            "type":"panel","size":WINDOW,"anchor_from":"top_left","anchor_to":"top_left",
            "clips_children":true,"controls":[{"model":{
                "type":"custom","renderer":"actor_portrait_renderer","size":["100%","150%"]}}]}}]}});
    let file = |path: &str, bytes: Vec<u8>| assets::UiFile {
        path: path.into(),
        bytes: bytes.into(),
    };
    let files = [
        file("ui/_global_variables.json", b"{}".to_vec()),
        file(
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/npc_interact_screen.json"]}"#.to_vec(),
        ),
        file(
            "ui/npc_interact_screen.json",
            serde_json::to_vec(&screen).unwrap(),
        ),
    ];
    let page = assets::UiAtlasPage {
        width: 1,
        height: 1,
        rgba8: vec![255; 4].into(),
    };
    let encoded = assets::encode_ui_catalog([1; 32], &[page], &[], &[], &files).unwrap();
    let mut ui = UiPresentationRuntime::with_hud(
        ui_engine::test_support::fixture_font(),
        crate::test_support::fixture_hud(),
    )
    .unwrap();
    ui.enable_json_ui_inline(Arc::new(assets::RuntimeUiAssets::decode(&encoded).unwrap()))
        .unwrap();
    ui.gui_models.enabled = true;
    ui
}

/// Paints one frame of an open dialogue.
fn paint(ui: &mut UiPresentationRuntime) -> image::RgbaImage {
    let mut runtime = UiRuntime::new(1);
    runtime.server_forms_mut().admit(
        protocol::FormRequestEvent {
            form_id: protocol::NPC_DIALOGUE_FORM_ID,
            kind: protocol::FormKind::NpcDialogue,
            title: None,
            json: "[]".into(),
            model: protocol::ServerFormModel::NpcDialogue(protocol::NpcDialogueForm {
                npc_unique_id: 2,
                scene_name: "".into(),
                npc_name: "Guide".into(),
                dialogue: "Hello".into(),
                buttons: Arc::from([]),
                open: true,
            }),
        },
        1,
        1,
        false,
    );
    let frame = ui
        .build(
            &player_state::PlayerState::new(1),
            &runtime,
            1_000,
            [320, 180],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    super::super::super::forms::snapshot::rasterize(&frame)
}

fn observe(
    ui: &mut UiPresentationRuntime,
    stream: &chunk_pipeline::WorldStream,
    artwork: &ActorArtworkPages,
) -> bool {
    let authority = stream.authority();
    let npc = authority.actor_lifetime(NPC_RUNTIME_ID).unwrap();
    ui.observe_npc_portrait(authority.actor_portrait_ui(npc), artwork)
}

/// An open dialogue draws its NPC inside the portrait window, and only there.
#[test]
fn the_dialogue_draws_its_npc_in_the_portrait_window() {
    let pack = pack();
    let stream = world(&pack, true);
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &pack.textures,
        &pack.bindings,
        &assets::actor_page_sharing(pack.assets.render_data()),
    );
    let mut ui = presentation();
    let empty = paint(&mut ui);

    assert!(observe(&mut ui, &stream, &artwork));
    assert!(
        !observe(&mut ui, &stream, &artwork),
        "an unchanged NPC repeats"
    );
    let shown = paint(&mut ui);
    let drawn: Vec<_> = shown
        .enumerate_pixels()
        .filter(|(x, y, pixel)| *pixel != empty.get_pixel(*x, *y))
        .map(|(x, y, _)| (x, y))
        .collect();
    assert!(!drawn.is_empty(), "the window stays empty");
    assert!(drawn.iter().all(|&(x, y)| x < WINDOW[0] && y < WINDOW[1]));
    // The model stands from the upper half of the window past its lower edge.
    assert!(drawn.iter().any(|&(_, y)| y < WINDOW[1] / 2));
    assert!(drawn.iter().any(|&(_, y)| y == WINDOW[1] - 1));

    assert!(ui.observe_npc_portrait(None, &artwork));
    assert!(!ui.observe_npc_portrait(None, &artwork));
    assert_eq!(paint(&mut ui), empty, "a closed dialogue keeps no portrait");
}

/// Vanilla draws a portrait only for an actor the server marks as an NPC.
#[test]
fn an_unmarked_actor_has_no_portrait() {
    let pack = pack();
    let stream = world(&pack, false);
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &pack.textures,
        &pack.bindings,
        &assets::actor_page_sharing(pack.assets.render_data()),
    );
    let mut ui = presentation();
    assert!(!observe(&mut ui, &stream, &artwork));
    assert!(ui.gui_models.npc_portrait.pages.is_empty());
}

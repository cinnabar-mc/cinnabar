//! A pack's paper doll with `use_live_player` on a screen: it draws the session's player, whose
//! server-changed skin need not fit the menu model built from the launcher's own skin.

use std::sync::Arc;

use serde_json::{Value, json};
use ui::{UiMeshVertex, UiNode, UiNodeId, UiVisual};

use super::super::super::player_preview::{PreviewView, Rig, renderer_frame};
use super::tests::{player_catalog_geometry, player_stream};
use super::*;

/// The server doubles the classic canvas.
const SESSION_SIDE: usize = 128;
const YAW: f32 = 30.0;
const TILT: f32 = -10.0;

/// The server's own geometry: the standard bones on the doubled canvas and one of its own.
fn geometry(identifier: &str) -> String {
    let cube = |origin: [i32; 3], size: [i32; 3], uv: [i32; 2]| json!([{"origin": origin, "size": size, "uv": uv}]);
    json!({"format_version": "1.12.0", "minecraft:geometry": [{
        "description": {"identifier": identifier,
            "texture_width": SESSION_SIDE, "texture_height": SESSION_SIDE},
        "bones": [
            {"name": "root", "pivot": [0, 0, 0]},
            {"name": "body", "parent": "root", "pivot": [0, 24, 0],
                "cubes": cube([-4, 12, -2], [8, 12, 4], [16, 16])},
            {"name": "head", "parent": "body", "pivot": [0, 24, 0],
                "cubes": cube([-4, 24, -4], [8, 8, 8], [0, 0])},
            {"name": "badge", "parent": "body", "pivot": [0, 24, 0],
                "cubes": cube([-2, 16, -3], [4, 4, 1], [96, 96])},
            {"name": "rightArm", "parent": "body", "pivot": [-5, 22, 0],
                "cubes": cube([-8, 12, -2], [4, 12, 4], [40, 16])},
            {"name": "leftLeg", "parent": "root", "pivot": [2, 12, 0],
                "cubes": cube([0, 0, -2], [4, 12, 4], [16, 48])}
        ]
    }]})
    .to_string()
}

/// The session skin: one flat colour per part on the faces `geometry` unwraps, the rest clear.
pub(super) fn session_pixels() -> Vec<u8> {
    let mut pixels = vec![0; SESSION_SIDE * SESSION_SIDE * 4];
    for ([x, y], [width, height], color) in [
        ([0, 0], [32, 16], [224, 172, 130, 255]),
        ([16, 16], [24, 16], [40, 110, 200, 255]),
        ([40, 16], [16, 16], [200, 90, 60, 255]),
        ([16, 48], [16, 16], [70, 70, 90, 255]),
        ([96, 96], [10, 5], [240, 200, 40, 255]),
        // The eyes, on the face's two halves.
        ([9, 12], [2, 1], [30, 30, 30, 255]),
        ([13, 12], [2, 1], [30, 30, 30, 255]),
    ] {
        for row in y..y + height {
            for column in x..x + width {
                let at = (row * SESSION_SIDE + column) * 4;
                pixels[at..at + 4].copy_from_slice(&color);
            }
        }
    }
    pixels
}

/// A session whose server gave the local player its own skin, already prepared and posed.
pub(super) fn session() -> chunk_pipeline::WorldStream {
    let catalog = player_catalog_geometry(geometry("geometry.test_player").into_bytes());
    let mut stream = player_stream(Arc::clone(&catalog), catalog);
    let skin = protocol::PlayerSkin::Standard(render_api::StandardSkin {
        width: SESSION_SIDE as u32,
        height: SESSION_SIDE as u32,
        rgba8: session_pixels().into(),
        cape: None,
        geometry: Some(Arc::new(render_api::SkinGeometrySource {
            resource_patch: r#"{"geometry":{"default":"geometry.session"}}"#.into(),
            geometry_data: geometry("geometry.session").into(),
            animations: Arc::from([]),
        })),
    });
    let entry = protocol::PlayerListEntry::Add {
        uuid: [0; 16],
        unique_id: 1,
        username: "Offline".into(),
        verified: true,
        xuid: "".into(),
        skin,
    };
    let event = protocol::PlayerListUpdateEvent {
        entries: Arc::from([entry]),
    };
    stream
        .submit(
            2,
            protocol::WorldEvent::Actor(protocol::ActorEvent::PlayerList(event)),
        )
        .unwrap();
    test_time::eventually("the session skin's geometry is prepared", || {
        stream.advance_actor_interpolation_frame(0);
        let local = stream.authority().local_player_ui();
        local.rig().is_some_and(|rig| rig.skin_geometry.is_some())
    });
    stream.advance_actor_interpolation_ticks(1);
    stream
}

/// The launcher's own skin: a classic canvas of one colour the session's skin has nowhere.
pub(super) fn launcher_pixels() -> Vec<u8> {
    [10, 200, 90, 255].repeat(64 * 64)
}

/// The client in that session: the launcher's classic skin models the menu doll while the
/// preview's texture is the session's.
pub(super) fn presentation(stream: &chunk_pipeline::WorldStream) -> UiPresentationRuntime {
    let mut ui = UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    ui.gui_models.enabled = true;
    let classic = render_api::StandardSkin {
        geometry: None,
        width: 64,
        height: 64,
        rgba8: launcher_pixels().into(),
        cape: None,
    };
    test_time::eventually("the menu model is prepared", || {
        ui.set_menu_preview_skin(&classic)
    });
    let local = || Some(stream.authority().local_player_ui());
    let own = render_model::ActorSkinPixels {
        width: classic.width,
        height: classic.height,
        rgba8: classic.rgba8.clone(),
    };
    let worn = super::super::super::player_preview::local_preview_skin(local(), &own).unwrap();
    assert_eq!(worn.len(), SESSION_SIDE * SESSION_SIDE * 4);
    ui.set_player_preview_skin(Some(&worn), Default::default());
    ui.capture_hud_player_reference(local(), false);
    ui
}

/// The properties of the pack's dolls, `live` being `use_live_player`.
pub(super) fn properties(
    live: Option<bool>,
    rotation: &str,
) -> std::collections::BTreeMap<String, Value> {
    let mut data: std::collections::BTreeMap<_, _> = [
        ("use_selected_skin", json!(false)),
        ("camera_tilt_degrees", json!(TILT)),
        ("starting_rotation", json!(YAW)),
        ("rotation", json!(rotation)),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into();
    if let Some(live) = live {
        data.insert("use_live_player".to_owned(), json!(live));
    }
    data
}

/// What a screen's `paper_doll_renderer` control with `data` draws beside the HUD, and whether
/// it drew the captured actor's bone palette.
fn screen_doll(
    ui: &mut UiPresentationRuntime,
    data: &std::collections::BTreeMap<String, Value>,
) -> (Vec<UiMeshVertex>, bool) {
    let bounds = crate::ui_runtime::presentation::rect(0.0, 0.0, 96.0, 112.0).unwrap();
    // The pointer rests on the doll's centre, so a gesture doll looks straight ahead.
    let control = [0.0, 0.0, 96.0, 112.0];
    let (view, _) = renderer_frame(
        "paper_doll_renderer",
        data,
        control,
        1.0,
        Some([48.0, 56.0]),
    );
    ui.preview.hud_preview_view = PreviewView::Hud;
    ui.preview.player_preview_view = view;
    let icon = ui.player_preview_icon().unwrap();
    let mut nodes =
        vec![
            UiNode::new(UiNodeId::new(1), None, bounds).with_visual(UiVisual::Sprite {
                texture_page: icon.page,
                uv: icon.uv,
                color: [255; 4],
            }),
        ];
    ui.apply_gui_models_in(
        &mut nodes,
        bounds,
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
        1..1,
    );
    match nodes[0].visual() {
        UiVisual::Mesh(mesh) => (mesh.vertices().to_vec(), false),
        UiVisual::TintedMesh { mesh, .. } => {
            let model = ui.gui_models.screen_model.lock().unwrap();
            (model.reference_vertices(mesh), true)
        }
        other => panic!("the doll left its placeholder: {other:?}"),
    }
}

/// The session's posed geometry as a doll turned `YAW` under `TILT` shows it: on-screen
/// positions within the control, and the texels of the session's canvas it samples.
fn expected(ui: &UiPresentationRuntime) -> Vec<([f32; 2], [f32; 2])> {
    use super::super::super::player_preview::{PREVIEW_HEIGHT, PREVIEW_WIDTH};
    let fixed = PreviewView::Doll {
        yaw: YAW,
        tilt: TILT,
    };
    let rig = Rig::new(Default::default(), fixed, 0.0, [false; 2]);
    ui.gui_models
        .live_player
        .vertices
        .iter()
        .map(|vertex| {
            let [x, y] = rig.project(*vertex).screen;
            (
                [x / PREVIEW_WIDTH as f32, y / PREVIEW_HEIGHT as f32],
                vertex.uv.map(|edge| edge * SESSION_SIDE as f32),
            )
        })
        .collect()
}

/// The doll drew the launcher's biped with the session's texture, so every face sampled the
/// wrong texels of the doubled canvas and the server's own bones were missing.
#[test]
fn a_live_doll_draws_the_session_geometry_its_texture_was_made_for() {
    let stream = session();
    let mut ui = presentation(&stream);
    for rotation in ["auto", "gesture_x"] {
        let (drawn, palette) = screen_doll(&mut ui, &properties(Some(true), rotation));
        let expected = expected(&ui);
        assert!(!expected.is_empty());
        assert_eq!(
            drawn.len(),
            expected.len(),
            "{rotation}: the doll draws another model than the session's"
        );
        for (vertex, (position, uv)) in drawn.iter().zip(expected) {
            let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-4;
            assert!(
                close(vertex.uv, uv),
                "{rotation}: {:?} samples not {uv:?}",
                vertex.uv
            );
            assert!(
                close(vertex.position, position),
                "{rotation}: {:?} is not {position:?}",
                vertex.position
            );
        }
        assert!(palette, "{rotation}: the doll poses the captured actor");
    }
}

/// Native draws only the bound skin without the property, so such a doll stays the menu model.
#[test]
fn a_doll_without_the_live_property_keeps_the_menu_model() {
    let stream = session();
    let mut ui = presentation(&stream);
    for rotation in ["auto", "gesture_x"] {
        let absent = screen_doll(&mut ui, &properties(None, rotation));
        assert!(!absent.1, "{rotation}");
        assert_ne!(absent.0.len(), expected(&ui).len());
        assert_eq!(
            screen_doll(&mut ui, &properties(Some(false), rotation)),
            absent,
            "{rotation}"
        );
    }
}

/// Before the first capture of a frame, and outside a world, the menu model stands in.
#[test]
fn a_live_doll_without_a_fresh_capture_keeps_the_menu_model() {
    let stream = session();
    let mut ui = presentation(&stream);
    for rotation in ["auto", "gesture_x"] {
        let menu = screen_doll(&mut ui, &properties(None, rotation));
        ui.begin_live_capture();
        assert_eq!(
            screen_doll(&mut ui, &properties(Some(true), rotation)),
            menu,
            "{rotation}"
        );
        ui.capture_hud_player_reference(Some(stream.authority().local_player_ui()), false);
        assert!(screen_doll(&mut ui, &properties(Some(true), rotation)).1);
    }
}

/// Opens the personal inventory over a pack whose screen holds only `controls`.
pub(super) fn open_inventory(
    ui: &mut UiPresentationRuntime,
    controls: Value,
) -> (player_state::PlayerState, crate::ui_runtime::UiRuntime) {
    ui.enable_json_ui_inline(crate::test_support::container_carrier())
        .unwrap();
    ui.gui_scale_preference = Some(3);
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = crate::test_support::inventory_session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let screen = json!({"namespace": "crafting", "inventory_screen": {
        "type": "screen", "controls": controls
    }});
    runtime.set_server_ui(Some(Arc::new(
        crate::ui_runtime::presentation::ServerUiPack {
            ui_layers: vec![vec![(
                "ui/crafting.json".into(),
                screen.to_string().into_bytes(),
            )]],
            ..Default::default()
        },
    )));
    ui.hud.hud_frame.player_preview = ui.player_preview_icon();
    (player, runtime)
}

/// Builds one frame at `now` milliseconds.
pub(super) fn build(
    ui: &mut UiPresentationRuntime,
    player: &player_state::PlayerState,
    runtime: &crate::ui_runtime::UiRuntime,
    now: u64,
) {
    ui.build(
        player,
        runtime,
        now,
        [720, 480],
        ui::DpiScale::new(1.0).unwrap(),
    )
    .unwrap();
}

/// The property reaches the doll through a pack's own inventory screen, in the first frame it
/// shows. The screen's two dolls draw beside the HUD's model.
#[test]
fn a_pack_inventory_screen_draws_its_live_dolls_from_the_session_player() {
    let doll = |rotation: &str, left: i32| {
        let mut doll = json!(properties(Some(true), rotation));
        doll["type"] = json!("custom");
        doll["renderer"] = json!("paper_doll_renderer");
        doll["size"] = json!([60, 117]);
        doll["offset"] = json!([left, 0]);
        json!({rotation: doll})
    };
    let stream = session();
    let mut ui = presentation(&stream);
    let (player, runtime) =
        open_inventory(&mut ui, json!([doll("auto", -40), doll("gesture_x", 40)]));
    build(&mut ui, &player, &runtime, 0);
    let frame = ui.publication.last_frame.as_ref().unwrap();
    let drawn: Vec<_> = frame
        .nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Mesh(mesh) | UiVisual::TintedMesh { mesh, .. } => Some(mesh.vertices().len()),
            _ => None,
        })
        .collect();
    assert_eq!(drawn, [expected(&ui).len(); 2]);
}

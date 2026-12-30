//! Each shown emote is performed by its own player.

use std::sync::Arc;

use cosmetics::emotes::Item;
use glam::Affine3A;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
use ui::{UiNode, UiNodeId, UiVisual};

use super::super::live_player::tests::{player_catalog_geometry, player_stream};
use super::*;
use crate::ui_runtime::UiRuntime;

const BIPED: &[u8] = br#"{"format_version":"1.12.0","minecraft:geometry":[{
    "description":{"identifier":"geometry.test_player","texture_width":64,"texture_height":64},"bones":[
    {"name":"root","pivot":[0,0,0]},
    {"name":"waist","parent":"root","pivot":[0,11,0]},
    {"name":"body","parent":"waist","pivot":[0,22,0],"cubes":[{"origin":[-3,11,-2],"size":[6,11,4],"uv":[0,0]}]},
    {"name":"head","parent":"body","pivot":[0,24,0]},
    {"name":"leftArm","parent":"body","pivot":[4,20,0]},
    {"name":"rightArm","parent":"body","pivot":[-4,20,0]},
    {"name":"leftLeg","parent":"root","pivot":[2,11,0]},
    {"name":"rightLeg","parent":"root","pivot":[-2,11,0]}]}]}"#;

/// A one-shot dance that tips the body and travels beyond the standing frame.
fn tip(id: &str, rotation: [f64; 4]) -> Item {
    cosmetics::test_support::emote_clip(
        id,
        id,
        true,
        &serde_json::json!({"version": 1, "duration": 2, "loop": false, "tracks": [{"joint": "body", "keys": [
            {"time": 0, "rotation": [0, 0, 0, 1], "offset": [0, 0, 0]},
            {"time": 2, "rotation": rotation, "offset": [3, -3, 0]},
        ]}]}),
    )
}

fn stream() -> chunk_pipeline::WorldStream {
    let catalog = player_catalog_geometry(BIPED.to_vec());
    player_stream(Arc::clone(&catalog), catalog)
}

fn presentation() -> UiPresentationRuntime {
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    presentation.gui_models.enabled = true;
    presentation.set_player_preview_skin(Some(&[255; 64 * 64 * 4]), Default::default());
    presentation
}

fn performed(presentation: &UiPresentationRuntime, index: usize) -> Option<Vec<Affine3A>> {
    let body = &presentation.gui_models.emote_previews.performers[index]
        .player
        .body;
    body.geometry.as_ref().map(|_| body.transforms.clone())
}

/// The body frames of the live player `seconds` into `emote`.
fn reference(stream: &chunk_pipeline::WorldStream, emote: Item, seconds: f64) -> Vec<Affine3A> {
    let mut presentation = presentation();
    let local = stream.authority().local_player_ui();
    presentation.capture_hud_player_with_emote(Some(local), false, Some((emote, seconds)));
    presentation.gui_models.live_player.body.transforms.clone()
}

#[test]
fn slices_perform_the_listed_dances_and_restart_one_shot_clips() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let [first, second] = [
        tip("fixture:sideways", [0.0, 0.0, 1.0, 0.0]),
        tip("fixture:forwards", [1.0, 0.0, 0.0, 0.0]),
    ];
    cosmetics::emotes::activate(&[first, second]);
    let (stream, mut presentation) = (stream(), presentation());
    let mut runtime = UiRuntime::new(1);
    // The wheel equips only the second dance, while the picker lists both in catalog order.
    let mut equipped = [const { None }; EMOTE_SLOT_COUNT];
    equipped[0] = Some(second.id().to_owned());
    runtime.emotes_mut().apply_preferences(Some(&equipped));
    runtime.emotes_mut().open();
    let halfway = [first, second].map(|emote| reference(&stream, emote, 1.0));
    assert_ne!(halfway[0], halfway[1]);
    let capture = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime, now| {
        let local = stream.authority().local_player_ui();
        presentation.capture_emote_previews(Some(local), runtime.emotes(), now);
        std::array::from_fn(|index| performed(presentation, index))
    };
    let mut wheel = [const { None }; EMOTE_PREVIEW_COUNT];
    wheel[0] = Some(halfway[1].clone());
    let mut picker = wheel.clone();
    picker[EMOTE_SLOT_COUNT..][..2].clone_from_slice(&halfway.clone().map(Some));
    assert_eq!(capture(&mut presentation, &runtime, 1_000), wheel);
    // Two whole clips later the dance is halfway through again, not held on its last pose.
    assert_eq!(capture(&mut presentation, &runtime, 5_000), wheel);
    runtime.emotes_mut().change_emotes();
    assert_eq!(capture(&mut presentation, &runtime, 1_000), picker);
    runtime.emotes_mut().close();
    assert_eq!(
        capture(&mut presentation, &runtime, 1_000),
        [const { None }; EMOTE_PREVIEW_COUNT]
    );
}

#[test]
fn each_placeholder_draws_its_own_performer_beside_the_hud_doll() {
    let _catalog = cosmetics::test_support::catalog_lock();
    let clips = [
        tip("fixture:sideways", [0.0, 0.0, 1.0, 0.0]),
        tip("fixture:forwards", [1.0, 0.0, 0.0, 0.0]),
    ];
    cosmetics::emotes::activate(&clips);
    let (stream, mut presentation) = (stream(), presentation());
    let mut runtime = UiRuntime::new(1);
    runtime.emotes_mut().open();
    let local = stream.authority().local_player_ui();
    presentation.capture_hud_player(Some(local), false);
    presentation.capture_emote_previews(Some(local), runtime.emotes(), 1_000);
    presentation.preview.player_preview_view = player_preview::PreviewView::Hud;
    let icons = [
        presentation.player_preview_icon(),
        presentation.emote_preview_icon(0),
        presentation.emote_preview_icon(1),
        presentation.emote_preview_icon(2),
    ]
    .map(|icon| icon.expect("the preview page is resident"));
    let bounds = crate::ui_runtime::presentation::rect(0.0, 0.0, 96.0, 112.0).unwrap();
    let mut nodes: Vec<_> = (1..)
        .zip(icons)
        .map(|(id, icon)| {
            UiNode::new(UiNodeId::new(id), None, bounds).with_visual(UiVisual::Sprite {
                texture_page: icon.page,
                uv: icon.uv,
                color: [255; 4],
            })
        })
        .collect();
    presentation.apply_gui_models(&mut nodes);
    for node in &nodes[..3] {
        assert!(
            matches!(node.visual(), UiVisual::TintedMesh { mesh, .. } if mesh.is_skinned()),
            "{:?}",
            node.visual()
        );
    }
    assert!(
        matches!(nodes[3].visual(), UiVisual::Sprite { .. }),
        "an empty slot has no performer"
    );
    for (performer, node) in presentation
        .gui_models
        .emote_previews
        .performers
        .iter()
        .zip(&nodes[1..3])
    {
        let UiVisual::TintedMesh { mesh, .. } = node.visual() else {
            panic!("occupied slot needs a live mesh");
        };
        let model = performer.model.lock().unwrap();
        assert!(
            model.reference_vertices(mesh).iter().all(|vertex| {
                vertex
                    .position
                    .into_iter()
                    .all(|axis| (0.0..=1.0).contains(&axis))
            }),
            "a traveling emote must stay inside its preview"
        );
    }
    assert!(presentation.player_model_drawn());
    let viewport = ui::UiRect::new(
        ui::UiPoint::new(0.0, 0.0).unwrap(),
        ui::UiPoint::new(96.0, 112.0).unwrap(),
    )
    .unwrap();
    let draw = ui::RetainedDraw::build(
        &nodes,
        viewport,
        ui::UiScale::default(),
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
    )
    .unwrap();
    let models = presentation.gui_models.skinned_models();
    let poses = super::super::hud_model::model_poses(models, &draw, &nodes, 1.0, [96, 112]);
    assert_eq!(
        poses.iter().map(|pose| pose.scope).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    let screens = [0, 1, 2].map(|index: usize| poses[index].bones[0].screen);
    assert_ne!(
        screens[0], screens[1],
        "the doll does not dance with the wheel"
    );
    assert_ne!(screens[1], screens[2], "slices dance apart");
}

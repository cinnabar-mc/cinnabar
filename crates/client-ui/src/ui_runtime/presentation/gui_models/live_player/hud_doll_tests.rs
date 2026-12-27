use std::sync::Arc;

use ui::{IconRef, UiNode, UiNodeId, UiVisual};

use super::super::super::player_preview::PreviewView;
use super::tests::{player_catalog_geometry, player_stream};
use super::*;

/// Original geometry whose body, head and limbs differ from the standard biped preview.
fn session_player() -> chunk_pipeline::WorldStream {
    let catalog = player_catalog_geometry(
        br#"{"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.test_player","texture_width":64,"texture_height":64},"bones":[
        {"name":"root","pivot":[0,0,0]},
        {"name":"body","parent":"root","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16]}]},
        {"name":"head","parent":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]},
        {"name":"rightArm","parent":"body","pivot":[-5,22,0],"cubes":[{"origin":[-8,12,-2],"size":[4,12,4],"uv":[40,16]}]},
        {"name":"leftLeg","parent":"root","pivot":[2,12,0],"cubes":[{"origin":[0,0,-2],"size":[4,12,4],"uv":[16,48]}]}]}]}"#
            .to_vec(),
    );
    player_stream(Arc::clone(&catalog), catalog)
}

#[test]
fn hud_doll_keeps_its_live_pose_while_the_inventory_shows_its_own_doll() {
    let stream = session_player();
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    presentation.gui_models.enabled = true;
    presentation.set_player_preview_skin(Some(&[255; 64 * 64 * 4]), Default::default());
    let preview = IconRef {
        color_mask: None,
        page: u16::MAX,
        uv: [0, 0, 96, 112],
        glint: false,
    };
    presentation.preview.player_preview_icon = Some(preview);
    presentation.capture_hud_player_reference(Some(stream.authority().local_player_ui()), false);
    // The HUD paints its doll first; the inventory's live renderer paints after it.
    presentation.preview.hud_preview_view = PreviewView::Hud;
    presentation.preview.player_preview_view = PreviewView::Live {
        offset: [40.0, -25.0],
    };
    let bounds = crate::ui_runtime::presentation::rect(0.0, 0.0, 96.0, 112.0).unwrap();
    let placeholder = |id| {
        UiNode::new(UiNodeId::new(id), None, bounds).with_visual(UiVisual::Sprite {
            texture_page: preview.page,
            uv: preview.uv,
            color: [255; 4],
        })
    };
    let mut nodes = vec![placeholder(1), placeholder(2)];
    presentation.apply_gui_models_in(
        &mut nodes,
        bounds,
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
        0..1,
    );
    let (
        UiVisual::TintedMesh { mesh: hud, .. },
        UiVisual::TintedMesh {
            mesh: inventory, ..
        },
    ) = (nodes[0].visual(), nodes[1].visual())
    else {
        panic!("both dolls draw the live actor's palette");
    };
    assert!(hud.is_skinned() && inventory.is_skinned());
    let draw = ui::RetainedDraw::build(
        &nodes,
        bounds,
        ui::UiScale::default(),
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
    )
    .unwrap();
    let poses = super::super::hud_model::model_poses(
        presentation.gui_models.skinned_models(),
        &draw,
        &nodes,
        1.0,
        [96, 112],
    );
    assert_eq!(poses.len(), 2);
    assert_ne!(
        poses[0].bones, poses[1].bones,
        "each doll draws with its own view"
    );
    let expected = |view| {
        presentation
            .project_gui_player_mesh(
                &presentation.gui_player_sources(view).unwrap(),
                [None, None],
                view,
            )
            .unwrap()
    };
    let projected = presentation
        .gui_models
        .hud_model
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .reference_vertices(hud);
    let expected_hud = expected(PreviewView::Hud);
    assert_eq!(projected.len(), expected_hud.vertices().len());
    for (actual, expected) in projected.iter().zip(expected_hud.vertices()) {
        assert!(
            actual
                .position
                .iter()
                .zip(expected.position)
                .all(|(a, b)| (*a - b).abs() < 1e-5),
            "the HUD must retain its live pose beside the inventory"
        );
        assert!(
            actual
                .uv
                .iter()
                .zip(expected.uv)
                .all(|(a, b)| (*a - b).abs() < 1e-4)
        );
        assert!((actual.model_light - expected.model_light).abs() < 1e-5);
    }
}

/// A presentation holding a captured actor, with one control showing the player preview.
fn doll(view: PreviewView) -> (UiPresentationRuntime, Vec<UiNode>, ui::UiRect) {
    let stream = session_player();
    let mut presentation =
        UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    presentation.gui_models.enabled = true;
    presentation.set_player_preview_skin(Some(&[255; 64 * 64 * 4]), Default::default());
    let preview = IconRef {
        color_mask: None,
        page: u16::MAX,
        uv: [0, 0, 96, 112],
        glint: false,
    };
    presentation.preview.player_preview_icon = Some(preview);
    presentation.capture_hud_player_reference(Some(stream.authority().local_player_ui()), false);
    presentation.preview.hud_preview_view = view;
    presentation.preview.player_preview_view = view;
    let bounds = crate::ui_runtime::presentation::rect(0.0, 0.0, 96.0, 112.0).unwrap();
    let node = UiNode::new(UiNodeId::new(1), None, bounds).with_visual(UiVisual::Sprite {
        texture_page: preview.page,
        uv: preview.uv,
        color: [255; 4],
    });
    (presentation, vec![node], bounds)
}

/// The on-screen width of the head's top face, in the live renderer's projection.
fn head_top_width(offset: [f32; 2]) -> f32 {
    let (presentation, mut nodes, bounds) = doll(PreviewView::Live { offset });
    presentation.apply_gui_models_in(
        &mut nodes,
        bounds,
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
        1..1,
    );
    let UiVisual::TintedMesh { mesh, .. } = nodes[0].visual() else {
        panic!("the live renderer draws the actor's palette");
    };
    let vertices = presentation
        .gui_models
        .screen_model
        .lock()
        .unwrap()
        .reference_vertices(mesh);
    // With no vertical offset the head's top face holds the highest vertices on screen.
    let top = vertices
        .iter()
        .map(|vertex| vertex.position[1])
        .fold(f32::INFINITY, f32::min);
    let face: Vec<f32> = vertices
        .iter()
        .filter(|vertex| vertex.position[1] < top + 1e-4)
        .map(|vertex| vertex.position[0])
        .collect();
    assert!(!face.is_empty());
    face.iter().copied().fold(f32::NEG_INFINITY, f32::max)
        - face.iter().copied().fold(f32::INFINITY, f32::min)
}

/// Native turns the head twice as far as the body: `atan(dx / 40) * 40` against `* 20`.
#[test]
fn the_live_renderer_turns_the_head_past_the_body_toward_the_pointer() {
    let facing = head_top_width([0.0, 0.0]);
    let turned = head_top_width([40.0, 0.0]);
    let degrees = (1.0_f32).atan() * 40.0;
    let expected = degrees.to_radians().cos() + degrees.to_radians().sin();
    assert!(
        (turned / facing - expected).abs() < 0.02,
        "a head turned {degrees} degrees widens {expected} times, got {}",
        turned / facing
    );
}

/// Outside a world, or before the first capture, the live renderer poses the menu model.
#[test]
fn the_live_renderer_keeps_the_menu_model_without_a_fresh_capture() {
    let (mut presentation, mut nodes, bounds) = doll(PreviewView::Live { offset: [0.0; 2] });
    presentation.begin_live_capture();
    presentation.apply_gui_models_in(
        &mut nodes,
        bounds,
        ui::SafeArea::ZERO,
        ui::TextEffects::default(),
        1..1,
    );
    let UiVisual::Mesh(mesh) = nodes[0].visual() else {
        panic!("the menu model is not a palette mesh");
    };
    assert!(!mesh.is_skinned());
    assert!(presentation.live_renderer_shown());
}

/// A non-uniformly scaled model shears its rotated head, which the turn never decomposes.
#[test]
fn the_head_turn_holds_under_non_uniform_model_scale() {
    let facing = Affine3A::from_scale(Vec3::new(-1.0, 1.0, -1.0));
    let frame = Affine3A::from_scale(Vec3::new(2.0, 1.0, 1.0)) * facing;
    let pivot = Vec3::new(0.0, 24.0, 0.0);
    let rotation = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
    let live = LivePlayer {
        head: Some(CapturedHead {
            frame,
            facing: Mat3::from(facing.matrix3),
            pivot,
            rotation,
        }),
        ..Default::default()
    };
    let posed = frame * Affine3A::from_rotation_translation(rotation, pivot);
    let turned = live.head_turn(0.0, 0.0).unwrap() * posed;
    let ahead = frame * Affine3A::from_translation(pivot);
    assert!(turned.abs_diff_eq(ahead, 1e-4), "{turned:?} != {ahead:?}");
}

/// Equips the original independent rig without loading a catalog or waiting for artwork.
fn with_companion() -> UiPresentationRuntime {
    let mut ui = UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
    ui.gui_models.enabled = true;
    ui.set_player_preview_skin(Some(&[255; 64 * 64 * 4]), Default::default());
    let pet = render_model::hats::fixture::ground_companion();
    ui.set_preview_cosmetics(&[pet]);
    ui.menu.menu_artwork.refs.insert(
        pet.texture_key(),
        IconRef {
            color_mask: None,
            page: 3,
            uv: [0, 0, 64, 32],
            glint: false,
        },
    );
    ui
}

/// Measures both projected silhouettes in the control's pixel coordinates.
fn assert_pair(
    vertices: &[ui::UiMeshVertex],
    split: usize,
    frame: [f32; 4],
    control: [f32; 4],
    view: PreviewView,
) {
    let bounds = |slice: &[ui::UiMeshVertex]| {
        let mut min = glam::Vec2::splat(f32::INFINITY);
        let mut max = -min;
        for vertex in slice {
            let [x, y] = vertex.position;
            let point = glam::Vec2::new(
                frame[0] + x * (frame[2] - frame[0]),
                frame[1] + y * (frame[3] - frame[1]),
            );
            min = min.min(point);
            max = max.max(point);
        }
        [min.x, min.y, max.x, max.y]
    };
    let body = bounds(&vertices[..split]);
    let pet = bounds(&vertices[split..]);
    assert!(
        body[2] < pet[0],
        "{view:?}: body {body:?} overlaps pet {pet:?}"
    );
    for rect in [body, pet] {
        assert!(
            rect[0] >= control[0] - 0.001
                && rect[1] >= control[1] - 0.001
                && rect[2] <= control[2] + 0.001
                && rect[3] <= control[3] + 0.001,
            "{view:?}: {rect:?} escapes {control:?}"
        );
    }
    if matches!(
        view,
        PreviewView::Hud
            | PreviewView::Live { offset: [_, 0.0] }
            | PreviewView::Doll { tilt: 0.0, .. }
    ) {
        assert!(
            (body[3] - pet[3]).abs() < 0.001,
            "{view:?}: feet at {} and {}",
            body[3],
            pet[3]
        );
    }
}

#[test]
fn ground_companion_fits_beside_rotating_menu_dolls() {
    use super::super::super::player_preview::MenuPreviewConfig;
    let mut ui = with_companion();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let control = [0., 0., 80., 150.];
    for config in [MenuPreviewConfig::DRESSING_ROOM, MenuPreviewConfig::MENU] {
        for yaw in [0., 45., 90., 180., 270.] {
            let mut nodes = vec![];
            ui.append_menu_player_preview(
                &mut nodes,
                &mut 1,
                metrics,
                control,
                control,
                MenuPreviewConfig {
                    starting_rotation: yaw,
                    ..config
                },
            )
            .unwrap();
            let rect = nodes.last().unwrap().bounds();
            let frame = [
                rect.min().x(),
                rect.min().y(),
                rect.max().x(),
                rect.max().y(),
            ];
            let mesh = ui.gui_player_mesh().unwrap();
            assert_eq!(mesh.batches().len(), 2);
            assert_pair(
                mesh.vertices(),
                mesh.batches()[1].index_range.start as usize,
                frame,
                control,
                ui.preview.player_preview_view,
            );
        }
    }
}

/// Samples the retained palette that places the live actor, including the screen's head turn.
fn captured_pair(renderer: &str, pointer: [f32; 2]) {
    let mut ui = with_companion();
    let stream = session_player();
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let control = [0., 0., 48., 48.];
    let (view, frame) = super::super::super::player_preview::renderer_frame(
        renderer,
        &Default::default(),
        control,
        1.,
        Some(pointer),
    );
    let hud = view == PreviewView::Hud;
    let mut views = vec![view];
    if hud {
        views.extend([0., 90., 180., 270.].map(|yaw| PreviewView::Doll { yaw, tilt: 0. }));
    }
    for view in views {
        let frame = view.fit_pair(frame, control, ui.live_pair_bounds());
        let mesh = ui
            .live_player_mesh(view, hud, [None, None], |_, _, _, _| true)
            .unwrap();
        assert_eq!(mesh.batches().len(), 2);
        let vertices = ui
            .gui_models
            .doll_model(hud)
            .lock()
            .unwrap()
            .reference_vertices(&mesh);
        assert_pair(
            &vertices,
            mesh.batches()[1].index_range.start as usize,
            frame,
            control,
            view,
        );
    }
}

#[test]
fn ground_companion_fits_beside_hud_player() {
    captured_pair("hud_player_renderer", [24., 24.]);
    let mut ui = with_companion();
    let stream = session_player();
    let item = render_model::hats::fixture::ground_companion();
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let live = &ui.gui_models.live_player;
    let standing = live.body.transforms.clone();
    let companion = live.hats[&item].transforms.clone();
    for glide in [None, Some([70., 30.])] {
        ui.set_hud_glide(glide);
        ui.capture_hud_player(Some(stream.authority().local_player_ui()), true);
        let live = &ui.gui_models.live_player;
        assert_ne!(standing, live.body.transforms);
        assert_eq!(companion, live.hats[&item].transforms);
        assert!(!live.hats[&item].follows_head);
    }
}

#[test]
fn ground_companion_fits_beside_inventory_player() {
    for pointer in [[24., 24.], [-200., 24.], [100., -80.], [200., 70.]] {
        captured_pair("live_player_renderer", pointer);
    }
}

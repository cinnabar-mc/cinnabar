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
    assert!(split > 0 && split < vertices.len());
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

#[test]
fn ground_companion_clipping_does_not_resize_the_menu_doll() {
    use super::super::super::player_preview::MenuPreviewConfig;
    let mut ui = with_companion();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [1280, 720],
        ui::DpiScale::new(1.0).unwrap(),
        Some(2),
    );
    let mut frame = |bottom| {
        let mut nodes = vec![];
        ui.append_menu_player_preview(
            &mut nodes,
            &mut 1,
            metrics,
            [0., 0., 80., 150.],
            [0., 0., 80., bottom],
            MenuPreviewConfig::DRESSING_ROOM,
        )
        .unwrap();
        nodes.last().unwrap().bounds()
    };
    assert_eq!(frame(150.), frame(60.));
}

/// Walk, strike and crouch on a full biped with an independently swinging arm.
pub(super) fn moving_player() -> chunk_pipeline::WorldStream {
    let motion = br#"{"format_version":"1.8.0","animations":{"animation.test.motion":{"loop":true,"bones":{
        "root":{"rotation":["query.is_swimming * 90",0,0]},
        "head":{"rotation":["math.sin(query.life_time * 360) * 25",0,0]},
        "body":{"rotation":["query.is_sneaking * 25",0,0]},
        "rightArm":{"rotation":["math.sin(query.life_time * 360) * 72 - variable.attack_time * 110",0,0]},
        "leftLeg":{"rotation":["math.sin(query.life_time * 360) * 60",0,0]}
    }}}}"#;
    let catalog = tests::player_catalog_with_animation(br#"{"format_version":"1.12.0","minecraft:geometry":[{
      "description":{"identifier":"geometry.test_player","texture_width":64,"texture_height":64},"bones":[
      {"name":"root","pivot":[0,0,0]},
      {"name":"body","parent":"root","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16]}]},
      {"name":"head","parent":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]},
      {"name":"rightArm","parent":"body","pivot":[-5,22,0],"cubes":[{"origin":[-8,12,-2],"size":[4,12,4],"uv":[40,16]}]},
      {"name":"leftArm","parent":"body","pivot":[5,22,0],"cubes":[{"origin":[4,12,-2],"size":[4,12,4],"uv":[40,16]}]},
      {"name":"rightLeg","parent":"root","pivot":[-2,12,0],"cubes":[{"origin":[-4,0,-2],"size":[4,12,4],"uv":[16,48]}]},
      {"name":"leftLeg","parent":"root","pivot":[2,12,0],"cubes":[{"origin":[0,0,-2],"size":[4,12,4],"uv":[16,48]}]}]}]}"#.to_vec(),Some(motion));
    player_stream(Arc::clone(&catalog), catalog)
}

/// Reads the renderer's actual palette and the boundary between player and pet.
fn projected(ui: &UiPresentationRuntime, view: PreviewView) -> (Vec<ui::UiMeshVertex>, usize) {
    let hud = view == PreviewView::Hud;
    let mesh = ui
        .live_player_mesh(view, hud, [None, None], |_, _, _, _| true)
        .unwrap();
    let vertices = ui
        .gui_models
        .doll_model(hud)
        .lock()
        .unwrap()
        .reference_vertices(&mesh);
    (vertices, mesh.batches()[0].index_range.end as usize)
}

/// Native HUD and classic survival inventory control rectangles in GUI pixels.
fn layout(ui: &UiPresentationRuntime, hud: bool, pointer: [f32; 2]) -> (PreviewView, [f32; 4]) {
    let (renderer, control) = if hud {
        ("hud_player_renderer", [15., 15., 30., 30.])
    } else {
        ("live_player_renderer", [11., 6., 41., 36.])
    };
    let (view, frame) = super::super::super::player_preview::renderer_frame(
        renderer,
        &Default::default(),
        control,
        1.,
        Some(pointer),
    );
    (
        view,
        view.fit_pair(frame, control, 1., ui.live_pair_bounds()),
    )
}

#[test]
fn ground_companion_preserves_native_hud_player() {
    let mut ui = with_companion();
    let stream = moving_player();
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let (view, paired) = layout(&ui, true, [0.; 2]);
    let (vertices, split) = projected(&ui, view);
    let bottom = |slice: &[ui::UiMeshVertex]| {
        slice
            .iter()
            .map(|v| v.position[1])
            .fold(f32::NEG_INFINITY, f32::max)
    };
    assert!((bottom(&vertices[..split]) - bottom(&vertices[split..])).abs() < 1e-5);
    ui.set_preview_cosmetics(&[]);
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let (_, native) = layout(&ui, true, [0.; 2]);
    assert_eq!(paired, native);
    let (solo, _) = projected(&ui, view);
    assert_eq!(split, solo.len());
    for (a, b) in vertices[..split].iter().zip(&solo) {
        assert_eq!(a.position, b.position);
    }
}

/// Where a server pack's HUD `control` draws the player, in GUI pixels at GUI scale 3.
fn hud_control_frame(ui: &mut UiPresentationRuntime) -> [f32; 4] {
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let size = [2560, 1440];
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        size,
        ui::DpiScale::new(1.0).unwrap(),
        Some(3),
    );
    let mut nodes = vec![];
    ui.append_engine_hud(
        &player,
        &crate::ui_runtime::UiRuntime::new(1),
        &mut nodes,
        &mut 1,
        metrics,
        size.map(|side| side as f32),
        false,
    )
    .unwrap();
    let preview = ui.hud.hud_frame.player_preview.unwrap();
    let drawn = nodes
        .iter()
        .filter(|node| {
            matches!(node.visual(), UiVisual::Sprite { texture_page, uv, .. }
                if *texture_page == preview.page && *uv == preview.uv)
        })
        .collect::<Vec<_>>();
    let [node] = drawn[..] else {
        panic!("one player model, not {}", drawn.len());
    };
    let (min, max) = (node.bounds().min(), node.bounds().max());
    [min.x(), min.y(), max.x(), max.y()].map(|edge| edge / 3.)
}

/// A server draws a HUD compass as a player model layer 1033 model pixels beside a 39-pixel paper
/// doll left of the screen, so the doll's own scale and origin decide where the compass lands.
#[test]
fn ground_companion_keeps_a_server_hud_doll_at_its_native_size() {
    use super::super::super::player_preview::{PREVIEW_PIXELS_PER_BLOCK, PREVIEW_WIDTH};
    let stream = moving_player();
    for renderer in [
        r#""renderer":"paper_doll_renderer""#,
        r#""renderer":"paper_doll_renderer","rotation":"gesture_x","camera_tilt_degrees":-10"#,
        r#""renderer":"live_player_renderer""#,
        r#""renderer":"hud_player_renderer""#,
    ] {
        let mut ui = with_companion();
        super::ui_context_tests::enable_hud_screen(
            &mut ui,
            &format!(
                r#"{{"namespace":"hud","hud_screen":{{"type":"screen","controls":[
                {{"compass":{{"type":"panel","size":[200,20],"offset":[0,-20],
                    "anchor_from":"top_middle","anchor_to":"top_middle","controls":[
                    {{"doll":{{"type":"custom",{renderer},"size":[39,39],"offset":[-990.5,-5],
                        "anchor_from":"top_middle","anchor_to":"top_middle"}}}}]}}}}]}}}}"#
            ),
        );
        let pet = render_model::hats::fixture::ground_companion();
        let mut frames = Vec::new();
        // The same session takes the pet off and puts it back on, over a retained HUD.
        for cosmetics in [&[pet][..], &[], &[pet]] {
            ui.set_preview_cosmetics(cosmetics);
            ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
            assert_eq!(ui.live_pair_bounds().is_some(), !cosmetics.is_empty());
            frames.push(hud_control_frame(&mut ui));
        }
        assert_eq!(frames, [frames[1]; 3], "{renderer}: a pet moved the doll");
        if !renderer.contains("paper_doll_renderer") {
            continue;
        }
        let [left, _, right, _] = frames[0];
        // One model pixel of a 39-pixel doll is one GUI pixel, before the player's own scale.
        let scale = (right - left) / (PREVIEW_WIDTH as f32 / PREVIEW_PIXELS_PER_BLOCK * 16.0);
        assert!((scale - 1.0).abs() < 1e-3, "{renderer}: scale {scale}");
        // The compass spans model pixels 980.0167..1131.4834 from the doll's centre line.
        let edge = |x: f32| (left + right) * 0.5 + x * 0.9375 * scale;
        let (start, end) = (edge(980.0167), edge(1131.4834));
        let middle = 2560.0 / 3.0 * 0.5;
        assert!(
            (end - start - 142.0).abs() < 0.1,
            "{renderer}: compass size"
        );
        assert!(
            ((start + end) * 0.5 - middle).abs() < 1.0,
            "{renderer}: compass centre {} on a screen centred at {middle}",
            (start + end) * 0.5
        );
    }
}

#[test]
fn ground_companion_uses_the_full_inventory_panel() {
    let mut ui = with_companion();
    let stream = moving_player();
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let (view, frame) = layout(&ui, false, [26., 21.]);
    let (vertices, split) = projected(&ui, view);
    let ys = vertices[..split].iter().map(|v| v.position[1]);
    let height = (ys.clone().fold(f32::NEG_INFINITY, f32::max) - ys.fold(f32::INFINITY, f32::min))
        * (frame[3] - frame[1]);
    assert!(height > 30., "player only occupies {height} of 70 pixels");
    assert_pair(&vertices, split, frame, [0., 0., 52., 70.], view);
}

#[test]
fn ground_companion_keeps_animated_layout_still() {
    let mut ui = with_companion();
    let mut stream = moving_player();
    let mut feed = cape_tests::feed();
    feed.velocity[2] = 0.24;
    let mut previous = None;
    let mut previous_body = None;
    for tick in 0..10 {
        feed.sneaking = tick >= 7;
        feed.position[2] += feed.velocity[2];
        stream.sync_local_player_pose(&feed);
        if tick == 2 {
            stream.start_local_player_swing(actor_animation::ACTOR_SWING_TICKS);
        }
        stream.advance_actor_interpolation_ticks(1);
        ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
        let body = &ui.gui_models.live_player.body.transforms;
        assert_ne!(previous_body.as_ref(), Some(body));
        previous_body = Some(body.clone());
        let pair = ui.live_pair_bounds().unwrap();
        let (_, inventory) = layout(&ui, false, [26., 21.]);
        let (_, hud) = layout(&ui, true, [0.; 2]);
        let sample = (
            inventory,
            hud,
            pair.companion_offset(PreviewView::Hud).unwrap(),
        );
        assert_eq!(*previous.get_or_insert(sample), sample, "tick {tick}");
        for (is_hud, pointer) in [
            (true, [0.; 2]),
            (false, [26., 21.]),
            (false, [-500., 21.]),
            (false, [500., 21.]),
            (false, [-500., -500.]),
            (false, [500., 500.]),
        ] {
            let (view, frame) = layout(&ui, is_hud, pointer);
            assert_eq!(frame, if is_hud { hud } else { inventory });
            let (vertices, split) = projected(&ui, view);
            let panel = if is_hud {
                [0., 0., 640., 360.]
            } else {
                [0., 0., 52., 70.]
            };
            assert_pair(&vertices, split, frame, panel, view);
        }
    }
}

#[test]
fn ground_companion_clears_swimming_and_gliding_players() {
    let mut ui = with_companion();
    let mut stream = moving_player();
    let mut feed = cape_tests::feed();
    let item = render_model::hats::fixture::ground_companion();
    ui.capture_hud_player(Some(stream.authority().local_player_ui()), false);
    let companion = ui.gui_models.live_player.hats[&item].transforms.clone();
    let mut placement = None;
    for glide in [None, Some([-85., 20.]), Some([-70., -30.])] {
        feed.swimming = glide.is_none();
        stream.sync_local_player_pose(&feed);
        stream.advance_actor_interpolation_ticks(1);
        ui.set_hud_glide(glide);
        ui.capture_hud_player(Some(stream.authority().local_player_ui()), feed.swimming);
        let sample = (
            layout(&ui, false, [26., 21.]).1,
            ui.live_pair_bounds()
                .unwrap()
                .companion_offset(PreviewView::Hud)
                .unwrap(),
        );
        assert_eq!(*placement.get_or_insert(sample), sample);
        let live = &ui.gui_models.live_player;
        assert_eq!(companion, live.hats[&item].transforms);
        assert!(!live.hats[&item].follows_head);
        for (is_hud, pointer) in [(true, [0.; 2]), (false, [-500., 21.]), (false, [500., 21.])] {
            let (view, frame) = layout(&ui, is_hud, pointer);
            let (vertices, split) = projected(&ui, view);
            let panel = if is_hud {
                [0., 0., 640., 360.]
            } else {
                [0., 0., 52., 70.]
            };
            assert_pair(&vertices, split, frame, panel, view);
        }
    }
}

//! Safe-area geometry in the retained layout and the render viewport.

use protocol::PlayerGameMode;
use ui::SafeArea;

use super::{fixture_font, fixture_hud};
use crate::ui_runtime::UiRuntime;
use crate::ui_runtime::presentation::{HudFrame, UiPresentationRuntime};

fn insets(left: f32, top: f32, right: f32, bottom: f32) -> SafeArea {
    SafeArea::new(left, top, right, bottom).unwrap()
}

fn hud_presentation(preference: Option<u8>, safe_area: SafeArea) -> UiPresentationRuntime {
    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    presentation.set_gui_scale_preference(preference);
    presentation.set_safe_area(safe_area);
    *presentation.hud_frame_mut() = HudFrame {
        first_person: true,
        ..HudFrame::default()
    };
    presentation
}

#[test]
fn too_short_or_over_inset_viewports_fail_closed_to_no_hud() {
    let mut player_runtime = player_state::PlayerState::new(1);

    // (physical, dpi, preference, insets): each safe viewport is too narrow
    // or too short for the fixed hotbar and bottom stack.
    for (physical, dpi, preference, safe_area) in [
        // 50 GUI px tall at the auto scale of 1: shorter than the 59 px
        // bottom stack.
        ([1280u32, 50u32], 1.0f32, None, SafeArea::ZERO),
        // Insets consume the height: (720 - 600) / 3 = 40 GUI px.
        ([1280, 720], 1.0, None, insets(0.0, 400.0, 0.0, 200.0)),
        // Insets consume the width: 600 - 430 = 170 < 182 GUI px at k = 1.
        ([600, 720], 1.0, None, insets(250.0, 0.0, 180.0, 0.0)),
    ] {
        let mut presentation = hud_presentation(preference, safe_area);
        let runtime = UiRuntime::new(1);
        player_runtime
            .facts
            .publish_player_game_mode(PlayerGameMode::Survival);
        player_runtime.inventory.set_local_selected_slot(2);
        let input = presentation
            .build(
                &player_runtime,
                &runtime,
                0,
                physical,
                ui::DpiScale::new(dpi).unwrap(),
            )
            .unwrap();
        assert!(
            input.vertices.is_empty(),
            "no HUD renders in an unsafe viewport {physical:?} {safe_area:?}"
        );
    }
}

#[test]
fn render_input_carries_the_physical_safe_area_insets() {
    let player_runtime = player_state::PlayerState::new(1);

    let mut presentation = hud_presentation(None, insets(10.0, 20.0, 30.0, 40.0));
    let runtime = UiRuntime::new(1);
    let input = presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.5).unwrap(),
        )
        .unwrap();
    assert_eq!(input.viewport_size, [1280, 720]);
    assert_eq!(
        input.safe_area,
        [15, 30, 45, 60],
        "logical insets reach the render viewport as physical px"
    );
}

/// Returns each full-window layer's first color after checking its corners and all foreground clips.
pub(super) fn window_backdrops(input: &render_model::UiRenderInput) -> Vec<[u8; 4]> {
    let [width, height] = input.viewport_size;
    let [left, top, right, bottom] = input.safe_area;
    let window = render_model::UiScissor::new(0, 0, width, height);
    let mut backdrops = Vec::new();
    for batch in input.batches.iter() {
        let clip = batch.scissor;
        if clip != window {
            assert!(clip.x >= left && clip.y >= top, "{clip:?}");
            assert!(clip.x + clip.width <= width - right, "{clip:?}");
            assert!(clip.y + clip.height <= height - bottom, "{clip:?}");
            continue;
        }
        let start = batch.first_index as usize;
        let indices = &input.indices[start..start + batch.index_count as usize];
        for quad in indices.chunks(6) {
            for [x, y] in [[0, 0], [width, 0], [0, height], [width, height]] {
                assert!(quad.iter().any(|&i| {
                    let v = &input.vertices[i as usize];
                    v.position == [x as f32, y as f32] && v.color[3] > 0
                }));
            }
            backdrops.push(input.vertices[quad[0] as usize].color);
        }
    }
    backdrops
}

#[test]
fn menu_backdrops_cover_the_window_while_the_back_button_stays_inset() {
    use launcher::menu::{MenuAction, MenuDialog, MenuScreen, MenuView};

    let player = player_state::PlayerState::new(0);
    let runtime = UiRuntime::new(0);
    let safe = insets(48.0, 24.0, 32.0, 16.0);
    let dpi = ui::DpiScale::new(1.5).unwrap();
    for screen in [
        MenuScreen::Settings,
        MenuScreen::Play,
        MenuScreen::Pause,
        MenuScreen::Friends,
        MenuScreen::Inbox,
        MenuScreen::Home,
        MenuScreen::Death,
    ] {
        let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
        presentation.set_safe_area(safe);
        let mut view = MenuView::new(true, "Fixture".into());
        view.screen = screen;
        view.over_world = matches!(screen, MenuScreen::Pause | MenuScreen::Death);
        if screen == MenuScreen::Home {
            view.dialog = Some(MenuDialog::Exit);
        }
        presentation.set_menu_view(Some(view));
        for now in [0, 500] {
            let input = presentation
                .build(&player, &runtime, now, [1920, 1080], dpi)
                .unwrap();
            let layers = window_backdrops(&input);
            let expected = if screen == MenuScreen::Home { 2 } else { 1 };
            assert_eq!(layers.len(), expected, "{screen:?}");
            assert!(input.batches.iter().any(|batch| batch.scissor.x > 0));
            if screen == MenuScreen::Settings {
                let back = presentation
                    .menu
                    .menu_hit_targets
                    .iter()
                    .find(|(action, _)| *action == MenuAction::AddBack)
                    .expect("Settings back button")
                    .1;
                assert_eq!([back.min().x(), back.min().y()], [safe.left(), safe.top()]);
            }
        }
    }
}

#[test]
fn loading_covers_and_tints_fill_the_window_around_the_inset_progress_panel() {
    use ui::LoadingStage;

    let player = player_state::PlayerState::new(1);
    let dpi = ui::DpiScale::new(1.5).unwrap();
    for stage in [
        Some(LoadingStage::BuildingTerrain),
        Some(LoadingStage::ChangingDimension),
        None,
    ] {
        let mut runtime = UiRuntime::new(1);
        runtime.set_resource_pack_loading(stage.is_none());
        let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
        presentation.set_safe_area(insets(48.0, 24.0, 32.0, 16.0));
        presentation.set_loading_stage(stage);
        let input = presentation
            .build(&player, &runtime, 0, [1920, 1080], dpi)
            .unwrap();
        let layers = window_backdrops(&input);
        let expected = if stage.is_none() { 2 } else { 1 };
        assert_eq!(layers.len(), expected, "{stage:?}");
        if stage != Some(LoadingStage::BuildingTerrain) {
            assert_eq!(layers[0], oreui::loading_screen::RESOURCE_PACK_BACKGROUND);
        }
        // Without a JSON-UI carrier, dimension changes draw only the opaque cover.
        if stage != Some(LoadingStage::ChangingDimension) {
            assert!(input.batches.iter().any(|batch| batch.scissor.x > 0));
        }
    }
}

#[test]
fn crosshair_and_vignette_follow_the_window_while_edge_hud_respects_insets() {
    use json_ui::vanilla::Reference;
    use serde_json::json;
    use ui_screens::hud_renderers::{CROSSHAIR_SIDE, CROSSHAIR_TEXTURE, CURSOR_RENDERER};

    /// The vignette's corner alpha in complete darkness.
    const VIGNETTE_CORNER_ALPHA: u8 = 229;
    let physical = [1280, 720];
    let scale = ui::gui_scale(physical, None) as f32;
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    let mut texture = Vec::new();
    image::RgbaImage::from_pixel(8, 8, image::Rgba([255; 4]))
        .write_to(
            &mut std::io::Cursor::new(&mut texture),
            image::ImageFormat::Png,
        )
        .unwrap();
    let (namespace, screen) = Reference::HudCrosshairHudCrosshairScreen
        .as_str()
        .split_once('.')
        .unwrap();
    for cursor in [
        json!({"type":"custom", "renderer":CURSOR_RENDERER}),
        json!({"type":"image", "texture":CROSSHAIR_TEXTURE}),
    ] {
        let mut presentation = hud_presentation(None, SafeArea::ZERO);
        presentation.hud_frame_mut().ambient_brightness = Some(0.0);
        presentation
            .enable_json_ui_inline(crate::test_support::mini_carrier())
            .unwrap();
        let mut cursor = cursor;
        cursor["size"] = json!([CROSSHAIR_SIDE, CROSSHAIR_SIDE]);
        cursor["anchor_from"] = json!("center");
        cursor["anchor_to"] = json!("center");
        let mut runtime = UiRuntime::new(1);
        runtime.set_server_ui(Some(std::sync::Arc::new(
            crate::ui_runtime::presentation::forms::ServerUiPack {
                // Both screens keep vanilla's root flags: the world shows behind them, and
                // neither takes gameplay input.
                ui_layers: vec![vec![
                    (
                        json_ui::UI_DEFS_PATH.into(),
                        json!({
                            "ui_defs":["ui/hud_crosshair_fixture.json", "ui/hud_screen.json"]
                        })
                        .to_string()
                        .into_bytes(),
                    ),
                    (
                        "ui/hud_crosshair_fixture.json".into(),
                        json!({
                            "namespace":namespace, (screen):{"type":"screen",
                                "render_game_behind":true, "render_only_when_topmost":false,
                                "absorbs_input":false, "is_showing_menu":false,
                                "controls":[{"cursor":cursor}]}
                        })
                        .to_string()
                        .into_bytes(),
                    ),
                    (
                        "ui/hud_screen.json".into(),
                        json!({
                            "namespace":"hud", "hud_screen":{"type":"screen",
                                "absorbs_input":false, "is_showing_menu":false, "controls":[{
                                "edge":{"type":"image", "texture":CROSSHAIR_TEXTURE,
                                    "size":[8,8], "anchor_from":"top_left", "anchor_to":"top_left"}
                            }, {"vignette":{"type":"custom", "renderer":"vignette_renderer"}}]}
                        })
                        .to_string()
                        .into_bytes(),
                    ),
                ]],
                textures: vec![(format!("{CROSSHAIR_TEXTURE}.png"), texture.clone())],
                ..Default::default()
            },
        )));
        for dpi in [1.0, 1.5, 2.0] {
            for safe_area in [
                SafeArea::ZERO,
                insets(96.0, 0.0, 0.0, 0.0),
                insets(0.0, 0.0, 96.0, 0.0),
                insets(12.0, 48.0, 36.0, 20.0),
            ] {
                presentation.set_safe_area(safe_area);
                // Check both the first paint and its retained replay.
                for now in [0, 1] {
                    let input = presentation
                        .build(
                            &player,
                            &runtime,
                            now,
                            physical,
                            ui::DpiScale::new(dpi).unwrap(),
                        )
                        .unwrap();
                    let bounds = input
                        .vertices
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|quad| {
                            quad.iter().fold(
                                [
                                    f32::INFINITY,
                                    f32::INFINITY,
                                    f32::NEG_INFINITY,
                                    f32::NEG_INFINITY,
                                ],
                                |b, v| {
                                    [
                                        b[0].min(v.position[0]),
                                        b[1].min(v.position[1]),
                                        b[2].max(v.position[0]),
                                        b[3].max(v.position[1]),
                                    ]
                                },
                            )
                        })
                        .collect::<Vec<_>>();
                    let cursor = bounds
                        .iter()
                        .find(|b| (b[2] - b[0] - CROSSHAIR_SIDE * scale).abs() < 0.01)
                        .expect("painted crosshair");
                    assert!(
                        ((cursor[0] + cursor[2]) * 0.5 - physical[0] as f32 * 0.5).abs() < 0.01
                    );
                    assert!(
                        ((cursor[1] + cursor[3]) * 0.5 - physical[1] as f32 * 0.5).abs() < 0.01
                    );
                    let edge = bounds
                        .iter()
                        .find(|b| (b[2] - b[0] - 8.0 * scale).abs() < 0.01)
                        .expect("painted edge HUD control");
                    assert!((edge[0] - safe_area.left() * dpi).abs() < 0.01);
                    assert!((edge[1] - safe_area.top() * dpi).abs() < 0.01);
                    // The vignette's corners are the only near-opaque black vertices.
                    let corner = |index: &u32| {
                        input.vertices[*index as usize].color == [0, 0, 0, VIGNETTE_CORNER_ALPHA]
                    };
                    let corners = input
                        .indices
                        .iter()
                        .filter(|index| corner(index))
                        .map(|index| input.vertices[*index as usize].position)
                        .collect::<Vec<_>>();
                    for [x, y] in [[0, 0], [physical[0], 0], [0, physical[1]], physical] {
                        assert!(
                            corners.iter().any(|at| (at[0] - x as f32).abs() < 0.01
                                && (at[1] - y as f32).abs() < 0.01),
                            "no vignette corner at {x},{y} with {safe_area:?}"
                        );
                    }
                    let vignette = input
                        .batches
                        .iter()
                        .find(|batch| {
                            let first = batch.first_index as usize;
                            let end = first + batch.index_count as usize;
                            input.indices[first..end].iter().any(corner)
                        })
                        .expect("painted vignette");
                    assert_eq!(
                        vignette.scissor,
                        render_model::UiScissor::new(0, 0, physical[0], physical[1])
                    );
                }
            }
        }
    }
}

#[test]
fn tiny_launcher_text_keeps_rendering_after_resize() {
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    let player = player_state::PlayerState::new(0);
    let runtime = UiRuntime::new(0);
    let mut view = launcher::menu::MenuView::new(true, "Fixture".into());
    view.screen = launcher::menu::MenuScreen::Settings;
    presentation.set_menu_view(Some(view));
    for physical in [[1280, 720], [254, 124], [1, 1], [1280, 720]] {
        let input = presentation
            .build(
                &player,
                &runtime,
                0,
                physical,
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        assert_eq!(input.viewport_size, physical);
        if physical == [1280, 720] {
            assert!(!input.vertices.is_empty());
        }
        super::super::forms::snapshot::write(
            &input,
            &format!("tiny-text-{}x{}", physical[0], physical[1]),
        );
    }
}

#[test]
fn six_pixel_glyph_in_one_pixel_label_still_has_a_layout() {
    let font = fixture_font();
    let metrics = ui_engine::text_metrics::TextMetrics::for_viewport(
        [254, 124],
        ui::DpiScale::new(1.0).unwrap(),
        None,
    );
    let mut cache = ui::TextLayoutCache::new(8, 64 * 1024);
    let layout = cache.layout(metrics.request("W", 64, &font)).unwrap();
    assert_eq!(layout.size_64()[0], 384);
    assert_eq!(layout.glyphs().len(), 1);
    assert_eq!(cache.visual_overflow_count(), 1);
    cache.layout(metrics.request("W", 64, &font)).unwrap();
    assert_eq!(
        cache.visual_overflow_count(),
        1,
        "cached frames do not recount text"
    );
    let mut strict = metrics.request("W", 64, &font);
    strict.wrap.allow_visual_overflow = false;
    assert!(
        matches!(
            cache.layout(strict),
            Err(ui::TextError::VisualWidthExceeded {
                actual_64: 384,
                limit_64: 64
            })
        ),
        "strict requests do not reuse the tolerant layout"
    );
    let bounds = super::super::rect(0.0, 0.0, 1.0, 10.0).unwrap();
    let viewport = super::super::rect(0.0, 0.0, 254.0, 124.0).unwrap();
    let parent = ui::UiNodeId::new(1);
    let mut tree = ui::UiTree::new(vec![
        ui::UiNode::new(parent, None, bounds).with_clip_children(true),
        ui::UiNode::new(ui::UiNodeId::new(2), Some(parent), bounds).with_visual(
            ui::UiVisual::Text {
                layout,
                color: [255; 4],
                shadow: ui::TextShadow::None,
            },
        ),
    ])
    .unwrap();
    tree.layout(viewport, ui::UiScale::default(), ui::SafeArea::ZERO)
        .unwrap();
    let draw = tree.build_draw_list().unwrap();
    assert!(!draw.vertices.is_empty(), "the wide glyph reaches drawing");
    assert!(draw.batches.iter().all(|batch| batch.clip == bounds));
    let presentation = UiPresentationRuntime::new(font.clone()).unwrap();
    let input = crate::ui_runtime::render_adapter::adapt_ui_draw_list(
        &draw,
        presentation.images.textures.clone(),
        Some(presentation.images.solid_texture_page),
        crate::ui_runtime::render_adapter::UiRenderViewport {
            physical_size: [254, 124],
            dpi_scale: ui::DpiScale::new(1.0).unwrap(),
            safe_area: ui::SafeArea::ZERO,
        },
    )
    .unwrap();
    let pixels = super::super::forms::snapshot::rasterize(&input);
    let background = *pixels.get_pixel(253, 123);
    assert!(
        pixels.pixels().any(|pixel| *pixel != background),
        "clipped glyph ink renders"
    );
    assert!(
        pixels
            .enumerate_pixels()
            .all(|(x, y, pixel)| *pixel == background || (x == 0 && y < 10)),
        "ink stays inside the one-pixel control"
    );
    super::super::forms::snapshot::write(&input, "overflowing-glyph-clipped");
}

#[test]
fn hud_paints_and_maps_pointers_at_fractional_player_scales() {
    use ui::{DpiScale, GuiScaleModifier, GuiScalePercent};

    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    let runtime = UiRuntime::new(1);
    let physical = [1280, 720];
    for dpi in [DpiScale::MIN, 1.0, 2.0, DpiScale::MAX] {
        let mut presentation = hud_presentation(None, SafeArea::ZERO);
        presentation.hud_frame_mut().held_item_icon = Some(ui::IconRef {
            color_mask: None,
            page: 0,
            uv: [0, 0, 1, 1],
            glint: false,
        });
        for (tick, percent) in [1, 2, 50, 100, 150, 200].into_iter().enumerate() {
            let percent = GuiScalePercent::new(percent).unwrap();
            presentation.set_gui_scale_modifier(GuiScaleModifier::Percent(percent));
            let input = presentation
                .build(
                    &player,
                    &runtime,
                    tick as u64,
                    physical,
                    DpiScale::new(dpi).unwrap(),
                )
                .unwrap();
            assert!(!input.vertices.is_empty(), "{percent:?} at DPI {dpi}");
            assert!(
                input
                    .vertices
                    .iter()
                    .all(|vertex| vertex.position.iter().all(|x| x.is_finite()))
            );
            let effective = 2.0 * f32::from(percent.get()) / 100.0;
            let [x, y] = presentation
                .hud_gui_point([60.0 / dpi, 120.0 / dpi], physical, dpi)
                .unwrap();
            assert!((x * effective - 60.0).abs() < 1e-3 && (y * effective - 120.0).abs() < 1e-3);
        }
    }
}

#[test]
fn oversized_hud_keeps_painting_and_mapping_pointers_in_a_small_window() {
    use ui::{GuiScaleModifier, GuiScalePercent};

    let mut presentation = hud_presentation(None, SafeArea::ZERO);
    let physical = [320, 240];
    presentation.set_gui_scale_modifier(GuiScaleModifier::Percent(
        GuiScalePercent::new(200).unwrap(),
    ));
    assert_eq!(
        presentation.hud_gui_viewport(physical, 1.0),
        Some([160.0, 120.0])
    );
    assert_eq!(
        presentation.hud_gui_point([160.0, 220.0], physical, 1.0),
        Some([80.0, 110.0]),
    );

    presentation.hud_frame_mut().sleep.observe(true, 0);
    let input = presentation
        .build(
            &player_state::PlayerState::new(1),
            &UiRuntime::new(1),
            5_000,
            physical,
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    assert!(!input.vertices.is_empty(), "the sleep tint still paints");
}

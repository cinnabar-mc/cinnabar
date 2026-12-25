use super::super::screen_registry::registry;
use crate::test_support::mini_carrier;
use crate::ui_runtime::SequencedLocalAttributes;
use json_ui::{Context, DataSource};
use ui::{DpiScale, SafeArea, TextLayoutCache};
use ui_engine::atlas::ServerAtlas;
use ui_engine::cached_screen::CachedScreen;
use ui_engine::engine::{FormEngine, ScreenArt, screen::PaintFrame};
use ui_engine::test_support::fixture_font;
use ui_screens::hud_renderers::{HUNGER_RENDERER, HudRenderer, HungerAnimation};
use {super::*, ui::FONT_DESIGN_PIXEL_TEXELS};

/// The HUD screen and the hunger motion its native renderer advances, kept across draws.
#[derive(Default)]
struct HudScreens {
    hud: CachedScreen,
    hunger_animation: HungerAnimation,
}

/// A server pack placing independently visible hunger controls on separate rows.
fn engine() -> FormEngine {
    let mut catalog = Catalog::default();
    catalog.overlay_text("ui/hunger_test.json", &serde_json::json!({
        "namespace":"hud",
        "food_template":{"type":"custom", "size":[1,1], "offset":[160,30],
            "anchor_from":"top_left", "anchor_to":"top_left",
            "renderer":HUNGER_RENDERER},
        "root":{"type":"panel", "controls":[
            {"factory":{"type":"factory", "factory":{"name":"food_factory",
                "control_ids":{"food":"hud.food_template"}}}},
            {"first":{"type":"custom", "size":[1,1], "offset":[160,30],
                "anchor_from":"top_left", "anchor_to":"top_left",
                "renderer":HUNGER_RENDERER,
                "bindings":[{"binding_name":"#first_visible", "binding_name_override":"#visible"}]}},
            {"second":{"type":"custom", "size":[1,1], "offset":[160,60],
                "anchor_from":"top_left", "anchor_to":"top_left",
                "renderer":HUNGER_RENDERER,
                "bindings":[{"binding_name":"#second_visible", "binding_name_override":"#visible"}]}}
        ]}
    }).to_string());
    let mut engine = FormEngine::new(
        mini_carrier(),
        catalog,
        2,
        registry(),
        crate::ui_runtime::presentation::forms::texture_sources::downloads(),
        ui_engine::sources::ImageWork::inline(),
    );
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(9, 9, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let files = [
        assets::HudTextureRole::HungerBackground,
        assets::HudTextureRole::HungerFull,
    ]
    .map(|role| (role.source_path().into(), png.clone()));
    engine.set_server_atlas(ServerAtlas::new(&files, None, 1), 3);
    engine
}

/// Paint actual bound custom controls and return their relative icon heights.
fn draw(
    engine: &FormEngine,
    screens: &mut HudScreens,
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    visible: [bool; 2],
) -> [Vec<f32>; 2] {
    draw_with_factory(engine, screens, player, runtime, visible, None)
}

/// Replace a named factory instance without changing its layout path.
fn draw_with_factory(
    engine: &FormEngine,
    screens: &mut HudScreens,
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    visible: [bool; 2],
    factory_instance: Option<u64>,
) -> [Vec<f32>; 2] {
    let metrics = TextMetrics::for_viewport([1280, 720], DpiScale::new(1.0).unwrap(), None);
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let mut data = DataSource::default();
    if let Some(instance) = factory_instance {
        data.set_factory(
            "food_factory",
            vec![
                json_ui::FactoryItem::new("food", 0.0)
                    .named("food")
                    .identified(instance),
            ],
        );
    }
    data.set_global("#first_visible", json_ui::Scalar::Bool(visible[0]));
    data.set_global("#second_visible", json_ui::Scalar::Bool(visible[1]));
    screens
        .hunger_animation
        .begin(runtime.session_id(), engine.catalog());
    let paint = hud_layout::capture_hud_paint(
        player,
        runtime,
        &HudFrame::default(),
        &crate::ui_runtime::presentation::frame_clock::FrameClock::default(),
        None,
        &Default::default(),
    );
    let mut layouts = TextLayoutCache::new(32, 1024 * 1024);
    let mut nodes = Vec::new();
    let mut next = 1;
    let hunger_animation = std::cell::RefCell::new(&mut screens.hunger_animation);
    let advance_hunger = |key: &str, instance| hunger_animation.borrow_mut().advance(key, instance);
    engine
        .draw(
            ScreenArt::default(),
            &mut PaintFrame {
                layouts: &mut layouts,
                font: &fixture_font(),
                metrics,
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [1280.0, 720.0],
                translate: &|_| None,
                language: [0; 3],
                now: 0.0,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [&mut HudRenderer {
                    hud: &paint,
                    hunger_update: Some(&advance_hunger),
                    bounds: None,
                    effect_bounds: None,
                    cursors: None,
                }],
            },
            |env, root| {
                screens.hud.render(
                    "hud.root",
                    engine.catalog(),
                    &Context::desktop(),
                    Arc::new(data),
                    (root, px, [0; 3]),
                    env,
                )
            },
        )
        .unwrap()
        .unwrap();
    let mut heights = [Vec::new(), Vec::new()];
    for node in nodes
        .iter()
        .filter(|node| matches!(node.visual(), ui::UiVisual::Sprite { .. }))
    {
        let y = node.bounds().min().y() / px;
        let row = usize::from(y > 45.0);
        heights[row].push(y - [30.0, 60.0][row]);
    }
    heights
}

/// Publish a food update without advancing the server tick.
fn food_update(player: &mut player_state::PlayerState, runtime: &mut UiRuntime, sequence: u64) {
    runtime
        .apply_local_attributes(
            player,
            SequencedLocalAttributes {
                session_id: runtime.session_id(),
                fifo_sequence: sequence,
                local_millis: sequence * 10,
                server_tick: 0,
                attributes: Arc::from([
                    protocol::ActorAttribute {
                        name: Arc::from("minecraft:player.hunger"),
                        min: 0.0,
                        max: 20.0,
                        current: 18.0,
                        default: None,
                        modifiers: Arc::from([]),
                    },
                    protocol::ActorAttribute {
                        name: Arc::from("minecraft:player.saturation"),
                        min: 0.0,
                        max: 20.0,
                        current: 0.0,
                        default: None,
                        modifiers: Arc::from([]),
                    },
                ]),
            },
        )
        .unwrap();
}

#[test]
fn hunger_controls_keep_independent_pulse_history() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        draw(&engine, &mut screens, &player, &runtime, [true, false]);
    }
    let rows = draw(&engine, &mut screens, &player, &runtime, [true, true]);
    assert!(rows[0].contains(&-1.0), "first control reaches its pulse");
    assert!(!rows[1].is_empty(), "second control is drawn");
    assert!(
        rows[1].iter().all(|y| *y == 0.0),
        "newly shown hunger control starts neutral"
    );
}

#[test]
fn repeated_zero_tick_food_updates_do_not_restart_hunger_motion() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    for update in 1..=110 {
        food_update(&mut player, &mut runtime, update);
        let rows = draw(&engine, &mut screens, &player, &runtime, [true, false]);
        assert!(!rows[0].is_empty());
        assert!(rows[0].iter().all(|y| [-1.0, 0.0].contains(y)));
        if update % 55 == 0 {
            assert!(rows[0].contains(&-1.0));
        } else {
            assert!(
                rows[0].iter().all(|y| *y == 0.0),
                "packet restarted pulse at {update}"
            );
        }
        for layers in rows[0].as_chunks::<2>().0.iter().take(9) {
            assert_eq!(layers[0], layers[1]);
        }
    }
}

#[test]
fn a_new_session_starts_with_a_neutral_hunger_row() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        draw(&engine, &mut screens, &player, &runtime, [true, false]);
    }
    let mut player = player_state::PlayerState::new(2);
    let mut runtime = UiRuntime::new(2);
    food_update(&mut player, &mut runtime, 1);
    let rows = draw(&engine, &mut screens, &player, &runtime, [true, false]);
    assert!(!rows[0].is_empty());
    assert!(rows[0].iter().all(|y| *y == 0.0));
}

#[test]
fn a_pack_hidden_hunger_renderer_does_not_advance_its_pulse() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        draw(&engine, &mut screens, &player, &runtime, [true, false]);
    }
    for _ in 0..100 {
        let rows = draw(&engine, &mut screens, &player, &runtime, [false, true]);
        assert!(rows[0].is_empty());
        assert!(!rows[1].is_empty(), "another hunger control stays shown");
    }
    let rows = draw(&engine, &mut screens, &player, &runtime, [true, true]);
    assert!(
        rows[0].contains(&-1.0),
        "hidden control resumes its pending pulse"
    );
}

#[test]
fn a_new_pack_catalog_starts_with_a_neutral_hunger_row() {
    let first_engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        draw(
            &first_engine,
            &mut screens,
            &player,
            &runtime,
            [true, false],
        );
    }
    let replacement_engine = engine();
    let rows = draw(
        &replacement_engine,
        &mut screens,
        &player,
        &runtime,
        [true, false],
    );
    assert!(!rows[0].is_empty());
    assert!(rows[0].iter().all(|y| *y == 0.0));
}

#[test]
fn a_replaced_factory_hunger_renderer_starts_with_a_neutral_row() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        let rows = draw_with_factory(
            &engine,
            &mut screens,
            &player,
            &runtime,
            [false, false],
            Some(1),
        );
        assert!(!rows[0].is_empty(), "factory renderer is drawn");
    }
    let rows = draw_with_factory(
        &engine,
        &mut screens,
        &player,
        &runtime,
        [false, false],
        Some(2),
    );
    assert!(!rows[0].is_empty());
    assert!(
        rows[0].iter().all(|y| *y == 0.0),
        "replacement must not inherit predecessor pulse"
    );
}

#[test]
fn a_destroyed_factory_hunger_renderer_restarts_when_recreated_with_the_same_identity() {
    let engine = engine();
    let mut screens = HudScreens::default();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    food_update(&mut player, &mut runtime, 1);
    for _ in 0..54 {
        let rows = draw_with_factory(
            &engine,
            &mut screens,
            &player,
            &runtime,
            [false, false],
            Some(1),
        );
        assert!(!rows[0].is_empty());
    }
    let rows = draw_with_factory(
        &engine,
        &mut screens,
        &player,
        &runtime,
        [false, false],
        None,
    );
    assert!(rows[0].is_empty(), "the factory control was destroyed");
    let rows = draw_with_factory(
        &engine,
        &mut screens,
        &player,
        &runtime,
        [false, false],
        Some(1),
    );
    assert!(!rows[0].is_empty());
    assert!(
        rows[0].iter().all(|y| *y == 0.0),
        "recreated control must not inherit the destroyed renderer's pulse"
    );
}

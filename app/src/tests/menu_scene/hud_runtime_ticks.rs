//! What each UI preparation hands on: runtime changes to the HUD and the upload allowance.

use super::hud_visibility::fixture_world;
use crate::ui_runtime::presentation::{prepare_ui_runtime, publish_ui_runtime};
use bevy::window::{PrimaryWindow, Window};
use client_ui::ui_runtime::scene_stack::{Scene, SceneHost};
use render_model::UiPublication;
use {super::*, protocol::NetworkItemStack};

/// Puts `count` stone in the first hotbar slot, as the server's inventory content would.
fn hold(world: &mut World, count: u16) {
    world
        .resource_mut::<PlayerRuntime>()
        .inventory
        .ledger_mut()
        .apply(&protocol::InventoryEvent::Content(
            protocol::InventoryContentEvent {
                container: protocol::ContainerIdentity::window(
                    protocol::PLAYER_INVENTORY_WINDOW_ID,
                ),
                slots: vec![NetworkItemStack {
                    network_id: 1,
                    count,
                    stack_network_id: 1,
                    ..NetworkItemStack::empty()
                }]
                .into(),
                storage_item: Default::default(),
            },
        ));
}

/// Sizes the primary window; a zero size makes preparation return before capturing.
fn resize(world: &mut World, width: u32, height: u32) {
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    windows
        .single_mut(world)
        .unwrap()
        .resolution
        .set_physical_resolution(width, height);
}

fn hotbar_count(world: &World) -> Option<u16> {
    world
        .resource::<UiPresentationResource>()
        .hud_frame()
        .hotbar_stacks[0]
        .as_ref()
        .map(|stack| stack.count)
}

/// Publishes a frame at the fixture's current clock.
fn publish_frame(world: &mut World) -> UiPublication {
    world.run_system_cached(prepare_ui_runtime).unwrap();
    world.run_system_cached(publish_ui_runtime).unwrap();
    world.increment_change_tick();
    world
        .resource::<UiPresentationResource>()
        .last_publication()
        .unwrap()
}

/// Installs a HUD scene for tests where the day rule is visible.
fn hud_world() -> World {
    let mut world = fixture_world();
    let hud = client_ui::test_support::mini_hud_presentation();
    world.insert_resource(UiPresentationResource(Box::new(hud)));
    super::fight_input::enter_fight(&mut world);
    world
}

/// Hidden timers and weather stay current without rebuilding until their line can draw.
#[test]
fn hidden_world_updates_repeat_and_a_shown_day_rollover_builds() {
    use client_presentation::environment::{WeatherState, WorldClock};
    use render_model::UiRebuildCause;

    let mut world = hud_world();
    test_time::eventually("the HUD settles", || {
        publish_frame(&mut world) == UiPublication::Repeated
    });
    assert!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .paper_doll_visible
    );
    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_secs(4));
    world.insert_resource(WeatherState::default().with_visual_weather([1.0, 1.0]));
    world.insert_resource(WorldClock::default().with_visual_time(world::TICKS_PER_DAY));
    assert_eq!(publish_frame(&mut world), UiPublication::Repeated);
    let hud = world.resource::<UiPresentationResource>().hud_frame();
    assert!(!hud.paper_doll_visible);
    assert!(hud.thunderstorm);
    assert_eq!(hud.days_played, Some(1.0));

    world
        .resource_mut::<UiRuntimeResource>()
        .apply_hud_rules(protocol::HudRules {
            show_days_played: Some(true),
            ..Default::default()
        });
    assert!(matches!(publish_frame(&mut world), UiPublication::Built(_)));
    world.insert_resource(WorldClock::default().with_visual_time(2 * world::TICKS_PER_DAY));
    assert_eq!(
        publish_frame(&mut world),
        UiPublication::Built(UiRebuildCause::Presentation.into())
    );
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(2.0)
    );
}

/// A panel can keep the day counter visible for placement or cover the HUD entirely.
#[test]
fn panel_visibility_controls_day_rollover_invalidation() {
    use client_presentation::environment::WorldClock;

    let mut world = hud_world();
    world
        .resource_mut::<UiRuntimeResource>()
        .apply_hud_rules(protocol::HudRules {
            show_days_played: Some(true),
            ..Default::default()
        });
    let prepare = |world: &mut World| {
        world.run_system_cached(prepare_ui_runtime).unwrap();
        world.increment_change_tick();
        world
            .resource_ref::<UiPresentationResource>()
            .last_changed()
    };
    for (day, visible) in [(1, false), (2, true)] {
        let mut panel = mod_ui::test_support::sample_panel();
        panel.show_gameplay_hud = visible;
        {
            let mut presentation = world.resource_mut::<UiPresentationResource>();
            let ui = presentation.mod_ui_mut();
            ui.set_mod_panel(mod_ui::PanelUiOwner::Environment(0), Some(&panel))
                .unwrap();
            ui.set_mod_panel_open(true);
            assert!(ui.mod_panel_open());
        }
        test_time::eventually("the panel settles", || {
            prepare(&mut world) == prepare(&mut world)
        });
        let before = prepare(&mut world);
        world.insert_resource(WorldClock::default().with_visual_time(day * world::TICKS_PER_DAY));
        assert_eq!(prepare(&mut world) != before, visible);
        assert_eq!(
            world
                .resource::<UiPresentationResource>()
                .hud_frame()
                .days_played,
            Some(f64::from(day))
        );
    }
}

/// A chest that covers the HUD keeps day rollovers and doll expiry out of publication.
#[test]
fn opaque_chest_repeats_across_doll_expiry_and_day_rollover() {
    use client_presentation::environment::WorldClock;
    use launcher::menu::settings_options::SettingId;
    use protocol::{ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent};

    let mut world = hud_world();
    {
        let mut presentation = world.resource_mut::<UiPresentationResource>();
        presentation.enable_player_preview();
        presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/chest.json","ui/hud_screen.json"]}"#.to_vec(),
                ),
                (
                    "ui/chest.json".into(),
                    br#"{"namespace":"chest","small_chest_screen":{"type":"screen","render_game_behind":false,
                        "controls":[{"title":{"type":"label","text":"Chest","localize":false}}]}}"#.to_vec(),
                ),
                (
                    "ui/hud_screen.json".into(),
                    br##"{"namespace":"hud","hud_screen":{"type":"screen","render_only_when_topmost":false,
                        "controls":[
                            {"days":{"type":"label","localize":false,"text":"#number_of_days_played_text",
                                "bindings":[{"binding_name":"#number_of_days_played_text"}]}},
                            {"doll":{"type":"custom","renderer":"hud_player_renderer","size":[15,15],
                                "bindings":[{"binding_name":"#paper_doll_visible","binding_name_override":"#visible"}]}}
                        ]}}"##.to_vec(),
                ),
            ]],
            ..Default::default()
        });
    }
    {
        let mut menu = world.resource_mut::<MenuRuntime>();
        menu.set_session_option(SettingId::HidePaperdoll, Some(0));
        menu.set_session_option(SettingId::ScreenAnimations, Some(0));
    }
    world
        .resource_mut::<UiRuntimeResource>()
        .apply_hud_rules(protocol::HudRules {
            show_days_played: Some(true),
            ..Default::default()
        });
    publish_frame(&mut world);
    assert!(scene_draws(&world, Scene::Hud));
    assert!(paper_doll_drawn(&world));
    let container = ContainerIdentity::window(7);
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        let mut runtime = world.resource_mut::<UiRuntimeResource>();
        runtime.publish_inventory_authority(&mut player, protocol::InventoryAuthority::Server);
        let open = InventoryEvent::Open(ContainerOpenEvent {
            container,
            window_type: protocol::WINDOW_TYPE_CONTAINER,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        });
        let content = InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                slot_type: Some(protocol::CONTAINER_NAME_LEVEL_ENTITY),
                ..container
            },
            slots: vec![NetworkItemStack::empty(); 27].into(),
            storage_item: NetworkItemStack::empty(),
        });
        runtime
            .enqueue_inventory_event(&mut player, 1, 2, open)
            .unwrap();
        runtime
            .enqueue_inventory_event(&mut player, 1, 3, content)
            .unwrap();
        runtime.drain_pending_inventory(&mut player);
        assert!(runtime.inventory_open());
    });
    test_time::eventually("the chest settles", || {
        publish_frame(&mut world) == UiPublication::Repeated
    });
    assert!(scene_draws(&world, Scene::Container));
    assert!(!scene_draws(&world, Scene::Hud));
    assert!(
        world
            .resource::<UiPresentationResource>()
            .engine_container_frame()
            .is_some()
    );
    assert!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .paper_doll_visible
    );
    let ticks = super::fight_input::ui_input_ticks(&world);

    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_secs(4));
    assert_eq!(
        publish_frame(&mut world),
        UiPublication::Repeated,
        "doll expiry"
    );
    assert_eq!(super::fight_input::ui_input_ticks(&world), ticks);
    assert!(
        !world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .paper_doll_visible
    );

    world.insert_resource(WorldClock::default().with_visual_time(world::TICKS_PER_DAY));
    assert_eq!(
        publish_frame(&mut world),
        UiPublication::Repeated,
        "day rollover"
    );
    assert_eq!(super::fight_input::ui_input_ticks(&world), ticks);
    assert_eq!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .days_played,
        Some(1.0)
    );

    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        world
            .resource_mut::<UiRuntimeResource>()
            .close_inventory(&mut player);
    });
    assert!(matches!(publish_frame(&mut world), UiPublication::Built(_)));
    assert!(scene_draws(&world, Scene::Hud));
    assert!(!paper_doll_drawn(&world));
    assert!(
        world
            .resource::<UiPresentationResource>()
            .hud_draw_nodes()
            .iter()
            .any(|node| matches!(&node.draw, json_ui::Draw::Text { text, .. } if text == "Days played: 1"))
    );
}

/// Checks whether the HUD paint emitted its paper doll control.
fn paper_doll_drawn(world: &World) -> bool {
    world
        .resource::<UiPresentationResource>()
        .hud_draw_nodes()
        .iter()
        .any(|node| matches!(&node.draw, json_ui::Draw::Custom { renderer, .. } if renderer == "hud_player_renderer"))
}

/// A topmost-only bed screen does not invalidate chat when the storm changes.
#[test]
fn chat_repeats_when_a_covered_bed_sees_a_storm() {
    use client_presentation::environment::WeatherState;
    use render_model::UiRebuildCause;

    let mut world = super::fight_input::fight_world();
    {
        let mut presentation = world.resource_mut::<UiPresentationResource>();
        presentation
            .enable_json_ui_inline(client_ui::test_support::frame_reuse_carrier())
            .unwrap();
        presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/bed_screen.json"]}"#.to_vec(),
                ),
                (
                    "ui/bed_screen.json".into(),
                    br#"{"namespace":"bed","in_bed_screen":{"type":"screen","render_only_when_topmost":true}}"#.to_vec(),
                ),
            ]],
            ..Default::default()
        });
    }
    world.resource_scope(|world, mut player: Mut<PlayerRuntime>| {
        world
            .resource_mut::<UiRuntimeResource>()
            .open_chat(&mut player);
    });
    world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(
            4,
            WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::PlayerFlags.wire_value(),
                    value: protocol::ActorMetadataValue::Byte(
                        protocol_ids::PlayerFlag::Sleeping.wire_value() as i8,
                    ),
                }]),
                properties: Arc::from([]),
                tick: 4,
            })),
        )
        .unwrap();
    test_time::eventually("chat settles over the bed", || {
        publish_frame(&mut world) == UiPublication::Repeated
    });
    assert!(world.resource::<UiRuntimeResource>().local_sleeping());
    assert!(scene_draws(&world, Scene::Chat));
    assert!(!scene_draws(&world, Scene::Bed));
    assert!(world.resource::<UiPresentationResource>().chat_drawn());
    let ticks = super::fight_input::ui_input_ticks(&world);

    world.insert_resource(WeatherState::default().with_visual_weather([1.0, 1.0]));
    assert_eq!(publish_frame(&mut world), UiPublication::Repeated);
    assert_eq!(super::fight_input::ui_input_ticks(&world), ticks);
    assert!(
        world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .thunderstorm
    );

    world.resource_mut::<UiRuntimeResource>().close_chat();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_secs(3));
    assert!(matches!(publish_frame(&mut world), UiPublication::Built(_)));
    assert!(scene_draws(&world, Scene::Bed));
    assert!(
        !world
            .resource::<UiPresentationResource>()
            .bed_hits()
            .is_empty()
    );
    let revision = world
        .resource::<render_scene::UiRenderSceneResource>()
        .revision;
    world.insert_resource(WeatherState::default());
    assert_eq!(
        publish_frame(&mut world),
        UiPublication::Built(UiRebuildCause::Presentation.into())
    );
    assert!(
        !world
            .resource::<UiPresentationResource>()
            .hud_frame()
            .thunderstorm
    );
    assert_ne!(
        world
            .resource::<render_scene::UiRenderSceneResource>()
            .revision,
        revision,
        "the visible bed changes with the storm"
    );
}

/// Checks the fixture's full paint stack after publication.
fn scene_draws(world: &World, scene: Scene) -> bool {
    let runtime = world.resource::<UiRuntimeResource>();
    let player = world.resource::<PlayerRuntime>();
    runtime
        .scenes(player, SceneHost::of(None, runtime))
        .visible(false)
        .contains(&scene)
}

/// A hotbar change made while the window has no size, so preparation returns early, shows once
/// the window can draw again.
#[test]
fn a_hotbar_change_during_a_zero_size_window_reaches_the_hud() {
    let mut world = fixture_world();
    world
        .resource_mut::<UiPresentationResource>()
        .set_loading_stage(None);
    hold(&mut world, 2);
    for _ in 0..3 {
        world.run_system_cached(prepare_ui_runtime).unwrap();
    }
    assert_eq!(hotbar_count(&world), Some(2));
    resize(&mut world, 0, 0);
    hold(&mut world, 5);
    world.run_system_cached(prepare_ui_runtime).unwrap();
    resize(&mut world, 1280, 720);
    world.run_system_cached(prepare_ui_runtime).unwrap();
    assert_eq!(
        hotbar_count(&world),
        Some(5),
        "the change made while hidden"
    );
}

/// Publication finishes preparing the closed inventory, which stops the capture naming its items,
/// without marking anything: the next capture runs, and later ones repeat, which debug builds
/// check against a fresh capture.
#[test]
fn a_held_item_keeps_reaching_the_hud_after_publication_prepares_the_inventory() {
    use crate::ui_runtime::presentation::publish_ui_runtime;
    let mut world = fixture_world();
    world.init_resource::<render_scene::UiRenderSceneResource>();
    world.init_resource::<render_scene::UiRenderStatsResource>();
    world
        .resource_mut::<UiPresentationResource>()
        .startup_mut()
        .release(1);
    hold(&mut world, 2);
    for _ in 0..6 {
        world.run_system_cached(prepare_ui_runtime).unwrap();
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
    }
    assert_eq!(hotbar_count(&world), Some(2));
}

/// Uploads get the loading allowance only until the frame that shows the world.
#[test]
fn upload_preparation_time_follows_the_loading_screen() {
    use client_runtime::publication::PublicationController;
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let mut world = fixture_world();
    let controller = PublicationController::new(config);
    world.insert_resource(controller.budget());
    world.insert_resource(controller);
    let prepare = |world: &mut World| {
        world.run_system_cached(prepare_ui_runtime).unwrap();
        let covered = world
            .resource::<UiPresentationResource>()
            .loading_stage()
            .is_some();
        let budget = world.resource::<render_scene::ChunkUploadBudget>();
        (covered, budget.max_preparation_time)
    };
    assert_eq!(
        prepare(&mut world),
        (true, config.covered_frame_preparation_time)
    );
    world
        .resource_mut::<UiPresentationResource>()
        .startup_mut()
        .release(1);
    assert_eq!(
        prepare(&mut world),
        (false, config.maximum_frame_preparation_time)
    );
}

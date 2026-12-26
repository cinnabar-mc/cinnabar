//! What each UI preparation hands on: runtime changes to the HUD and the upload allowance.

use super::hud_visibility::fixture_world;
use crate::ui_runtime::presentation::prepare_ui_runtime;
use bevy::window::{PrimaryWindow, Window};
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

/// Hidden timers and weather stay current without rebuilding until their line can draw.
#[test]
fn hidden_world_updates_repeat_and_a_shown_day_rollover_builds() {
    use crate::ui_runtime::presentation::publish_ui_runtime;
    use client_presentation::environment::{WeatherState, WorldClock};
    use render_model::{UiPublication, UiRebuildCause};

    let mut world = super::fight_input::fight_world();
    let frame = |world: &mut World| {
        world.run_system_cached(prepare_ui_runtime).unwrap();
        world.run_system_cached(publish_ui_runtime).unwrap();
        world.increment_change_tick();
        world
            .resource::<UiPresentationResource>()
            .last_publication()
            .unwrap()
    };
    test_time::eventually("the HUD settles", || {
        frame(&mut world) == UiPublication::Repeated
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
    assert_eq!(frame(&mut world), UiPublication::Repeated);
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
    assert!(matches!(frame(&mut world), UiPublication::Built(_)));
    world.insert_resource(WorldClock::default().with_visual_time(2 * world::TICKS_PER_DAY));
    assert_eq!(
        frame(&mut world),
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

    let mut world = super::fight_input::fight_world();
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

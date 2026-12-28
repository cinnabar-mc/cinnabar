//! A controller works every kind of container screen without a mouse.
use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::input::gamepad::{Gamepad, GamepadAxis, GamepadButton};
use client_shell::menu::{MenuRuntime, test_support::remap_control};
use inventory::inventory_ledger::InventoryTarget;
use launcher::menu::settings_options::{BindingId, SettingId};
use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent, NetworkItemStack};
use semantic_input::{InputMode, PhysicalControl};
use ui_screens::container_actions::SEARCH_TAB;

/// The creative fixture's first group head on its Construction tab, after six loose items.
const GROUP_HEAD: usize = 6;
/// The catalog group that head folds.
const HEADED_GROUP: u32 = 4;

struct Harness {
    app: App,
    window: Entity,
    pad: Entity,
}

impl Harness {
    fn new((mut app, window): (App, Entity)) -> Self {
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        let mut harness = Self { app, window, pad };
        harness.app.update();
        harness
    }

    /// The personal inventory with a stack of `count` stone in the first hotbar slot.
    fn personal(count: u16) -> Self {
        Self::new(ordered::personal_app(count))
    }

    /// A server window of `window_type` over the same inventory.
    fn server_window(count: u16, window_type: i8, storage: usize) -> Self {
        let (mut player, mut runtime) = ordered::stone_session(count);
        let container = ContainerIdentity::window(7);
        let open = InventoryEvent::Open(protocol::ContainerOpenEvent {
            container,
            window_type,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        });
        let content = InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                slot_type: Some(protocol::CONTAINER_NAME_LEVEL_ENTITY),
                ..container
            },
            slots: vec![NetworkItemStack::empty(); storage].into(),
            storage_item: NetworkItemStack::empty(),
        });
        let session = runtime.session_id();
        let events = std::iter::once(open).chain((storage > 0).then_some(content));
        for (sequence, event) in events.enumerate() {
            runtime
                .enqueue_inventory_event(&mut player, session, sequence as u64 + 1, event)
                .unwrap();
        }
        runtime.drain_pending_inventory(&mut player);
        assert!(runtime.inventory_open());
        let mut view = client_ui::test_support::undrawn_container();
        redraw(&mut view, &player, &runtime);
        let at = ordered::player_slot_point(&view, 0);
        Self::new(ordered::inventory_app(player, runtime, view, at))
    }

    /// The personal inventory drawn as a close button and `extra` controls.
    fn drawn_with(extra: &[serde_json::Value]) -> Self {
        let (mut app, window) = ordered::personal_app(8);
        let view = {
            let player = app.world().resource::<client_state::PlayerRuntime>();
            presentation_with_controls(player, app.world().resource::<UiRuntimeResource>(), extra)
        };
        app.insert_resource(UiPresentationResource(Box::new(view)));
        Self::new((app, window))
    }

    /// The creative inventory drawn with its five item tabs, a catalog that shows its first entry,
    /// the entry at `GROUP_HEAD` and a patch of the item grid's empty background.
    fn creative() -> Self {
        let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
        let mut runtime = client_ui::test_support::creative_with(&mut player, 64);
        runtime
            .inventory_ledger_mut(&mut player)
            .apply_registry(&protocol::ItemRegistryEvent {
                entries: protocol::vanilla_item_registry(),
            });
        ordered::admit_personal(&mut player, &mut runtime);
        let tabs = (1..=5).map(|tab| {
            serde_json::json!({(format!("tab_{tab}")): {
                "type": "toggle", "size": [10, 10], "offset": [tab * 12 - 60, -40],
                "toggle_name": "navigation_tab", "toggle_group_forced_index": tab,
            }})
        });
        let row = |index: usize| {
            serde_json::json!({(format!("row_{index}")): {
                "type": "button", "size": [18, 18], "focus_enabled": true,
                "collection_scope": "recipe_book", "collection_index": index,
            }})
        };
        let catalog = serde_json::json!({"catalog": {
            "type": "scroll_view", "size": [22, 20], "offset": [-40, 30],
            "scroll_view_port": "port", "scroll_content": "content",
            "scrollbar_track": "track", "scrollbar_box": "box",
            "controls": [
                {"port": {
                    "type": "panel", "size": [18, 20], "clips_children": true,
                    "anchor_from": "top_left", "anchor_to": "top_left",
                    "controls": [{"content": {
                        "type": "stack_panel", "size": [18, "100%c"],
                        "anchor_from": "top_left", "anchor_to": "top_left",
                        "controls": [row(0), row(1)],
                    }}],
                }},
                {"track": {
                    "type": "scroll_track", "size": [4, 20],
                    "anchor_from": "top_right", "anchor_to": "top_right",
                    "controls": [{"box": {"type": "scrollbar_box", "size": [4, 20]}}],
                }},
            ],
        }});
        let head = serde_json::json!({"head": {
            "type": "button", "size": [18, 18], "offset": [60, -10],
            "collection_scope": "recipe_book", "collection_index": GROUP_HEAD,
        }});
        let background = serde_json::json!({"background": {
            "type": "input_panel", "size": [20, 20], "offset": [40, 30],
            "button_mappings": [{"from_button_id": "button.menu_select",
                "to_button_id": "button.destroy_selection", "mapping_type": "pressed"}],
        }});
        let extra: Vec<_> = tabs.chain([catalog, head, background]).collect();
        let view = presentation_with_controls(&player, &runtime, &extra);
        Self::new(ordered::inventory_app(player, runtime, view, Vec2::ONE))
    }

    /// Puts the controller's cursor on the engine-drawn control for `hit`.
    fn aim_control(&mut self, hit: InventoryCellHit) {
        let view = &self.app.world().resource::<UiPresentationResource>().0;
        let at = control_point(view, hit);
        self.aim_window(at);
    }

    /// Puts the controller's cursor at a point in the window.
    fn aim_window(&mut self, at: Vec2) {
        let view = &self.app.world().resource::<UiPresentationResource>().0;
        let point = UiPoint::new(at.x, at.y).unwrap();
        let gui = view.inventory_gui_point(point, SIZE, 1.0).unwrap();
        self.aim_at(gui);
    }

    /// Puts the controller's cursor on the item grid's empty background.
    fn aim_grid_background(&mut self) {
        let view = &self.app.world().resource::<UiPresentationResource>().0;
        let hits = &view.engine_container_frame().unwrap().hits;
        let rect = hits
            .iter()
            .find(|hit| hit.pressed.as_deref() == Some("button.destroy_selection"))
            .unwrap()
            .rect;
        self.aim_at([
            (rect.x + rect.w / 2.0) as f32,
            (rect.y + rect.h / 2.0) as f32,
        ]);
    }

    /// Covers the inventory with a mod's view, or uncovers it.
    fn show_mod_view(&mut self, shown: bool) {
        self.app
            .world_mut()
            .resource_scope(|world, mut view: Mut<UiPresentationResource>| {
                set_mod_view(&mut view.0, shown);
                redraw(
                    &mut view.0,
                    world.resource::<client_state::PlayerRuntime>(),
                    world.resource::<UiRuntimeResource>(),
                );
            });
    }

    fn runtime(&self) -> &UiRuntimeResource {
        self.app.world().resource::<UiRuntimeResource>()
    }

    fn player(&self) -> &client_state::PlayerRuntime {
        self.app.world().resource::<client_state::PlayerRuntime>()
    }

    fn pad(&mut self) -> Mut<'_, Gamepad> {
        self.app.world_mut().get_mut::<Gamepad>(self.pad).unwrap()
    }

    /// Runs one frame, after which this frame's button edges are spent.
    fn frame(&mut self) {
        self.app.update();
        self.pad().digital_mut().clear();
    }

    fn press(&mut self, button: GamepadButton) {
        self.pad().digital_mut().press(button);
        self.frame();
    }

    fn release(&mut self, button: GamepadButton) {
        self.pad().digital_mut().release(button);
        self.frame();
    }

    fn tap(&mut self, button: GamepadButton) {
        self.press(button);
        self.release(button);
    }

    /// A GUI point inside the cell for `hit`.
    fn cell(&self, hit: InventoryCellHit) -> [f32; 2] {
        let view = &self.app.world().resource::<UiPresentationResource>().0;
        let (_, at) = view
            .inventory_screen_cells()
            .into_iter()
            .find(|(cell, _)| *cell == hit)
            .unwrap_or_else(|| panic!("{hit:?} is not drawn"));
        at
    }

    /// Puts the controller's cursor inside the cell for `hit`.
    fn aim(&mut self, hit: InventoryCellHit) {
        self.aim_at(self.cell(hit));
    }

    /// Moves the mouse inside the cell for `hit`.
    fn move_mouse(&mut self, hit: InventoryCellHit) {
        let view = &self.app.world().resource::<UiPresentationResource>().0;
        let at = window_point(view, self.cell(hit));
        self.move_mouse_to(at);
    }

    /// Moves the mouse to a point in the window.
    fn move_mouse_to(&mut self, at: Vec2) {
        self.app
            .world_mut()
            .get_mut::<Window>(self.window)
            .unwrap()
            .set_cursor_position(Some(at));
    }

    fn press_mouse(&mut self, button: MouseButton) {
        self.app
            .world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(button);
        self.frame();
    }

    fn release_mouse(&mut self, button: MouseButton) {
        let window = self.window;
        self.app
            .world_mut()
            .write_message(bevy::input::mouse::MouseButtonInput {
                button,
                state: ButtonState::Released,
                window,
            });
        self.frame();
    }

    fn aim_at(&mut self, gui: [f32; 2]) {
        let mut runtime = self.app.world_mut().resource_mut::<UiRuntimeResource>();
        let controller = &mut runtime.screen_state_mut().controller;
        controller.release();
        controller.take(gui);
    }

    fn count(&self, target: InventoryTarget) -> u16 {
        self.player()
            .inventory
            .ledger()
            .target_stack(target)
            .map_or(0, |stack| stack.count)
    }

    fn slot(&self, slot: u8) -> u16 {
        self.count(InventoryTarget::Player(slot))
    }

    fn held(&self) -> u16 {
        self.player()
            .inventory
            .ledger()
            .cursor_stack()
            .map_or(0, |stack| stack.count)
    }
}

#[test]
fn a_moves_a_stack_and_x_splits_it() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::West);
    assert_eq!((inventory.slot(0), inventory.held()), (4, 4));
    inventory.aim(InventoryCellHit::Player(1));
    inventory.tap(GamepadButton::West);
    assert_eq!((inventory.slot(1), inventory.held()), (1, 3));
    inventory.aim(InventoryCellHit::Player(2));
    inventory.tap(GamepadButton::South);
    assert_eq!((inventory.slot(2), inventory.held()), (3, 0));
}

/// Y also opens the inventory by default, so the press must not close the screen it acts on.
#[test]
fn y_moves_a_stack_to_the_other_section_and_keeps_the_inventory_open() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::North);
    assert!(inventory.runtime().inventory_open());
    assert_eq!(inventory.slot(0), 0);
    assert_eq!((9..36).map(|slot| inventory.slot(slot)).sum::<u16>(), 8);
}

#[test]
fn swapping_x_and_y_swaps_split_and_quick_move() {
    let mut inventory = Harness::personal(8);
    let mut menu = MenuRuntime::new(false, 2, "Controller".into());
    menu.set_session_option(SettingId::SwapGamepadXyButtons, Some(1));
    inventory.app.insert_resource(menu);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::North);
    assert_eq!((inventory.slot(0), inventory.held()), (4, 4));
}

#[test]
fn holding_a_across_slots_splits_the_held_stack() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.aim(InventoryCellHit::Player(1));
    inventory.press(GamepadButton::South);
    inventory.aim(InventoryCellHit::Player(2));
    inventory.frame();
    inventory.release(GamepadButton::South);
    assert_eq!((inventory.slot(1), inventory.slot(2)), (4, 4));
}

#[test]
fn a_controller_moves_stacks_in_and_out_of_a_chest() {
    let mut chest = Harness::server_window(8, protocol::WINDOW_TYPE_CONTAINER, 27);
    chest.aim(InventoryCellHit::Player(0));
    chest.tap(GamepadButton::North);
    assert_eq!(chest.slot(0), 0);
    assert_eq!(chest.count(InventoryTarget::Storage(0)), 8);
    chest.aim(InventoryCellHit::Storage(0));
    chest.tap(GamepadButton::South);
    assert_eq!(chest.held(), 8);
    chest.aim(InventoryCellHit::Storage(5));
    chest.tap(GamepadButton::West);
    assert_eq!(chest.count(InventoryTarget::Storage(5)), 1);
}

#[test]
fn a_controller_fills_the_crafting_grids() {
    let personal = Harness::personal(8);
    let table = Harness::server_window(8, protocol::WINDOW_TYPE_WORKBENCH, 0);
    for (mut screen, first) in [(personal, 28), (table, 32)] {
        screen.aim(InventoryCellHit::Player(0));
        screen.tap(GamepadButton::South);
        for cell in [first, first + 1] {
            screen.aim(InventoryCellHit::Craft(cell));
            screen.tap(GamepadButton::West);
            assert_eq!(screen.count(InventoryTarget::Craft(cell)), 1, "{cell}");
        }
        assert_eq!(screen.held(), 6);
    }
}

#[test]
fn a_controller_takes_from_the_creative_catalog_and_opens_its_search() {
    let mut creative = Harness::creative();
    creative.aim_control(InventoryCellHit::RecipeBook(0));
    creative.tap(GamepadButton::South);
    assert!(creative.held() > 0);

    creative.aim_control(InventoryCellHit::CreativeSearch);
    creative.tap(GamepadButton::West);
    assert!(!creative.runtime().screen_state().text_focused());
    creative.tap(GamepadButton::South);
    assert!(creative.runtime().screen_state().text_focused());
}

#[test]
fn the_bumpers_change_the_creative_tab() {
    let mut creative = Harness::creative();
    let open = |creative: &Harness| creative.runtime().creative_tab(creative.player());
    let first = open(&creative);
    let mut seen = Vec::new();
    for _ in 0..5 {
        creative.tap(GamepadButton::RightTrigger);
        seen.push(open(&creative));
    }
    assert_eq!(seen.last(), Some(&first));
    assert!(seen.contains(&SEARCH_TAB));
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), 5);
    creative.tap(GamepadButton::RightTrigger);
    creative.tap(GamepadButton::LeftTrigger);
    assert_eq!(open(&creative), first);
}

/// The last tab is still drawn when a bumper and A arrive together, so A takes nothing from the
/// tab that opens.
#[test]
fn a_press_beside_a_bumper_does_not_take_an_unseen_item() {
    let mut creative = Harness::creative();
    let stocked = creative.runtime().creative_tab(creative.player());
    creative.tap(GamepadButton::RightTrigger);
    creative.aim_control(InventoryCellHit::RecipeBook(0));
    creative
        .pad()
        .digital_mut()
        .press(GamepadButton::LeftTrigger);
    creative.tap(GamepadButton::South);
    assert_eq!(creative.runtime().creative_tab(creative.player()), stocked);
    assert_eq!(creative.held(), 0);
    creative.tap(GamepadButton::South);
    assert_eq!(creative.held(), 64);
}

/// Until the list is drawn scrolled, another entry is still under the cursor.
#[test]
fn a_press_beside_a_step_that_scrolls_does_not_take_the_entry_scrolled_away() {
    let mut creative = Harness::creative();
    creative.aim_control(InventoryCellHit::RecipeBook(0));
    creative.pad().digital_mut().press(GamepadButton::DPadDown);
    creative.tap(GamepadButton::South);
    let state = creative.runtime().screen_state();
    assert!(state.container_scroll.values().any(|offset| *offset > 0.0));
    assert_eq!(creative.held(), 0);
}

/// Off the screen's panels the held stack is dropped: all of it by A or Y, one item by X.
#[test]
fn buttons_off_the_panels_drop_the_held_stack() {
    for (button, left) in [
        (GamepadButton::South, 0),
        (GamepadButton::North, 0),
        (GamepadButton::West, 7),
    ] {
        let mut inventory = Harness::personal(8);
        inventory.aim(InventoryCellHit::Player(0));
        inventory.tap(GamepadButton::South);
        assert_eq!(inventory.held(), 8);
        inventory.aim_at([2.0, 2.0]);
        inventory.tap(button);
        assert_eq!(
            (inventory.held(), inventory.slot(0)),
            (left, 0),
            "{button:?}"
        );
    }
}

#[test]
fn only_a_deletes_the_held_stack_on_the_item_grid() {
    let mut creative = Harness::creative();
    creative.aim_control(InventoryCellHit::RecipeBook(0));
    creative.tap(GamepadButton::South);
    assert_eq!(creative.held(), 64);
    creative.aim_grid_background();
    creative.tap(GamepadButton::North);
    assert_eq!(creative.held(), 64);
    creative.tap(GamepadButton::South);
    assert_eq!(creative.held(), 0);
}

/// A quick move on the catalog deletes a held stack, so Y must not start one.
#[test]
fn y_keeps_the_held_stack_on_a_catalog_item_and_a_group_head() {
    let item = InventoryCellHit::RecipeBook(0);
    let head = InventoryCellHit::RecipeBook(GROUP_HEAD);
    let mut creative = Harness::creative();
    creative.aim_control(InventoryCellHit::CreativeTab(0));
    creative.tap(GamepadButton::South);
    creative.aim_control(item);
    creative.tap(GamepadButton::South);
    assert_eq!(creative.held(), 64);
    for entry in [item, head] {
        creative.aim_control(entry);
        creative.tap(GamepadButton::North);
        assert_eq!(creative.held(), 64, "{entry:?}");
    }
    creative.tap(GamepadButton::South);
    assert_eq!(creative.held(), 0);
    // With nothing held the same entry unfolds, so it is a group's head.
    let unfolded = |creative: &Harness| {
        let state = creative.runtime().screen_state();
        state.creative_expanded.contains(&HEADED_GROUP)
    };
    assert!(!unfolded(&creative));
    creative.tap(GamepadButton::South);
    assert!(unfolded(&creative));
}

#[test]
fn y_leaves_the_stack_in_a_slot_while_another_is_held() {
    let mut chest = Harness::server_window(8, protocol::WINDOW_TYPE_CONTAINER, 27);
    chest.aim(InventoryCellHit::Player(0));
    chest.tap(GamepadButton::West);
    assert_eq!((chest.slot(0), chest.held()), (4, 4));
    chest.tap(GamepadButton::North);
    assert_eq!((chest.slot(0), chest.held()), (4, 4));
    assert_eq!(chest.count(InventoryTarget::Storage(0)), 0);
}

#[test]
fn a_double_press_gathers_with_a_but_not_with_y() {
    let mut chest = Harness::server_window(8, protocol::WINDOW_TYPE_CONTAINER, 27);
    chest.aim(InventoryCellHit::Player(0));
    chest.tap(GamepadButton::West);
    chest.aim(InventoryCellHit::Player(1));
    chest.tap(GamepadButton::West);
    chest.tap(GamepadButton::North);
    chest.tap(GamepadButton::North);
    assert_eq!((chest.slot(0), chest.held()), (4, 3));

    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::West);
    inventory.aim(InventoryCellHit::Player(1));
    inventory.tap(GamepadButton::South);
    inventory.tap(GamepadButton::South);
    assert_eq!((inventory.slot(0), inventory.held()), (4, 4));
    inventory.frame();
    inventory.tap(GamepadButton::South);
    assert_eq!((inventory.slot(0), inventory.held()), (0, 8));
}

/// A click lands where the mouse is, and the held stick steers again only after it is let go.
#[test]
fn a_mouse_click_wins_over_a_pushed_stick() {
    let mut inventory = Harness::personal(8);
    let push = |harness: &mut Harness, x| {
        harness.pad().analog_mut().set(GamepadAxis::LeftStickX, x);
    };
    inventory.aim(InventoryCellHit::Player(1));
    push(&mut inventory, 1.0);
    inventory.frame();
    assert!(
        inventory
            .runtime()
            .screen_state()
            .controller
            .position()
            .is_some()
    );
    inventory.press_mouse(MouseButton::Left);
    inventory.release_mouse(MouseButton::Left);
    assert_eq!((inventory.held(), inventory.slot(0)), (8, 0));
    assert_eq!(
        inventory.runtime().screen_state().controller.position(),
        None
    );
    push(&mut inventory, 0.0);
    inventory.frame();
    push(&mut inventory, 1.0);
    inventory.frame();
    assert!(
        inventory
            .runtime()
            .screen_state()
            .controller
            .position()
            .is_some()
    );
}

#[test]
fn a_moved_mouse_wins_over_a_pushed_stick() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(1));
    inventory
        .pad()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 1.0);
    inventory.frame();
    inventory.move_mouse(InventoryCellHit::Player(2));
    for _ in 0..2 {
        inventory.frame();
        let state = inventory.runtime().screen_state();
        assert_eq!(state.controller.position(), None);
    }
}

/// A click typed around with keys arrives through the ordered presses instead of the mouse state.
#[test]
fn an_ordered_click_wins_over_a_pushed_stick() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(1));
    inventory
        .pad()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 1.0);
    inventory
        .app
        .world_mut()
        .run_system_once(
            |mut player: ResMut<client_state::PlayerRuntime>,
             mut runtime: ResMut<UiRuntimeResource>,
             window: Single<&Window, With<PrimaryWindow>>,
             view: Res<UiPresentationResource>| {
                apply_screen_presses(
                    &[MouseButton::Left],
                    &mut player,
                    &mut runtime,
                    &window,
                    Some(&*view.0),
                    None,
                    None,
                    &Time::default(),
                );
            },
        )
        .unwrap();
    inventory.frame();
    assert_eq!((inventory.held(), inventory.slot(0)), (8, 0));
    let state = inventory.runtime().screen_state();
    assert_eq!(state.controller.position(), None);
}

#[test]
fn a_moved_mouse_does_not_carry_on_a_controller_drag() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.aim(InventoryCellHit::Player(1));
    inventory.press(GamepadButton::South);
    inventory.move_mouse(InventoryCellHit::Player(2));
    inventory.frame();
    inventory.release(GamepadButton::South);
    assert_eq!((inventory.slot(1), inventory.slot(2)), (8, 0));
}

#[test]
fn a_moved_mouse_does_not_carry_on_a_controller_scrollbar_drag() {
    let (app, window, thumb) = scrollbar::scrollbar_app();
    let mut inventory = Harness::new((app, window));
    inventory.aim_window(thumb);
    inventory.press(GamepadButton::South);
    let state = inventory.runtime().screen_state();
    assert!(state.container_scroll_drag.is_some());
    inventory.move_mouse_to(thumb + Vec2::new(0.0, 10.0));
    inventory.frame();
    let state = inventory.runtime().screen_state();
    assert!(state.container_scroll_drag.is_none());
    assert!(state.container_scroll.values().all(|offset| *offset == 0.0));
}

#[test]
fn a_moved_mouse_disarms_the_close_button_a_controller_pressed() {
    let mut inventory = Harness::drawn_with(&[]);
    let close = InventoryCellHit::Widget(Widget::Close);
    let view = &inventory.app.world().resource::<UiPresentationResource>().0;
    let at = control_point(view, close);
    inventory.aim_control(close);
    inventory.press(GamepadButton::South);
    assert!(inventory.runtime().screen_state().container_close_armed);
    inventory.move_mouse_to(at + Vec2::ONE);
    inventory.frame();
    assert!(!inventory.runtime().screen_state().container_close_armed);
    inventory.release(GamepadButton::South);
    assert!(inventory.runtime().inventory_open());
}

/// Each device's late release leaves the drag the other has begun since.
#[test]
fn a_late_release_does_not_end_the_other_devices_drag() {
    let spread = |inventory: &Harness| [1, 2, 3].map(|slot| inventory.slot(slot));

    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.aim(InventoryCellHit::Player(1));
    inventory.press(GamepadButton::West);
    inventory.move_mouse(InventoryCellHit::Player(2));
    inventory.press_mouse(MouseButton::Right);
    inventory.release(GamepadButton::West);
    inventory.move_mouse(InventoryCellHit::Player(3));
    inventory.frame();
    assert_eq!(spread(&inventory), [1, 1, 1]);

    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.move_mouse(InventoryCellHit::Player(1));
    inventory.press_mouse(MouseButton::Right);
    inventory.aim(InventoryCellHit::Player(2));
    inventory.press(GamepadButton::West);
    inventory.release_mouse(MouseButton::Right);
    inventory.aim(InventoryCellHit::Player(3));
    inventory.frame();
    assert_eq!(spread(&inventory), [1, 1, 1]);
}

/// The lost controller never lets go of A, so without a check another one would spread the stack.
#[test]
fn a_disconnected_controller_ends_its_drag() {
    let mut inventory = Harness::personal(8);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.aim(InventoryCellHit::Player(1));
    inventory.press(GamepadButton::South);
    let other = inventory.app.world_mut().spawn(Gamepad::default()).id();
    let lost = std::mem::replace(&mut inventory.pad, other);
    inventory.app.world_mut().despawn(lost);
    inventory.aim(InventoryCellHit::Player(2));
    inventory.frame();
    assert_eq!((inventory.slot(1), inventory.slot(2)), (8, 0));
}

#[test]
fn a_mod_view_over_the_inventory_ends_a_controller_drag() {
    let slots = [0, 1, 2].map(|slot| {
        serde_json::json!({(format!("slot_{slot}")): {
            "type": "button", "size": [18, 18], "offset": [slot * 20 - 60, 20],
            "collection_scope": "hotbar_items", "collection_index": slot,
        }})
    });
    let mut inventory = Harness::drawn_with(&slots);
    inventory.aim_control(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    inventory.aim_control(InventoryCellHit::Player(1));
    inventory.press(GamepadButton::South);
    assert_eq!(inventory.slot(1), 8);
    inventory.show_mod_view(true);
    inventory.frame();
    inventory.show_mod_view(false);
    inventory.aim_control(InventoryCellHit::Player(2));
    inventory.frame();
    assert_eq!((inventory.slot(1), inventory.slot(2)), (8, 0));
}

#[test]
fn a_click_as_a_controller_opens_the_inventory_lands_on_the_mouse() {
    let (mut app, window) = ordered::personal_app(8);
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .set_input_mode(InputMode::GamePad);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    let inventory = Harness::new((app, window));
    assert_eq!((inventory.held(), inventory.slot(0)), (8, 0));
}

#[test]
fn the_left_stick_moves_the_cursor_and_the_mouse_takes_it_back() {
    let mut inventory = Harness::personal(8);
    assert_eq!(
        inventory.runtime().screen_state().controller.position(),
        None
    );
    inventory
        .app
        .insert_resource(Time::<Real>::new(std::time::Instant::now()));
    inventory.aim_at([100.0, 100.0]);
    inventory
        .pad()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 1.0);
    for _ in 0..4 {
        inventory
            .app
            .world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(50));
        inventory.frame();
    }
    let [x, y] = inventory.runtime().inventory_pointer_gui().unwrap();
    assert!(x > 100.0 && y == 100.0, "{x} {y}");

    inventory
        .pad()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 0.0);
    let window = inventory.window;
    inventory
        .app
        .world_mut()
        .get_mut::<Window>(window)
        .unwrap()
        .set_cursor_position(Some(Vec2::new(3.0, 3.0)));
    inventory.frame();
    assert_eq!(
        inventory.runtime().screen_state().controller.position(),
        None
    );
}

#[test]
fn a_resting_stick_inside_the_deadzone_leaves_the_mouse_in_charge() {
    let mut inventory = Harness::personal(8);
    inventory
        .pad()
        .analog_mut()
        .set(GamepadAxis::LeftStickX, 0.1);
    inventory.frame();
    assert_eq!(
        inventory.runtime().screen_state().controller.position(),
        None
    );
}

/// Opening the inventory with a controller shows its cursor at once, without a stick push.
#[test]
fn an_inventory_opened_by_a_controller_starts_with_its_cursor() {
    let (mut app, window) = ordered::personal_app(8);
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .set_input_mode(InputMode::GamePad);
    let inventory = Harness::new((app, window));
    let size = inventory
        .app
        .world()
        .resource::<UiPresentationResource>()
        .0
        .inventory_gui_size(SIZE, 1.0)
        .unwrap();
    assert_eq!(
        inventory.runtime().screen_state().controller.position(),
        Some(size.map(|side| side / 2.0))
    );
}

#[test]
fn the_close_button_answers_a_but_not_x_or_y() {
    let mut inventory = Harness::drawn_with(&[]);
    inventory.aim_control(InventoryCellHit::Widget(Widget::Close));
    inventory.tap(GamepadButton::West);
    inventory.tap(GamepadButton::North);
    assert!(inventory.runtime().inventory_open());
    inventory.tap(GamepadButton::South);
    assert!(!inventory.runtime().inventory_open());
}

/// A book closes on the press of its Done button, which is not also the world drop bound to that
/// button; the next press is.
#[test]
fn finishing_a_book_with_a_does_not_drop_the_held_item() {
    let (mut player, mut runtime) = ordered::stone_session(8);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    runtime.open_book(BookState::new(
        BookSource::Held(0),
        vec!["page".into()],
        true,
        String::new(),
        String::new(),
    ));
    let view = presentation(&player, &runtime);
    let (mut app, window) = ordered::inventory_app(player, runtime, view, Vec2::ONE);
    let mut menu = MenuRuntime::new(false, 2, "Controller".into());
    assert!(remap_control(
        &mut menu,
        BindingId::Drop.row(true).unwrap(),
        PhysicalControl::GamepadButton(0)
    ));
    app.insert_resource(menu).add_systems(
        Update,
        drive_world_inventory_keys.after(drive_inventory_ui_actions),
    );
    let mut book = Harness::new((app, window));
    let hotbar = |harness: &Harness| {
        let stack = harness.player().inventory.ledger().displayed_stack(0);
        stack.map(|stack| stack.count)
    };
    book.aim_control(InventoryCellHit::Widget(Widget::Reader(ReaderButton::Done)));
    book.tap(GamepadButton::South);
    assert!(!book.runtime().inventory_open());
    assert_eq!(hotbar(&book), Some(8));
    book.tap(GamepadButton::South);
    assert_eq!(hotbar(&book), Some(7));
}

/// The controller's A press is never a mouse button, so a hotbar slot bound to one stays put.
#[test]
fn a_does_not_trigger_a_hotbar_slot_bound_to_the_left_mouse_button() {
    let mut inventory = Harness::personal(8);
    let mut menu = MenuRuntime::new(false, 2, "Controller".into());
    assert!(remap_control(
        &mut menu,
        BindingId::Hotbar4.row(false).unwrap(),
        PhysicalControl::MouseButton(
            client_shell::physical_input::mouse_button_code(MouseButton::Left).unwrap(),
        ),
    ));
    inventory.app.insert_resource(menu);
    inventory.aim(InventoryCellHit::Player(0));
    inventory.tap(GamepadButton::South);
    assert_eq!((inventory.held(), inventory.slot(3)), (8, 0));
}

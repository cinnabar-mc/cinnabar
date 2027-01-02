//! Inventory input routing for world shortcuts, open screens and pointer gestures.
use super::dispatch_bound_inventory_hotbar;
use super::drop_swing::DropSwing;
use crate::ui_runtime::input_owner::InputOwner;
use bevy::ecs::message::{MessageCursor, Messages};
use bevy::input::gamepad::Gamepad;
use bevy::prelude::{KeyCode, Local, MessageReader, Query, Res, ResMut, Single, With};
use bevy::window::PrimaryWindow;
use bevy::{
    input::{
        ButtonState,
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel},
    },
    prelude::{ButtonInput, MouseButton, Time},
    time::Real,
    window::Window,
};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use client_shell::menu::settings_options::control_bindings::{
    binding_gamepad, binding_key, binding_keyboard_key, binding_mouse, binding_pressed,
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::interaction::dispatch_inventory_key;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};
use ui::UiPoint;
use ui_screens::container_actions::{InventoryCellHit, Widget};
use {
    client_ui::ui_runtime::{
        UiRuntime,
        presentation::{UiPresentationRuntime, inventory_pointer::InventoryScreen},
        scene_stack::Scene,
    },
    inventory::inventory_ledger::{DropSource, InventoryTarget},
};

use launcher::menu::settings_options::BindingId;

mod controller;
use controller::{PointerEdges, drive_container};

/// Whether the vanilla inventory owns Menu Cancel, independently of an overlaid mod view.
pub(crate) fn accepts_menu_cancel(
    runtime: &UiRuntime,
    presentation: Option<&UiPresentationRuntime>,
) -> bool {
    runtime.inventory_open()
        && !presentation
            .is_some_and(|view| view.mod_ui().mod_view_shown() || view.mod_ui().mod_text_focused())
}

/// Consumes Menu Cancel on a vanilla inventory, saving book edits before closing it.
pub(super) fn handle_menu_cancel(
    player: &mut player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: Option<&UiPresentationRuntime>,
) -> bool {
    if !accepts_menu_cancel(runtime, presentation) {
        return false;
    }
    if runtime.commit_book(false) {
        runtime.close_inventory(player);
    }
    true
}

/// Transport and aim facts that decide whether a Use press opens the held book.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct HeldBookUse<'w> {
    network: Option<Res<'w, NetworkHandle<PackApplication>>>,
    press_target: crate::block_use::UsePressTarget<'w>,
}

/// In-world inventory keys: Q drops one item from the selected hotbar cell
/// (Control+Q the whole stack), F flags the next movement input with an off-hand swap, and a
/// right-click with a book in hand opens it unless an interactive block in front takes the press.
/// Vanilla 1.26.70 sends the swap flag for any held item, predicts nothing and lets the server
/// answer with both slots.
#[allow(
    clippy::too_many_arguments,
    reason = "Player authority is borrowed separately from UI state."
)]
pub(crate) fn drive_world_inventory_keys(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    gamepads: Query<&Gamepad>,
    window: Single<&Window, With<PrimaryWindow>>,
    keys: Res<ButtonInput<KeyCode>>,
    keyboard: Option<MessageReader<KeyboardInput>>,
    mouse: Res<ButtonInput<MouseButton>>,
    menu: Option<Res<client_shell::menu::MenuRuntime>>,
    presentation: Option<Res<UiPresentationResource>>,
    mut runtime: ResMut<UiRuntimeResource>,
    emote_input: Option<Res<client_state::ScreenInputConsumed>>,
    swing: DropSwing,
    touch: Option<Res<crate::semantic_controls::SemanticTouchTargets>>,
    book: HeldBookUse,
    mut movement: Option<ResMut<client_interaction::movement::MovementTicker>>,
) {
    // A screen resets held keys, so an OS repeat can look like a new button edge.
    let mut swap_key = false;
    if let Some(mut keyboard) = keyboard {
        for event in keyboard.read() {
            swap_key |= event.state == ButtonState::Pressed
                && !event.repeat
                && keys.just_pressed(event.key_code)
                && binding_key(menu.as_deref(), BindingId::SwapOffhand, event.key_code);
        }
    }
    if emote_input.is_some_and(|consumed| consumed.0) {
        return;
    }
    // A delayed touch Use can arrive with no new physical press.
    let touch_use = touch.is_some_and(|touch| touch.pressed(semantic_input::touch::USE));
    if !touch_use
        && keys.get_just_pressed().next().is_none()
        && mouse.get_just_pressed().next().is_none()
        && !gamepads
            .iter()
            .any(|pad| pad.get_just_pressed().next().is_some())
    {
        return;
    }
    let swap = swap_key
        || binding_mouse(menu.as_deref(), BindingId::SwapOffhand, &mouse)
        || binding_gamepad(menu.as_deref(), BindingId::SwapOffhand, &gamepads);
    let drop = binding_pressed(menu.as_deref(), BindingId::Drop, &keys, &mouse)
        || binding_gamepad(menu.as_deref(), BindingId::Drop, &gamepads);
    let use_book = binding_pressed(menu.as_deref(), BindingId::Use, &keys, &mouse) || touch_use;
    if !(swap || drop || use_book)
        || !accepts_world_keys(
            &window,
            &player_runtime,
            Some(&runtime),
            menu.as_deref(),
            presentation.as_deref().map(|presentation| &*presentation.0),
        )
    {
        return;
    }
    if swap && let Some(movement) = movement.as_deref_mut() {
        movement.mark_offhand_swap();
    }
    let HeldBookUse {
        network,
        press_target,
    } = book;
    // An interactive block in front takes the press, as a lectern does to place the book.
    let block_takes_use = movement
        .as_deref()
        .is_some_and(|movement| press_target.block_takes_press(movement));
    if (use_book
        && !block_takes_use
        // A touch eating hold keeps its press from a book that replaced the food this frame.
        && press_target.allows_item_use(&player_runtime)
        && runtime.open_held_book(
            &mut player_runtime,
            movement
                .as_deref()
                .and_then(|movement| movement.build_action_state())
                .map(|state| state.position),
            |packet| {
                network
                    .as_deref()
                    .is_some_and(|network| network.send_inventory_packet(packet).is_ok())
            },
        ))
        || !drop
    {
        return;
    }
    let Some(slot) = player_runtime.selected_hotbar_slot() else {
        return;
    };
    let control = keys.pressed(KeyCode::ControlLeft) || keys.pressed(KeyCode::ControlRight);
    if runtime
        .inventory_ledger_mut(&mut player_runtime)
        .begin_world_drop(slot, (!control).then_some(1))
        .is_ok()
    {
        swing.swing(&player_runtime, movement.as_deref());
    }
}

/// Whether in-world inventory keys act: a focused window, no screen taking input and a hotbar.
fn accepts_world_keys(
    window: &Window,
    player_runtime: &client_state::PlayerRuntime,
    runtime: Option<&UiRuntime>,
    menu: Option<&client_shell::menu::MenuRuntime>,
    presentation: Option<&UiPresentationRuntime>,
) -> bool {
    window.focused
        && !client_shell::screen_policy::absorbs_input(player_runtime, runtime, menu, presentation)
        && player_runtime
            .facts
            .player_game_mode()
            .is_none_or(|mode| mode.shows_hotbar())
}

/// Applies the mouse and controllers to the open container, or lets go of it when another screen
/// or the game reads input.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_inventory_ui_actions(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    mut gamepads: Query<&mut Gamepad>,
    time: Option<Res<Time<Real>>>,
    window: Single<&Window, With<PrimaryWindow>>,
    menu: Option<Res<client_shell::menu::MenuRuntime>>,
    mut mouse_buttons: ResMut<ButtonInput<MouseButton>>,
    mouse_messages: Option<Res<Messages<MouseButtonInput>>>,
    mut release_cursor: Local<MessageCursor<MouseButtonInput>>,
    wheel_messages: Option<Res<Messages<MouseWheel>>>,
    mut wheel_cursor: Local<MessageCursor<MouseWheel>>,
    presentation: Res<UiPresentationResource>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
    consent: Option<Res<client_state::ConsentInput>>,
    owner: InputOwner,
) {
    let input_available = !consent.is_some_and(|consent| consent.0)
        && (driven.is_some()
            || (window.focused && focus.as_ref().is_none_or(|focus| focus.available())));
    // Presses are this frame's only; modifiers stay held across frames.
    let (presses, shift, control) = if runtime.inventory_keys().has_presses() {
        runtime.inventory_keys_mut().take_frame()
    } else {
        let (shift, control) = runtime.inventory_keys().modifiers();
        (Vec::new(), shift, control)
    };
    if menu.as_ref().is_some_and(|menu| menu.is_visible())
        || !runtime.inventory_open()
        || !input_available
        || !owner
            .frame(&runtime, &player_runtime, menu.as_deref())
            .reads(|scene| scene == Scene::Container)
    {
        // Discard this frame's edges without replaying them when the container takes input.
        if let Some(messages) = wheel_messages.as_deref() {
            wheel_cursor.clear(messages);
        }
        if let Some(messages) = mouse_messages.as_deref() {
            release_cursor.clear(messages);
        }
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            runtime.release_container_pointer()
        });
        return;
    }
    let notches: Vec<(f32, MouseScrollUnit)> = wheel_messages
        .as_deref()
        .map(|messages| {
            wheel_cursor
                .read(messages)
                .map(|event| (event.y, event.unit))
                .collect()
        })
        .unwrap_or_default();
    // Button state is reset below while the inventory owns the pointer, so a later
    // physical release no longer surfaces as `just_released`; read raw edges too.
    let (mut primary_edge, mut secondary_edge) = (None, None);
    if let Some(messages) = mouse_messages.as_deref() {
        for input in release_cursor.read(messages) {
            match input.button {
                MouseButton::Left => primary_edge = Some(input.state),
                MouseButton::Right => secondary_edge = Some(input.state),
                _ => {}
            }
        }
    }
    // ButtonInput retains both edge flags for a release followed by a press.
    // The last raw edge decides whether that new inventory gesture remains held.
    if primary_edge == Some(ButtonState::Pressed) {
        mouse_buttons.clear_just_released(MouseButton::Left);
    }
    if secondary_edge == Some(ButtonState::Pressed) {
        mouse_buttons.clear_just_released(MouseButton::Right);
    }
    let (now_millis, seconds) = time.map_or((0, 0.0), |time| {
        let now = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
        (now, time.delta_secs())
    });
    let mut edges = drive_container(
        &gamepads.as_readonly(),
        &window,
        &presentation,
        menu.as_deref(),
        &mouse_buttons,
        &mut player_runtime,
        &mut runtime,
        seconds,
    );
    // A mouse button let go late must not end the controller's own drag either.
    if runtime.screen_state().controller.position().is_none() {
        edges.primary_released |= primary_edge == Some(ButtonState::Released);
        edges.secondary_released |= secondary_edge == Some(ButtonState::Released);
    }
    if edges == PointerEdges::default()
        && presses.is_empty()
        && notches.is_empty()
        && mouse_buttons.get_just_pressed().next().is_none()
        && mouse_buttons.get_just_released().next().is_none()
        && !runtime.screen_state().holds_gesture()
    {
        mouse_buttons.reset_all();
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            let (target, changed) =
                observe_pointer(&player_runtime, runtime, &window, &presentation);
            changed
                | target
                    .is_some_and(|target| update_hover(&player_runtime, runtime, target.hit, &[]))
        });
        return;
    }
    apply_inventory_pointer(
        &mut player_runtime,
        &mut runtime,
        &window,
        &presentation,
        menu.as_deref(),
        &mut mouse_buttons,
        edges,
        (presses, shift, control),
        &notches,
        focus.as_deref_mut(),
        now_millis,
    );
    if !runtime.inventory_open() {
        super::menu_cancel::end_pad_edges(&mut gamepads);
    }
}

/// Applies presses routed to the open inventory screen, after any keys already queued for it.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_screen_presses(
    buttons: &[MouseButton],
    player_runtime: &mut client_state::PlayerRuntime,
    runtime: &mut UiRuntime,
    window: &Window,
    presentation: Option<&UiPresentationRuntime>,
    menu: Option<&client_shell::menu::MenuRuntime>,
    focus: Option<&mut client_state::CursorFocus>,
    time: &Time<Real>,
) {
    let Some(presentation) =
        presentation.filter(|_| !buttons.is_empty() && runtime.inventory_open())
    else {
        return;
    };
    let mut pressed = ButtonInput::<MouseButton>::default();
    for button in buttons {
        pressed.press(*button);
    }
    let state = runtime.screen_state_mut();
    if state.controller.position().is_some() {
        state.end_gestures();
    }
    state.controller.yield_to_mouse();
    let frame = runtime.inventory_keys_mut().take_frame();
    let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    apply_inventory_pointer(
        player_runtime,
        runtime,
        window,
        presentation,
        menu,
        &mut pressed,
        PointerEdges::default(),
        frame,
        &[],
        focus,
        now_millis,
    );
}

/// The current hit may change under a stationary pointer as a container redraws.
struct PointerTarget {
    point: UiPoint,
    gui: Option<[f32; 2]>,
    mod_owned: bool,
    hit: Option<InventoryCellHit>,
}

/// Refreshes the window and pointer without dispatching an inventory action.
fn observe_pointer(
    player: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    window: &Window,
    presentation: &UiPresentationRuntime,
) -> (Option<PointerTarget>, bool) {
    let mut changed = runtime.observe_inventory_window(player);
    let focused = runtime.screen_state().search_focused;
    runtime.observe_inventory_search_focus(player);
    changed |= focused != runtime.screen_state().search_focused;
    let physical_size = [window.physical_width(), window.physical_height()];
    let point = match runtime.screen_state().controller.position() {
        Some(gui) => presentation.inventory_window_point(gui, physical_size, window.scale_factor()),
        None => window
            .cursor_position()
            .and_then(|at| UiPoint::new(at.x, at.y).ok()),
    };
    let Some(point) = point else {
        // A cancelled touch withdraws the pointer, so its release closes nothing.
        changed |= runtime.inventory_pointer_gui().is_some();
        runtime.set_inventory_pointer_gui(None);
        let state = runtime.screen_state_mut();
        changed |= state.hover.is_some() || state.holds_gesture() || !state.pointer.is_idle();
        state.set_hover(None);
        state.end_gestures();
        return (None, changed);
    };
    let gui = presentation.inventory_gui_point(point, physical_size, window.scale_factor());
    changed |= gui != runtime.inventory_pointer_gui();
    runtime.set_inventory_pointer_gui(gui);
    let mod_owned = presentation
        .mod_ui()
        .mod_screens_own([point.x(), point.y()]);
    let hit = gui
        .filter(|_| !mod_owned)
        .and_then(|gui| presentation.engine_container_hit(gui));
    let target = PointerTarget {
        point,
        gui,
        mod_owned,
        hit,
    };
    (Some(target), changed)
}

/// A stack update can clear the bundle selection without moving the pointer.
fn update_hover(
    player: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    hit: Option<InventoryCellHit>,
    notches: &[(f32, MouseScrollUnit)],
) -> bool {
    let before = (
        runtime.screen_state().hover,
        runtime.screen_state().bundle_cell,
    );
    runtime.screen_state_mut().set_hover(hit);
    runtime.scroll_bundle(player, notches.iter().map(|(turn, _)| *turn));
    before != (hit, runtime.screen_state().bundle_cell)
}

/// Applies one frame's buttons, key presses and wheel notches to the open inventory screen.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_inventory_pointer(
    player_runtime: &mut client_state::PlayerRuntime,
    runtime: &mut UiRuntime,
    window: &Window,
    presentation: &UiPresentationRuntime,
    menu: Option<&client_shell::menu::MenuRuntime>,
    mouse_buttons: &mut ButtonInput<MouseButton>,
    edges: PointerEdges,
    (presses, shift, control): (Vec<semantic_input::KeyboardKey>, bool, bool),
    notches: &[(f32, MouseScrollUnit)],
    mut focus: Option<&mut client_state::CursorFocus>,
    now_millis: u64,
) {
    let primary_pressed = mouse_buttons.just_pressed(MouseButton::Left) || edges.primary_pressed;
    let secondary_pressed =
        mouse_buttons.just_pressed(MouseButton::Right) || edges.secondary_pressed;
    let primary_released = mouse_buttons.just_released(MouseButton::Left) || edges.primary_released;
    let secondary_released =
        mouse_buttons.just_released(MouseButton::Right) || edges.secondary_released;
    let shift = shift || edges.quick_move;
    let mouse_hotbar: Vec<_> = mouse_buttons
        .get_just_pressed()
        .filter_map(|button| {
            client_shell::physical_input::mouse_button_code(*button)
                .map(semantic_input::PhysicalControl::MouseButton)
        })
        .collect();
    // Resolve inventory pointer edges before clearing the buttons for gameplay.
    mouse_buttons.reset_all();
    let Some(PointerTarget {
        point,
        gui,
        mod_owned,
        hit,
    }) = observe_pointer(player_runtime, runtime, window, presentation).0
    else {
        return;
    };
    let screen = InventoryScreen::of_runtime(player_runtime, runtime);
    if mod_owned || gui.is_none() || presentation.engine_container_frame().is_none() {
        runtime.screen_state_mut().container_scroll_drag = None;
    }
    if mod_owned || screen == InventoryScreen::Book {
        runtime.screen_state_mut().container_close_armed = false;
    }
    // The screen's close button closes it on a release over the button it was pressed on.
    let on_close = hit == Some(InventoryCellHit::Widget(Widget::Close));
    if primary_pressed {
        runtime.screen_state_mut().container_scroll_drag = None;
        runtime.screen_state_mut().container_close_armed = on_close;
        // A mod's view hides the container, so its hidden controls stay silent too.
        if let Some(sound) = gui
            .filter(|_| !mod_owned)
            .and_then(|gui| presentation.engine_container_press_sound(gui))
        {
            client_ui::sound_requests::ui_control_sound(sound);
        }
    }
    if runtime.screen_state().container_close_armed {
        if primary_released {
            runtime.screen_state_mut().container_close_armed = false;
            if on_close {
                let _ = runtime.close_inventory(player_runtime);
                if let Some(focus) = focus.as_deref_mut() {
                    focus.authorize_screen_return();
                }
            }
        }
        return;
    }
    // A list under the bundle still scrolls too.
    update_hover(player_runtime, runtime, hit, notches);
    if primary_pressed || primary_released {
        // The book title, for example, is an edit box without a slot or button action.
        let book_field = !mod_owned
            && runtime
                .screen_state()
                .book
                .as_ref()
                .is_some_and(|book| book.editable)
            && gui.is_some_and(|gui| presentation.inventory_text_hit(gui));
        let on_field = book_field
            || matches!(
                hit,
                Some(
                    InventoryCellHit::CreativeSearch
                        | InventoryCellHit::Widget(Widget::AnvilName)
                        | InventoryCellHit::Widget(Widget::CartographyName)
                )
            );
        let at = [point.x(), point.y()];
        let state = runtime.screen_state_mut();
        if primary_pressed {
            state.press_text_field(on_field, at);
        }
        state.move_text_field_press(at);
        if primary_released {
            state.release_text_field(on_field);
        }
    } else {
        runtime
            .screen_state_mut()
            .move_text_field_press([point.x(), point.y()]);
    }
    let scrollbar_owned = if let (Some(gui), Some(frame), false) =
        (gui, presentation.engine_container_frame(), mod_owned)
    {
        scroll_container(
            runtime,
            frame,
            gui,
            notches,
            primary_pressed,
            primary_released,
        )
    } else {
        false
    };
    // A drag on a pack's doll turns it and, like a scrollbar's, touches no cell.
    let doll_owned = gui.is_some_and(|gui| {
        let starts = primary_pressed
            && !scrollbar_owned
            && !mod_owned
            && hit.is_none()
            && presentation.container_doll_at(gui);
        runtime
            .screen_state_mut()
            .drag_doll(gui[0], starts, primary_released)
    });
    let scrollbar_owned = scrollbar_owned || doll_owned;
    for key in presses {
        if key.usage().is_some_and(|code| {
            dispatch_bound_inventory_hotbar(
                menu,
                semantic_input::PhysicalControl::KeyboardUsage(code),
                player_runtime,
                runtime,
                hit,
            )
        }) {
            continue;
        }
        let drop = binding_keyboard_key(menu, BindingId::Drop, key);
        let _ = dispatch_inventory_key(player_runtime, runtime, hit, key, control, None, drop);
    }
    for control in mouse_hotbar {
        dispatch_bound_inventory_hotbar(menu, control, player_runtime, runtime, hit);
    }
    if !scrollbar_owned {
        let hit_stack = hit.and_then(|hit| {
            let ledger = runtime.inventory_ledger(player_runtime);
            match hit {
                InventoryCellHit::Player(slot) => ledger.displayed_stack(slot).cloned(),
                InventoryCellHit::Storage(slot) => ledger.storage_stack(slot).cloned(),
                InventoryCellHit::Craft(slot) => {
                    ledger.target_stack(InventoryTarget::Craft(slot)).cloned()
                }
                _ => None,
            }
        });
        let frame = crate::ui_runtime::inventory_drag::PointerFrame {
            primary_pressed,
            primary_released,
            secondary_pressed,
            secondary_released,
            shift,
            quick_move: edges.quick_move,
            holding: runtime
                .inventory_ledger(player_runtime)
                .cursor_stack()
                .is_some(),
            hit,
            hit_stack,
            now_millis,
        };
        let actions = runtime.screen_state_mut().pointer.step(frame);
        // A Shift-click on a creative-layout hotbar slot deletes its stack.
        let auto_destroy =
            shift && gui.is_some_and(|gui| presentation.inventory_auto_place_destroys(gui));
        for action in actions {
            let was_open = runtime.inventory_open();
            match action {
                crate::ui_runtime::inventory_drag::PointerAction::QuickMove(hit)
                    if auto_destroy =>
                {
                    let _ = runtime.destroy_on_auto_place(player_runtime, hit);
                }
                action => runtime.perform_pointer_action(player_runtime, action),
            }
            if was_open
                && !runtime.inventory_open()
                && let Some(focus) = focus.as_deref_mut()
            {
                focus.authorize_screen_return();
            }
        }
    }
    if !scrollbar_owned && hit.is_none() && !mod_owned {
        use ui_screens::containers::presses::HeldStackPress;
        // A held stack clicked off the screen's panels is dropped: all of it
        // on a primary click, one item on a secondary click. A primary click on
        // the item grid's empty background deletes it in creative; a quick move keeps it.
        let press = gui.and_then(|gui| presentation.inventory_held_stack_press(gui));
        match press {
            Some(HeldStackPress::Drop) if primary_pressed || secondary_pressed => {
                let amount = (!primary_pressed).then_some(1);
                let _ = runtime
                    .inventory_ledger_mut(player_runtime)
                    .begin_drop(DropSource::Cursor, amount);
            }
            Some(HeldStackPress::Destroy) if primary_pressed && !edges.quick_move => {
                let _ = runtime.destroy_held_on_item_grid(player_runtime);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;

/// Applies scrolling and reports whether a scrollbar owns this frame's pointer edges.
pub(super) fn scroll_container(
    runtime: &mut UiRuntime,
    frame: &ui_engine::frame::EngineFrame,
    gui: [f32; 2],
    notches: &[(f32, MouseScrollUnit)],
    primary_pressed: bool,
    primary_released: bool,
) -> bool {
    let point = [f64::from(gui[0]), f64::from(gui[1])];
    if primary_pressed {
        runtime.screen_state_mut().container_scroll_drag = None;
    }
    let drag = runtime.screen_state().container_scroll_drag.clone();
    if let Some((key, last)) = drag {
        let Some(view) = frame
            .hits
            .iter()
            .find(|view| view.key == key && view.enabled)
        else {
            runtime.screen_state_mut().container_scroll_drag = None;
            return true;
        };
        let Some(metrics) = frame.report.scrolls.get(&key) else {
            runtime.screen_state_mut().container_scroll_drag = None;
            return true;
        };
        // `apply_inventory_pointer` clears ButtonInput after routing the frame so a held
        // physical button cannot leak into gameplay. Once this state exists, the absence of a
        // release message is the held state for the scrollbar drag.
        let local = view.local(point);
        let axis = usize::from(!metrics.horizontal);
        let at = local[axis];
        let current = json_ui::ScrollMetrics {
            offset: runtime
                .screen_state()
                .container_scroll
                .get(&key)
                .copied()
                .unwrap_or(metrics.offset),
            ..metrics.clone()
        };
        let offset = current.thumb_drag_target(at - last);
        runtime
            .screen_state_mut()
            .container_scroll
            .insert(key, offset);
        runtime.screen_state_mut().container_scroll_drag =
            (!primary_released).then(|| (view.key.clone(), at));
        return true;
    }
    if primary_pressed && let Some(target) = json_ui::hit_test(&frame.hits, point) {
        for view in frame
            .hits
            .iter()
            .rev()
            .filter(|view| view.kind == json_ui::HitKind::ScrollView && view.enabled)
        {
            let Some(metrics) = frame.report.scrolls.get(&view.key) else {
                continue;
            };
            if metrics.bar_visible == Some(false) {
                continue;
            }
            let on_thumb = metrics.thumb_key.as_deref() == Some(target.key.as_str());
            let on_track = metrics.track_key.as_deref() == Some(target.key.as_str());
            if !on_thumb && !on_track {
                continue;
            }
            if on_track
                && (metrics.track_button.is_none() || target.pressed != metrics.track_button)
            {
                break;
            }
            runtime.screen_state_mut().pointer.reset();
            if on_thumb {
                let draggable = if metrics.horizontal {
                    matches!(
                        metrics.box_drag,
                        json_ui::Draggable::Horizontal | json_ui::Draggable::Both
                    )
                } else {
                    matches!(
                        metrics.box_drag,
                        json_ui::Draggable::Vertical | json_ui::Draggable::Both
                    )
                };
                if draggable && !primary_released {
                    let local = view.local(point);
                    let axis = usize::from(!metrics.horizontal);
                    runtime.screen_state_mut().container_scroll_drag =
                        Some((view.key.clone(), local[axis]));
                }
            } else {
                runtime.screen_state_mut().container_scroll.insert(
                    view.key.clone(),
                    metrics.offset_for_track(view.local(point)),
                );
            }
            return true;
        }
    }
    let Some(view) = json_ui::scroll_target(&frame.hits, &frame.report, point) else {
        return false;
    };
    let Some(metrics) = frame.report.scrolls.get(&view.key) else {
        return false;
    };
    let mut offset = runtime
        .screen_state()
        .container_scroll
        .get(&view.key)
        .copied()
        .unwrap_or(metrics.offset);
    for (notch, unit) in notches {
        let at = json_ui::ScrollMetrics {
            offset,
            ..metrics.clone()
        };
        offset = match unit {
            MouseScrollUnit::Line => at.offset_for_wheel(f64::from(*notch)),
            MouseScrollUnit::Pixel => {
                (offset - f64::from(*notch / frame.scale)).clamp(0.0, metrics.max_offset())
            }
        };
    }
    if !notches.is_empty() {
        runtime
            .screen_state_mut()
            .container_scroll
            .insert(view.key.clone(), offset);
    }
    false
}

/// Syncs `swings` to the movement `authority` before swinging for `tick`, so the later swing
/// producers' sync this frame keeps the swing rather than resetting it.
pub(super) fn swing_before_tick(
    swings: &mut client_interaction::melee::SwingTracker,
    authority: (SessionGeneration, PositionAuthorityGeneration),
    completed_tick: u64,
    effects: &client_interaction::movement::LocalMovementEffectTimeline,
    item_duration: Option<u32>,
    tick: u64,
) -> bool {
    swings.sync_ticks_for_item(authority, completed_tick, effects, item_duration);
    swings.try_swing_before_tick_for_item(
        tick,
        effects.mining_tick(tick, completed_tick).0,
        item_duration,
    )
}

#[cfg(test)]
mod drop_swing_tests {
    use client_interaction::{melee::SwingTracker, movement::LocalMovementEffectTimeline};
    use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

    fn authority(session: u64) -> (SessionGeneration, PositionAuthorityGeneration) {
        (
            SessionGeneration::new(session),
            PositionAuthorityGeneration::new(0),
        )
    }

    /// A drop swing under a new movement authority survives the block-use producer's sync.
    #[test]
    fn a_drop_swing_survives_the_next_sync_under_a_new_authority() {
        let effects = LocalMovementEffectTimeline::default();
        let mut swings = SwingTracker::default();
        swings.sync_ticks(authority(1), 4, &effects);

        assert!(super::swing_before_tick(
            &mut swings,
            authority(2),
            4,
            &effects,
            None,
            5
        ));
        swings.sync_ticks_for_item(authority(2), 4, &effects, None);

        assert!(swings.take_started().is_some());
    }

    /// A drop keeps the selected item's Bedrock swing duration and the default Java timing.
    #[test]
    fn a_drop_swing_keeps_the_selected_items_swing_duration() {
        const ITEM_DURATION: u32 = 19;
        let effects = LocalMovementEffectTimeline::default();
        let mut authored = SwingTracker::default();
        let mut default = SwingTracker::default();

        for (swings, duration) in [(&mut authored, Some(ITEM_DURATION)), (&mut default, None)] {
            assert!(super::swing_before_tick(
                swings,
                authority(1),
                4,
                &effects,
                duration,
                5,
            ));
        }

        assert_eq!(authored.take_started(), Some(ITEM_DURATION as i32));
        let authored = authored.published_progress(6);
        let default = default.published_progress(6);
        assert_eq!(authored.bedrock[1], 1.0 / ITEM_DURATION as f32);
        assert_eq!(authored.java, default.java);
    }
}

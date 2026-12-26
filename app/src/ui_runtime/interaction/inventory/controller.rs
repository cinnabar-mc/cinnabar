//! A controller's sticks and buttons over the open container, fed to it as pointer input.
use bevy::{
    input::gamepad::{Gamepad, GamepadButton},
    math::Vec2,
    prelude::{ButtonInput, DetectChangesMut, MouseButton, Query, ResMut},
    window::Window,
};
use client_shell::menu::{MenuRuntime, settings_options::control_bindings::gamepad_button};
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::ui_runtime::{
    UiRuntime,
    inventory_drag::PointerAction,
    presentation::{UiPresentationRuntime, inventory_pointer::InventoryScreen},
};
use json_ui::FocusDirection;
use semantic_input::{DEFAULT_GAMEPAD_DEADZONE, InputMode, radial_deadzone};
use ui_screens::container_actions::{InventoryCellHit, inventory_tab};

/// Pointer edges that reach the container beside this frame's mouse buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PointerEdges {
    pub(crate) primary_pressed: bool,
    pub(crate) primary_released: bool,
    pub(crate) secondary_pressed: bool,
    pub(crate) secondary_released: bool,
    /// Whether the primary press moves its stack to the other section, as a Shift-click does.
    pub(crate) quick_move: bool,
}

/// What every connected controller asks of the container this frame.
#[derive(Default)]
struct PadInput {
    /// The left stick past its deadzone, up positive.
    steer: [f32; 2],
    /// The right stick's vertical deflection past its deadzone, up positive.
    scroll: f32,
    step: Option<FocusDirection>,
    take_all: Edge,
    take_half: Edge,
    quick_move: bool,
    /// Steps to the previous (`false`) or next (`true`) tab.
    tab: Option<bool>,
}

#[derive(Clone, Copy, Default)]
struct Edge {
    pressed: bool,
    released: bool,
    held: bool,
}

impl PadInput {
    fn read(pads: &Query<&Gamepad>, menu: Option<&MenuRuntime>) -> Self {
        let pressed = |button| pads.iter().any(|pad| pad.just_pressed(button));
        let edge = |button| {
            let button = swapped(menu, button);
            Edge {
                pressed: pressed(button),
                released: pads.iter().any(|pad| pad.just_released(button)),
                held: pads.iter().any(|pad| pad.pressed(button)),
            }
        };
        let stick = |read: fn(&Gamepad) -> Vec2| {
            let furthest = pads
                .iter()
                .map(read)
                .max_by(|a, b| a.length_squared().total_cmp(&b.length_squared()))
                .unwrap_or_default();
            radial_deadzone(furthest.to_array(), DEFAULT_GAMEPAD_DEADZONE)
        };
        Self {
            steer: stick(Gamepad::left_stick),
            scroll: stick(Gamepad::right_stick)[1],
            step: [
                (GamepadButton::DPadUp, FocusDirection::Up),
                (GamepadButton::DPadDown, FocusDirection::Down),
                (GamepadButton::DPadLeft, FocusDirection::Left),
                (GamepadButton::DPadRight, FocusDirection::Right),
            ]
            .into_iter()
            .find_map(|(button, direction)| pressed(button).then_some(direction)),
            take_all: edge(GamepadButton::South),
            take_half: edge(GamepadButton::West),
            quick_move: pressed(swapped(menu, GamepadButton::North)),
            tab: [
                (GamepadButton::LeftTrigger, false),
                (GamepadButton::RightTrigger, true),
            ]
            .into_iter()
            .find_map(|(button, forward)| pressed(button).then_some(forward)),
        }
    }

    /// Whether the player aims or acts at the cursor, which takes it from the mouse.
    fn points(&self) -> bool {
        self.steer != [0.0; 2]
            || self.scroll != 0.0
            || self.step.is_some()
            || self.take_all.pressed
            || self.take_half.pressed
            || self.quick_move
    }

    /// Whether a button that begins drags is down, or was let go this frame.
    fn holds(&self) -> bool {
        [self.take_all, self.take_half]
            .iter()
            .any(|edge| edge.held || edge.released)
    }

    /// Only what ends an earlier press, for a frame whose new input belongs elsewhere.
    fn releases(self) -> Self {
        let release = |edge: Edge| Edge {
            released: edge.released,
            ..Default::default()
        };
        Self {
            take_all: release(self.take_all),
            take_half: release(self.take_half),
            ..Default::default()
        }
    }
}

/// The physical button that acts as `button` under the A/B and X/Y swap settings.
fn swapped(menu: Option<&MenuRuntime>, button: GamepadButton) -> GamepadButton {
    menu.map_or(button, |menu| {
        gamepad_button(&menu.settings_snapshot().0, button)
    })
}

/// Moves the open container's cursor, scrolls its lists and steps its tabs with the controllers.
/// Returns the presses to apply where the cursor now points.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_container(
    pads: &Query<&Gamepad>,
    window: &Window,
    presentation: &UiPresentationRuntime,
    menu: Option<&MenuRuntime>,
    mouse: &ButtonInput<MouseButton>,
    player: &mut ResMut<client_state::PlayerRuntime>,
    runtime: &mut ResMut<UiRuntimeResource>,
    seconds: f32,
) -> PointerEdges {
    let physical_size = [window.physical_width(), window.physical_height()];
    let dpi_scale = window.scale_factor();
    let mods = presentation.mod_ui();
    let screen = presentation
        .inventory_gui_size(physical_size, dpi_scale)
        .filter(|_| !mods.mod_view_shown());
    let Some(screen) = screen else {
        if runtime.screen_state().controller.position().is_some() {
            let state = runtime.screen_state_mut();
            state.end_gestures();
            state.controller.release();
        }
        return PointerEdges::default();
    };
    let mut input = PadInput::read(pads, menu);
    let start = runtime
        .inventory_pointer_gui()
        .unwrap_or(screen.map(|side| side / 2.0));
    let opened_by_controller = runtime.input_mode() == InputMode::GamePad;
    let frame = presentation.engine_container_frame();
    // Mouse sampling and stick history alone don't affect the published frame.
    let state = runtime.bypass_change_detection().screen_state_mut();
    let before = state.controller.position();
    let controller_had_screen = before.is_some();
    let held = state.holds_gesture();
    let first_frame = state
        .controller
        .observe_mouse(window.cursor_position().map(|at| at.to_array()));
    let resting = input.steer == [0.0; 2] && input.scroll == 0.0;
    if !state.controller.sticks_available(resting) {
        input.steer = [0.0; 2];
        input.scroll = 0.0;
    }
    let clicked = mouse.get_just_pressed().next().is_some();
    if clicked {
        state.controller.yield_to_mouse();
        input = input.releases();
    }
    // The mouse does not carry on what a held button began elsewhere.
    if controller_had_screen && state.controller.position().is_none() {
        state.end_gestures();
    }
    if input.points() || (first_frame && opened_by_controller && !clicked) {
        state.controller.take(start);
    }
    // Nor does the controller carry on what the mouse began, or what a pad that has since
    // disconnected did: its release never arrives.
    if state.controller.position().is_some()
        && !(controller_had_screen && input.holds())
        && state.holds_gesture()
    {
        state.end_gestures();
    }
    let steered = state.controller.steer(frame, screen, input.steer, seconds);
    let stepped = frame
        .zip(input.step)
        .and_then(|(frame, direction)| state.controller.step(frame, direction));
    // The cursor now points at where the scrolled list will be, not at what is still drawn.
    let revealed = steered.is_some() || stepped.is_some();
    if revealed {
        input = PadInput {
            tab: input.tab,
            ..input.releases()
        };
    }
    state
        .container_scroll
        .extend(steered.into_iter().chain(stepped));
    let scrolled = frame.and_then(|frame| {
        state
            .controller
            .scroll(frame, &state.container_scroll, input.scroll, seconds)
    });
    let moved_list = revealed || scrolled.is_some();
    state.container_scroll.extend(scrolled);
    let at = state.controller.position();
    if at != before || moved_list || state.holds_gesture() != held {
        runtime.set_changed();
    }
    if at.is_none() {
        // The mouse has the screen, and a button let go late must not end the mouse's own drag.
        input = PadInput {
            tab: input.tab,
            ..Default::default()
        };
    }
    // The drawn cells are still the last tab's, so a press beside the bumper is dropped.
    if let Some(forward) = input.tab
        && step_tab(player, runtime, presentation, forward)
    {
        input = input.releases();
    }

    let screen = InventoryScreen::of_runtime(player, runtime);
    let hit = at.and_then(|gui| presentation.engine_container_hit(gui));
    // X and Y act on stacks only, so they never press a button or tab under the cursor.
    let on_control = screen == InventoryScreen::Book || hit.is_some_and(|hit| !hit.is_item_cell());
    // Y over a cell would delete a held stack on the creative catalog, or move the cell's own.
    let holding_over_cell =
        hit.is_some() && runtime.inventory_ledger(player).cursor_stack().is_some();
    let quick_move = input.quick_move && !on_control && !holding_over_cell && !input.take_all.held;
    PointerEdges {
        primary_pressed: input.take_all.pressed || quick_move,
        primary_released: input.take_all.released || quick_move,
        secondary_pressed: input.take_half.pressed && !on_control,
        secondary_released: input.take_half.released,
        quick_move,
    }
}

/// Opens the item tab beside the open one, wrapping past either end. Screens without item tabs
/// ignore it. Whether a tab was opened.
fn step_tab(
    player: &mut player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: &UiPresentationRuntime,
    forward: bool,
) -> bool {
    let open = runtime.creative_tab(player);
    let Some(tab) = tab_beside(presentation.engine_container_tabs(), open, forward) else {
        return false;
    };
    runtime.perform_pointer_action(
        player,
        PointerAction::Click(InventoryCellHit::CreativeTab(tab)),
    );
    true
}

/// The tab before or after `open` among the `shown` ones, in the order the screen lays them out.
fn tab_beside(shown: impl Iterator<Item = u8>, open: u8, forward: bool) -> Option<u8> {
    let place = |tab: u8| inventory_tab(tab).map(|tab| tab.index());
    let mut tabs: Vec<u8> = shown.filter(|tab| *tab != open).collect();
    if tabs.is_empty() {
        return None;
    }
    tabs.push(open);
    tabs.sort_unstable_by_key(|tab| place(*tab));
    tabs.dedup();
    let at = tabs.iter().position(|tab| *tab == open)?;
    let step = if forward { 1 } else { tabs.len() - 1 };
    Some(tabs[(at + step) % tabs.len()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui_screens::container_actions::SEARCH_TAB;

    const CONSTRUCTION: u8 = 0;
    const NATURE: u8 = 1;
    const EQUIPMENT: u8 = 2;
    const ITEMS: u8 = 3;
    const ALL: [u8; 5] = [CONSTRUCTION, NATURE, EQUIPMENT, ITEMS, SEARCH_TAB];

    #[test]
    fn bumpers_walk_the_tabs_in_screen_order_and_wrap() {
        let mut open = CONSTRUCTION;
        for next in [EQUIPMENT, ITEMS, NATURE, SEARCH_TAB, CONSTRUCTION] {
            assert_eq!(tab_beside(ALL.into_iter(), open, true), Some(next));
            assert_eq!(tab_beside(ALL.into_iter(), next, false), Some(open));
            open = next;
        }
    }

    #[test]
    fn bumpers_skip_hidden_tabs_and_need_a_second_tab() {
        let shown = [CONSTRUCTION, NATURE];
        assert_eq!(
            tab_beside(shown.into_iter(), CONSTRUCTION, true),
            Some(NATURE)
        );
        assert_eq!(tab_beside([].into_iter(), CONSTRUCTION, true), None);
    }
}

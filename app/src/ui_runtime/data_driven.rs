//! Input for the showing data-driven form and the host state its requests read; the form's state
//! lives in client-ui.

use bevy::{
    ecs::message::{MessageCursor, Messages},
    input::{
        ButtonState,
        mouse::{AccumulatedMouseMotion, MouseScrollUnit, MouseWheel},
        touch::TouchPhase,
    },
    math::Vec2,
    prelude::{
        ButtonInput, KeyCode, Local, MessageReader, MouseButton, Res, ResMut, Single, Window, With,
    },
    window::{CursorOptions, PrimaryWindow, WindowEvent},
};
use client_shell::{
    menu::{
        MenuRuntime,
        settings_options::control_bindings::{menu_cancel_key, menu_cancel_mouse},
    },
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_ui::ui_runtime::{
    data_driven::DataDrivenAction,
    presentation::forms::scene_policy::MenuScene,
    scene_stack::{Scene, SceneHost},
};
use oreui::data_driven_screen::{FormHit, FormItem};
use protocol::ddui::DataDrivenScreenCloseReason;

use crate::ui_runtime::input_owner::InputOwner;
use crate::ui_runtime::interaction::input_capture::{
    restore_gameplay_input_after_chat, suppress_gameplay_input_for_chat,
};
use crate::ui_runtime::touch_pointer::{PointerEdge, UiTouchStep};

/// Publishes the host's menu screens, which screen requests arriving from UI events check for a
/// showing menu, and frees the input a form held through the frame it closed in.
pub(crate) fn publish_host_screens(
    menu: Option<Res<MenuRuntime>>,
    mut runtime: ResMut<UiRuntimeResource>,
) {
    // A form closed last frame held that frame's input; this frame's input is free again.
    if runtime.data_driven_ui().owns_input() && runtime.data_driven_ui().active().is_none() {
        runtime.release_closed_data_driven_input();
    }
    let host = SceneHost::of(menu.as_deref().map(|menu| menu as &dyn MenuScene), &runtime);
    if runtime.observed_host_screens() != host {
        runtime.observe_host_screens(host);
    }
}

/// Logical px a wheel line scrolls the form's column.
const WHEEL_LINE: f32 = 40.0;

/// The pointer press in progress, the form instance it belongs to, and whether a form owned
/// input last frame.
#[derive(Default)]
pub(crate) struct FormGesture {
    held: Option<FormHit>,
    /// The finger on the form, tracked apart from the mouse.
    touch: Option<FormTouch>,
    instance: Option<u64>,
    owned_last_frame: bool,
    /// Where the cursor ended last frame, which this frame's ordered moves start from.
    cursor: Option<ui::UiPoint>,
}

/// A finger on the form: a tap until it travels, then a scroll unless it holds a slider.
struct FormTouch {
    held: Option<FormHit>,
    start: ui::UiPoint,
    last: ui::UiPoint,
    dragged: bool,
}

impl FormGesture {
    /// Forgets the press in progress, so its release acts on nothing.
    fn drop_press(&mut self) {
        self.held = None;
        self.touch = None;
    }

    /// Follows the showing form instance: a press made on another form is dropped, so its release
    /// cannot act on the replacement.
    fn follow(&mut self, instance: Option<u64>) {
        if self.instance != instance {
            self.drop_press();
            self.instance = instance;
        }
    }
}

/// Routes pointer, wheel and keyboard input to the showing data-driven form, and frees the
/// cursor while it shows.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_data_driven_input(
    player_runtime: Res<client_state::PlayerRuntime>,
    window: Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
    #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))] isolation: Option<
        Res<crate::developer_control::cursor_isolation::Isolation>,
    >,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    window_events: Option<Res<Messages<WindowEvent>>>,
    mut event_cursor: Local<MessageCursor<WindowEvent>>,
    menu: Option<Res<MenuRuntime>>,
    mut presentation: ResMut<UiPresentationResource>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut gesture: Local<FormGesture>,
    (consent, owner, touch_step): (
        Option<Res<client_state::ConsentInput>>,
        InputOwner,
        Option<Res<UiTouchStep>>,
    ),
) {
    let (window, mut cursor) = window.into_inner();
    let input_available = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    let owns_input = runtime.data_driven_ui().owns_input();
    // Keys and left-button edges in arrival order, so text typed after a click reaches the
    // field that click focused.
    let mut inputs: Vec<FormInput> = window_events
        .as_deref()
        .map(|events| {
            if !owns_input {
                // Advance past gameplay events without copying text or translating pointer moves.
                event_cursor.clear(events);
                return Vec::new();
            }
            event_cursor
                .read_with_id(events)
                .filter_map(|(event, _id)| {
                    #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
                    if driven.is_some()
                        && matches!(event, WindowEvent::CursorMoved(_))
                        && !isolation
                            .as_ref()
                            .is_some_and(|state| state.is_virtual_move(_id.id))
                    {
                        return None;
                    }
                    FormInput::of(event, window.scale_factor())
                })
                .collect()
        })
        .unwrap_or_default();
    if consent.is_some_and(|consent| consent.0) {
        // A consent or experience modal owns this frame; its events were read above and are
        // dropped, so the form never replays them. Their cursor moves are lost with them, so the
        // next edges start from the window's cursor.
        wheel.clear();
        gesture.drop_press();
        gesture.cursor = None;
        return;
    }
    // An idle form has no hit targets. Closing and pack-loading frames still settle the cursor.
    if !owns_input && !gesture.owned_last_frame && !runtime.resource_pack_loading() {
        wheel.clear();
        *gesture = FormGesture::default();
        return;
    }
    let frame = owner.frame(&runtime, &player_runtime, menu.as_deref());
    if frame.top() == Scene::ResourcePackLoading {
        wheel.clear();
        gesture.drop_press();
        gesture.cursor = None;
        gesture.owned_last_frame = false;
        presentation.set_data_driven_pointer(None, None);
        return;
    }
    let covered = frame.covers(Scene::DataDriven) && !matches!(frame.top(), Scene::Menu(_));
    if covered || !owns_input {
        wheel.clear();
        if gesture.owned_last_frame {
            presentation.set_data_driven_pointer(None, None);
            if !runtime.ui_focused(&player_runtime) && input_available {
                restore_gameplay_input_after_chat(&mut cursor, &mut keys, &mut mouse, &mut motion);
            }
        }
        *gesture = FormGesture::default();
        return;
    }
    if menu.as_ref().is_some_and(|menu| menu.is_visible()) {
        // The client was busy: a menu opened over the world as the form arrived.
        runtime.close_data_driven_screen(DataDrivenScreenCloseReason::UserBusy);
        wheel.clear();
        *gesture = FormGesture::default();
        return;
    }
    gesture.owned_last_frame = true;
    let instance = runtime
        .data_driven_ui()
        .active()
        .map(|active| active.instance);
    gesture.follow(instance);
    // Targets and slider tracks from a frame that painted another form instance are stale.
    let painted = presentation.data_driven_painted_form() == instance;
    if !input_available || !frame.reads(|scene| scene == Scene::DataDriven) {
        wheel.clear();
        gesture.drop_press();
        // Moves made meanwhile were not followed; the next edges start from the window's cursor.
        gesture.cursor = None;
        suppress_gameplay_input_for_chat(
            &player_runtime,
            &runtime,
            &mut cursor,
            &mut keys,
            &mut mouse,
            &mut motion,
        );
        return;
    }
    let form = runtime.data_driven_form();
    let pointer = window
        .cursor_position()
        .and_then(|point| ui::UiPoint::new(point.x, point.y).ok());

    for event in wheel.read() {
        let lines = match event.unit {
            MouseScrollUnit::Line => event.y * WHEEL_LINE,
            MouseScrollUnit::Pixel => event.y,
        };
        presentation.scroll_data_driven(pointer, -lines);
    }

    if menu_cancel_mouse(menu.as_deref(), &mouse).is_some() {
        runtime.data_driven_action(DataDrivenAction::Dismiss);
    }
    // A lifted finger acts at its place among the keys; one delivered late came before them all.
    if let Some(step) = touch_step.and_then(|step| step.0) {
        let lifted = inputs
            .iter()
            .position(|input| matches!(input, FormInput::TouchEnded));
        inputs.insert(lifted.unwrap_or(0), FormInput::Touch(step));
    }
    // Each button edge hits where the cursor was when it arrived.
    let mut at = gesture.cursor.or(pointer);
    gesture.cursor = pointer;
    for input in inputs {
        if runtime.data_driven_ui().active().is_none() {
            break;
        }
        match input {
            FormInput::Cursor(point) => at = Some(point),
            FormInput::TouchEnded => {}
            FormInput::Touch(step) => drive_touch(
                &mut gesture.touch,
                step,
                &mut runtime,
                &mut presentation,
                form.as_ref().filter(|_| painted),
            ),
            FormInput::Key(key_code, text, repeat) => {
                let cancel = menu_cancel_key(menu.as_deref(), key_code);
                type_key(&mut runtime, key_code, text.as_deref(), repeat, cancel);
            }
            FormInput::Pointer(down) => {
                let hit = at
                    .filter(|_| painted)
                    .and_then(|point| presentation.hit_test_data_driven(point));
                if down {
                    gesture.held = hit;
                    if hit.is_some_and(|hit| clicks(form.as_ref(), hit)) {
                        client_ui::sound_requests::ui_click();
                    }
                    press(&mut runtime, &presentation, form.as_ref(), hit, at);
                } else {
                    // A held slider takes the release position before the drag ends.
                    if let Some(FormHit::Item(key)) = gesture.held
                        && painted
                        && is_slider(form.as_ref(), key)
                    {
                        slide(&mut runtime, &presentation, key, at);
                    }
                    if let (Some(held), Some(released)) = (gesture.held, hit)
                        && held == released
                    {
                        release(&mut runtime, form.as_ref(), held);
                    }
                    gesture.held = None;
                }
            }
        }
    }
    if runtime.data_driven_ui().active().is_none() {
        // The player closed the form: the cursor may return to the game once the form's input
        // is released next frame, and the closing input must not act anywhere else this frame.
        if let Some(focus) = focus.as_deref_mut() {
            focus.authorize_screen_return();
        }
        *gesture = FormGesture {
            owned_last_frame: true,
            ..FormGesture::default()
        };
        presentation.set_data_driven_pointer(None, None);
        keys.reset_all();
        mouse.reset_all();
        return;
    }
    // A held slider follows the pointer along its track.
    if let Some(FormHit::Item(item)) = gesture.held
        && painted
        && is_slider(form.as_ref(), item)
    {
        slide(&mut runtime, &presentation, item, pointer);
    }
    let touched = gesture.touch.as_ref().and_then(|touch| touch.held);
    presentation.set_data_driven_pointer(pointer, gesture.held.or(touched));
    suppress_gameplay_input_for_chat(
        &player_runtime,
        &runtime,
        &mut cursor,
        &mut keys,
        &mut mouse,
        &mut motion,
    );
}

/// Applies one step of the finger on the painted `form`: a slider moves with it, a completed tap
/// acts on the control both its ends hit, and any other drag scrolls what it started on.
fn drive_touch(
    active: &mut Option<FormTouch>,
    (position, edge): (Option<Vec2>, Option<PointerEdge>),
    runtime: &mut client_ui::ui_runtime::UiRuntime,
    presentation: &mut client_ui::ui_runtime::presentation::UiPresentationRuntime,
    form: Option<&oreui::data_driven_screen::DataDrivenForm>,
) {
    let Some(point) = position.and_then(|at| ui::UiPoint::new(at.x, at.y).ok()) else {
        *active = None;
        return;
    };
    let hit = form.and_then(|_| presentation.hit_test_data_driven(point));
    if edge == Some(PointerEdge::Press) {
        *active = Some(FormTouch {
            held: hit,
            start: point,
            last: point,
            dragged: false,
        });
    }
    let Some(touch) = active else {
        return;
    };
    if let Some(FormHit::Item(key)) = touch.held
        && is_slider(form, key)
    {
        slide(runtime, presentation, key, Some(point));
    } else {
        let travel = (point.x() - touch.start.x()).hypot(point.y() - touch.start.y());
        touch.dragged |= travel > ui::TOUCH_DRAG_DISTANCE;
        if touch.dragged {
            touch.held = None;
            presentation.scroll_data_driven(Some(touch.start), touch.last.y() - point.y());
            touch.last = point;
        } else if edge == Some(PointerEdge::Release) && touch.held == hit {
            if hit.is_some_and(|hit| clicks(form, hit)) {
                client_ui::sound_requests::ui_click();
            }
            press(runtime, presentation, form, hit, Some(point));
            if let Some(hit) = hit {
                release(runtime, form, hit);
            }
        }
    }
    if edge == Some(PointerEdge::Release) {
        *active = None;
    }
}

/// One input the form reads in arrival order.
enum FormInput {
    /// A key press, the text it typed, and whether it is an OS repeat of a held key.
    Key(KeyCode, Option<String>, bool),
    /// A left-button edge; `true` when pressed.
    Pointer(bool),
    /// The cursor moved here, in window-logical px.
    Cursor(ui::UiPoint),
    /// A finger lifted here in the order; its effect arrives as a [`Self::Touch`] step.
    TouchEnded,
    /// The emulated pointer's step this frame.
    Touch((Option<Vec2>, Option<PointerEdge>)),
}

impl FormInput {
    fn of(event: &WindowEvent, scale: f32) -> Option<Self> {
        match event {
            WindowEvent::KeyboardInput(input) if input.state == ButtonState::Pressed => {
                Some(Self::Key(
                    crate::ui_runtime::interaction::chat_modifiers::text_key(input),
                    input.text.as_ref().map(|text| text.to_string()),
                    input.repeat,
                ))
            }
            WindowEvent::MouseButtonInput(input) if input.button == MouseButton::Left => {
                Some(Self::Pointer(input.state == ButtonState::Pressed))
            }
            WindowEvent::TouchInput(touch) if touch.phase == TouchPhase::Ended => {
                Some(Self::TouchEnded)
            }
            WindowEvent::CursorMoved(moved) => {
                let position = (moved.physical_position / f64::from(scale)).as_vec2();
                ui::UiPoint::new(position.x, position.y)
                    .ok()
                    .map(Self::Cursor)
            }
            _ => None,
        }
    }
}

/// One key press: Escape and Enter end text entry, Escape closes an open option list or else
/// dismisses the form, and the focused text field takes typed text and Backspace. A Menu Cancel
/// key (`cancel`) acts as Escape unless a text field is taking typed keys. A held Escape or Enter
/// acts once; its repeats are ignored, while typing and Backspace repeat.
fn type_key(
    runtime: &mut client_ui::ui_runtime::UiRuntime,
    key_code: KeyCode,
    text: Option<&str>,
    repeat: bool,
    cancel: bool,
) {
    let focused = runtime.data_driven_focus_items();
    let editing = focused.editing.is_some();
    let key_code = if cancel && !editing {
        KeyCode::Escape
    } else {
        key_code
    };
    if repeat
        && matches!(
            key_code,
            KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter
        )
    {
        return;
    }
    match key_code {
        KeyCode::Escape | KeyCode::Enter | KeyCode::NumpadEnter if editing => {
            runtime.data_driven_action(DataDrivenAction::Blur);
        }
        KeyCode::Escape if focused.open_dropdown.is_some() => {
            runtime.data_driven_action(DataDrivenAction::Blur);
        }
        KeyCode::Escape => runtime.data_driven_action(DataDrivenAction::Dismiss),
        KeyCode::Backspace if editing => runtime.data_driven_action(DataDrivenAction::Backspace),
        _ if editing => {
            let typed: String = text
                .unwrap_or_default()
                .chars()
                .filter(|character| !character.is_control())
                .collect();
            if !typed.is_empty() {
                runtime.data_driven_action(DataDrivenAction::Type(typed));
            }
        }
        _ => {}
    }
}

/// A press focuses a text field, opens or closes a dropdown or moves a slider; buttons and
/// toggles act on release. A press elsewhere ends text entry and closes an open option list.
fn press(
    runtime: &mut client_ui::ui_runtime::UiRuntime,
    presentation: &client_ui::ui_runtime::presentation::UiPresentationRuntime,
    form: Option<&oreui::data_driven_screen::DataDrivenForm>,
    hit: Option<FormHit>,
    pointer: Option<ui::UiPoint>,
) {
    match (hit, hit.and_then(|hit| item_of(form, hit))) {
        (Some(FormHit::Option(_)), _) => {}
        (
            Some(FormHit::Item(item)),
            Some(FormItem::TextField { .. } | FormItem::Dropdown { .. }),
        ) => {
            runtime.data_driven_action(DataDrivenAction::Activate(item));
        }
        (Some(FormHit::Item(item)), Some(FormItem::Slider { .. })) => {
            slide(runtime, presentation, item, pointer);
        }
        _ => runtime.data_driven_action(DataDrivenAction::Blur),
    }
}

/// Whether pressing `hit` plays the OreUI theme's click; sliders and text fields have none.
fn clicks(form: Option<&oreui::data_driven_screen::DataDrivenForm>, hit: FormHit) -> bool {
    !matches!(
        item_of(form, hit),
        Some(FormItem::Slider { .. } | FormItem::TextField { .. })
    )
}

fn release(
    runtime: &mut client_ui::ui_runtime::UiRuntime,
    form: Option<&oreui::data_driven_screen::DataDrivenForm>,
    hit: FormHit,
) {
    match (hit, item_of(form, hit)) {
        (FormHit::Close, _) => runtime.data_driven_action(DataDrivenAction::Close),
        (FormHit::Option(choice), _) => {
            runtime.data_driven_action(DataDrivenAction::Choose(choice))
        }
        (FormHit::Item(item), Some(FormItem::Button { .. } | FormItem::Toggle { .. })) => {
            runtime.data_driven_action(DataDrivenAction::Activate(item));
        }
        _ => {}
    }
}

fn item_of(
    form: Option<&oreui::data_driven_screen::DataDrivenForm>,
    hit: FormHit,
) -> Option<&FormItem> {
    let FormHit::Item(key) = hit else {
        return None;
    };
    form?
        .items
        .iter()
        .find(|entry| entry.key == key)
        .map(|entry| &entry.item)
}

fn is_slider(form: Option<&oreui::data_driven_screen::DataDrivenForm>, item: usize) -> bool {
    matches!(
        item_of(form, FormHit::Item(item)),
        Some(FormItem::Slider { .. })
    )
}

/// Moves the slider with `key` to where the pointer lies along its thumb's travel.
fn slide(
    runtime: &mut client_ui::ui_runtime::UiRuntime,
    presentation: &client_ui::ui_runtime::presentation::UiPresentationRuntime,
    key: usize,
    pointer: Option<ui::UiPoint>,
) {
    if let Some(fraction) =
        pointer.and_then(|pointer| presentation.data_driven_slider_fraction(key, pointer.x()))
    {
        runtime.data_driven_action(DataDrivenAction::Slide(key, fraction));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ordered moves use physical pixels even when the form uses logical pixels.
    #[test]
    fn cursor_events_follow_the_window_scale() {
        let event = WindowEvent::CursorMoved(bevy::window::RawCursorMoved {
            window: bevy::prelude::Entity::PLACEHOLDER,
            physical_position: bevy::math::DVec2::new(60.0, 30.0),
        });
        let Some(FormInput::Cursor(point)) = FormInput::of(&event, 1.5) else {
            panic!("expected cursor move");
        };
        assert_eq!((point.x(), point.y()), (40.0, 20.0));
    }

    /// UIKit supplies Return as text without a physical key.
    #[test]
    fn software_return_reads_as_enter() {
        use bevy::input::keyboard::{Key, KeyboardInput, NativeKeyCode};
        for text in ["\n", "\r"] {
            let event = WindowEvent::KeyboardInput(KeyboardInput {
                key_code: KeyCode::Unidentified(NativeKeyCode::Unidentified),
                logical_key: Key::Character(text.into()),
                state: ButtonState::Pressed,
                text: Some(text.into()),
                repeat: false,
                window: bevy::prelude::Entity::PLACEHOLDER,
            });
            assert!(matches!(
                FormInput::of(&event, 1.0),
                Some(FormInput::Key(KeyCode::Enter, _, false))
            ));
        }
    }

    #[test]
    fn a_held_escape_leaves_the_form_after_ending_text_entry() {
        use client_ui::ui_runtime::{SequencedUiEvent, UiRuntime};
        use protocol::{ddui::ScriptedScreen, test_support::ddui};
        let mut runtime = UiRuntime::new(1);
        let mut player = player_state::PlayerState::new(1);
        let events = ddui::show_events(
            ScriptedScreen::CustomForm,
            4,
            7,
            ddui::custom_form_property(),
        );
        for (sequence, event) in (1..).zip(events) {
            runtime
                .apply(
                    &mut player,
                    SequencedUiEvent {
                        session_id: 1,
                        fifo_sequence: sequence,
                        local_millis: sequence * 10,
                        server_tick: None,
                        event,
                    },
                )
                .unwrap();
        }
        // Layout entry 6 is the fixture's text field.
        runtime.data_driven_action(DataDrivenAction::Activate(6));
        // A key bound to Menu Cancel types while the text field owns typed keys.
        type_key(&mut runtime, KeyCode::KeyX, Some("x"), false, true);
        assert!(runtime.data_driven_focus_items().editing.is_some());
        type_key(&mut runtime, KeyCode::Escape, None, false, false);
        assert_eq!(runtime.data_driven_focus_items().editing, None);
        type_key(&mut runtime, KeyCode::Escape, None, true, false);
        assert!(runtime.data_driven_ui().active().is_some());
        type_key(&mut runtime, KeyCode::Escape, None, false, false);
        assert!(runtime.data_driven_ui().active().is_none());
        // The closing frame keeps its input from the screens that update after the form.
        assert!(runtime.data_driven_ui().owns_input());
        runtime.release_closed_data_driven_input();
        assert!(!runtime.data_driven_ui().owns_input());
    }

    #[test]
    fn a_press_does_not_carry_over_to_a_replacement_form() {
        let mut gesture = FormGesture::default();
        gesture.follow(Some(4));
        gesture.held = Some(FormHit::Item(9));
        gesture.follow(Some(4));
        assert_eq!(gesture.held, Some(FormHit::Item(9)));
        gesture.follow(Some(5));
        assert_eq!(gesture.held, None);
    }
}

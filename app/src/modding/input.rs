//! Routes granted personal controls before the ordinary gameplay sample.

mod field;
mod physical;
mod scroll;
use field::PanelSample;

use super::{MenuRuntime, ModRuntime};
use crate::semantic_controls::{POINTER_BUTTONS, pointer_button};
use bevy::{
    ecs::{message::MessageCursor, system::SystemParam},
    input::{
        ButtonState,
        keyboard::KeyboardInput,
        mouse::{
            AccumulatedMouseMotion, AccumulatedMouseScroll, MouseButtonInput, MouseScrollUnit,
            MouseWheel,
        },
    },
    prelude::*,
    window::{CursorOptions, Ime, PrimaryWindow, WindowEvent},
};
use client_shell::physical_input::set_cursor_capture;
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource, update};
#[cfg(test)]
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};

/// The panel whose declared control received a new press in this frame's input.
#[derive(Default, Resource)]
pub(super) struct FreshPress(pub(super) Option<mod_ui::PanelUiOwner>);

/// A press in one session never counts in the next.
impl session_scope::SessionScoped for FreshPress {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// Physical messages and shared services routed while a personal panel owns input.
#[derive(SystemParam)]
pub(super) struct PanelInput<'w> {
    keyboard_events: Option<Res<'w, Messages<KeyboardInput>>>,
    ime_events: Option<Res<'w, Messages<Ime>>>,
    ordered_events: Option<Res<'w, Messages<WindowEvent>>>,
    clipboard: Option<ResMut<'w, client_shell::menu::MenuClipboard>>,
    mouse_events: Option<Res<'w, Messages<MouseButtonInput>>>,
    scroll: Option<ResMut<'w, AccumulatedMouseScroll>>,
    wheel_events: Option<Res<'w, Messages<MouseWheel>>>,
    reserved: Option<ResMut<'w, super::ReservedControls>>,
    fresh_press: Option<ResMut<'w, FreshPress>>,
    #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
    isolation: Option<Res<'w, crate::developer_control::cursor_isolation::Isolation>>,
}

const TEXT_INPUT: &str = "TextInput";

#[derive(Default)]
pub(super) struct PhysicalControls {
    keys: MessageCursor<KeyboardInput>,
    mouse: MessageCursor<MouseButtonInput>,
    wheel: MessageCursor<MouseWheel>,
    ime: MessageCursor<Ime>,
    ordered: MessageCursor<WindowEvent>,
    pointer: MessageCursor<WindowEvent>,
    /// Where the cursor ended last frame, which this frame's ordered moves start from.
    cursor: Option<Vec2>,
    /// An outside release ends a drag here, even if the cursor left in an earlier frame.
    last_inside: Option<Vec2>,
    ime_owned: bool,
    left_held: bool,
    held_keys: Vec<String>,
    /// Whether `held_keys` was seeded from physical input since the mod attached or refocused.
    held_seeded: bool,
    restore_capture: bool,
    panel_owned: bool,
    /// A packet panel accepted this primary gesture; interruption requires a fresh press.
    panel_pointer_active: bool,
}

/// Applies native editor shortcuts without forwarding command letters or touching unfocused fields.
fn native_editor_shortcut(
    ui: &mut mod_ui::ModUi,
    clipboard: Option<&mut client_shell::menu::MenuClipboard>,
    key: &str,
) -> bool {
    if key == "KeyA" {
        ui.mod_panel_key("SelectAll", None);
        return true;
    }
    if !matches!(key, "KeyC" | "KeyX" | "KeyV") {
        return false;
    }
    let Some(selection) = ui.mod_panel_field_selection() else {
        return true;
    };
    let Some(clipboard) = clipboard else {
        return true;
    };
    if key == "KeyV" {
        let maximum = ui::mod_panel::MAX_PANEL_VALUE_CHARS * char::MAX.len_utf8();
        if let Some(text) = ui::ChatClipboard::read_text_bounded(clipboard, maximum)
            .ok()
            .flatten()
        {
            ui.mod_panel_key("Paste", Some(&text));
        }
    } else if !selection.is_empty() {
        let _ = clipboard.write_text(selection.to_owned());
        if key == "KeyX" {
            ui.mod_panel_key("Delete", None);
        }
    }
    true
}

/// Only a focused editor can change the panel while routing keys or IME events.
fn panel_ui<'a>(presentation: &'a mut ResMut<UiPresentationResource>) -> &'a mut mod_ui::ModUi {
    if presentation.mod_ui().mod_panel_editing() {
        presentation.mod_ui_mut()
    } else {
        presentation.bypass_change_detection().mod_ui_mut()
    }
}

/// A stationary pointer can still scroll or acquire a new hover after layout changes. A press
/// acts where it landed, before the pointer moves on to its final position.
fn panel_pointer(
    presentation: &mut ResMut<UiPresentationResource>,
    position: Vec2,
    press: Option<Vec2>,
    release: Option<Vec2>,
    held: bool,
    scroll: Option<&AccumulatedMouseScroll>,
    events: &mut Vec<ui::mod_panel::Event>,
) {
    update(presentation, |presentation| {
        let ui = presentation.mod_ui_mut();
        let mut changed = false;
        let mut route = |at: Vec2, pressed, down| {
            let routed = ui.update_mod_panel_pointer(at.to_array(), pressed, down);
            changed |= routed.is_some();
            events.extend(routed.into_iter().flatten());
        };
        if let Some(start) = press {
            route(start, true, true);
        }
        if held {
            if press != Some(position) {
                route(position, false, true);
            }
        } else {
            // Move under capture only as far as the release. Later moves are hover.
            let end = release.unwrap_or(position);
            if (press.is_some() || release.is_some()) && press != Some(end) {
                route(end, false, true);
            }
            route(end, false, false);
            if end != position {
                route(position, false, false);
            }
        }
        changed
            | scroll.is_some_and(|scroll| {
                ui.scroll_mod_panel(
                    position.to_array(),
                    f64::from(scroll.delta.y),
                    scroll.unit == MouseScrollUnit::Pixel,
                )
            })
    });
}

/// Draining field edits also commits their values to the panel.
fn take_field_events(
    presentation: &mut ResMut<UiPresentationResource>,
    owner: mod_ui::PanelUiOwner,
) -> Vec<ui::mod_panel::FieldEvent> {
    let mut events = Vec::new();
    update(presentation, |presentation| {
        events = presentation.mod_ui_mut().take_mod_panel_field_events(owner);
        !events.is_empty()
    });
    events
}

#[allow(
    clippy::too_many_arguments,
    reason = "Routes one physical frame before gameplay authority."
)]
pub(super) fn prepare_mod_input(
    extension: Option<ResMut<ModRuntime>>,
    mut packets: Option<ResMut<super::packets::PacketMods>>,
    mut physical: Local<PhysicalControls>,
    input: PanelInput,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: Option<ResMut<ButtonInput<MouseButton>>>,
    mut motion: Option<ResMut<AccumulatedMouseMotion>>,
    mut windows: Query<(Entity, &mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    ui: Res<UiRuntimeResource>,
    player: Res<client_state::PlayerRuntime>,
    menu: Option<Res<MenuRuntime>>,
    mut presentation: ResMut<UiPresentationResource>,
    time: Option<Res<Time>>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
) {
    let PanelInput {
        keyboard_events,
        ime_events,
        ordered_events,
        mut clipboard,
        mouse_events,
        mut scroll,
        wheel_events,
        mut reserved,
        mut fresh_press,
        #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
        isolation,
    } = input;
    // Followed before any early return, so a later press never starts from an old cursor.
    let (primary_press, primary_release) = windows
        .single()
        .ok()
        .map(|(entity, window, _)| {
            physical.primary_positions(ordered_events.as_deref(), entity, window, |_id| {
                #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
                if driven.is_some() {
                    return isolation
                        .as_ref()
                        .is_some_and(|state| state.is_virtual_move(_id));
                }
                true
            })
        })
        .unwrap_or_default();
    if let Some(reserved) = reserved.as_mut() {
        reserved.keys.clear();
        reserved.scroll = false;
    }
    if let Some(press) = fresh_press.as_mut() {
        press.0 = None;
    }
    let mut extension = extension.filter(|runtime| !runtime.suspended);
    if let Some(extension) = extension.as_mut() {
        for index in 0..extension.hosts.host_count() {
            extension
                .hosts
                .host_mut(index)
                .observe_scroll(mod_host::empty_scroll());
        }
    }
    if let Some(extension) = extension.as_deref_mut()
        && let Some(order) = extension.hosts.reconcile_panel_requests()
        && packets
            .as_ref()
            .and_then(|packets| packets.panel_open_order())
            .is_none_or(|packet| order > packet)
    {
        update(&mut presentation, |presentation| {
            super::drive::present_frame_panel(extension, presentation)
        });
    }
    let viewport = windows
        .single()
        .ok()
        .map(|(_, window, _)| presentation.mod_panel_viewport([window.width(), window.height()]))
        .filter(|size| size.iter().all(|extent| *extent > 0.0));
    // A detached panel leaves the presentation unchanged for the UI frame's revision.
    if let Some(packets) = packets.as_mut()
        && !super::packet_panel::poll_detached(packets)
    {
        super::packet_panel::poll(
            packets,
            &mut presentation,
            viewport,
            extension.as_deref_mut(),
        );
    }
    let reactor_surface_available = packets
        .as_ref()
        .is_some_and(|packets| packets.panel_handle().is_some());
    let reactor_surface_focused = packets.as_ref().is_some_and(|packets| packets.panel.owned);
    if extension.is_none() && !reactor_surface_focused && !reactor_surface_available {
        physical.discard_pending(keyboard_events.as_deref(), mouse_events.as_deref());
        if let Some(events) = &wheel_events {
            physical.wheel.clear(events);
        }
        if let Some(events) = &ime_events {
            physical.ime.clear(events);
        }
        if let Some(events) = &ordered_events {
            physical.ordered.clear(events);
        }
        if !physical.panel_owned && !physical.ime_owned {
            return;
        }
    }
    let Ok((entity, mut window, mut cursor)) = windows.single_mut() else {
        return;
    };
    let (wheel_frame, wheel_received) =
        scroll::sample(&mut physical.wheel, wheel_events.as_deref(), entity);
    let focused = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    if focused {
        let seed_pointer = !physical.held_seeded;
        physical.seed_held(keys.get_pressed());
        if seed_pointer && let Some(buttons) = mouse.as_ref() {
            for button in buttons.get_pressed() {
                if !buttons.just_pressed(*button)
                    && let Some(index) = pointer_button(*button)
                {
                    physical.track_held(POINTER_BUTTONS[index].1.into(), true);
                }
            }
        }
    }
    let mut panel_keys = Vec::new();
    for sample in field::samples(
        &mut physical,
        ordered_events.as_deref(),
        keyboard_events.as_deref(),
        ime_events.as_deref(),
        entity,
    ) {
        let field::RawSample::Key(event) = sample else {
            if let field::RawSample::Ime(event) = sample {
                panel_keys.push(PanelSample::Ime(event));
            }
            continue;
        };
        let identified = !matches!(event.key_code, KeyCode::Unidentified(_));
        if !identified {
            continue;
        }
        let name = format!("{:?}", event.key_code);
        let down = event.state == ButtonState::Pressed;
        physical.track_held(name.clone(), down);
        if down && focused {
            panel_keys.push(PanelSample::Key((
                name,
                event
                    .text
                    .as_deref()
                    .or_else(|| match &event.logical_key {
                        bevy::input::keyboard::Key::Character(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .map(str::to_owned),
                event.repeat,
                field::modifiers(&physical.held_keys),
            )));
        }
    }
    let pointer_pressed =
        physical.pointer_edges(mouse_events.as_deref(), mouse.as_deref(), entity, focused);
    if !focused {
        physical.left_held = false;
        physical.held_keys.clear();
        physical.held_seeded = false;
    }
    let primary_pressed = pointer_pressed
        .iter()
        .any(|key| key == POINTER_BUTTONS[0].1);
    panel_keys.extend(
        pointer_pressed
            .iter()
            .cloned()
            .map(|key| PanelSample::Key((key, None, false, Default::default()))),
    );
    let raw_key_presses: Vec<_> = panel_keys
        .iter()
        .filter_map(PanelSample::key)
        .filter(|(key, _, repeat, _)| !repeat && key != TEXT_INPUT)
        .take(mod_api::MAX_CONTROL_KEYS)
        .map(|(key, text, _, _)| mod_api::panel_input::Key {
            key: key.clone(),
            text: text
                .as_ref()
                .filter(|text| text.len() <= 256 && !text.chars().any(char::is_control))
                .cloned(),
        })
        .collect();
    let absorbed = menu.as_deref().map_or_else(
        || ui.ui_focused(&player),
        |menu| presentation.base_absorbs_gameplay_input(&player, &ui, menu),
    );
    if reactor_surface_available
        && focused
        && !absorbed
        && let Some(packets) = packets.as_mut()
        && !reactor_surface_focused
        && !presentation.mod_ui().mod_panel_open()
    {
        packets.panel.pending.keys = panel_keys
            .iter()
            .filter_map(PanelSample::key)
            .filter(|(_, _, repeat, _)| !repeat)
            .take(mod_api::MAX_CONTROL_KEYS)
            .map(|(key, text, _, _)| mod_api::panel_input::Key {
                key: key.clone(),
                text: text
                    .as_ref()
                    .filter(|text| text.len() <= 256 && !text.chars().any(char::is_control))
                    .cloned(),
            })
            .collect();
        packets.panel.pending.held = physical.held_sample();
        packets.panel.pending.focused = focused;
    }
    if !reactor_surface_focused {
        let (_, cancelled) = physical.focused_pointer_sample(
            false,
            focused,
            absorbed,
            window.cursor_position().is_some(),
            primary_pressed,
        );
        if let Some(packets) = packets.as_mut() {
            packets.panel.pending.pointer_held = false;
            packets.panel.pending.pointer_cancelled |= cancelled;
            packets.panel.pending.shift_held = physical
                .shift_held(focused && !absorbed && !presentation.mod_ui().mod_panel_open());
        }
    }
    if extension.is_none()
        && !reactor_surface_focused
        && !physical.panel_owned
        && !physical.ime_owned
    {
        return;
    }
    if reactor_surface_focused {
        let mut packets = packets.expect("packet-owned panel requires its packet session");
        let was_open = physical.panel_owned;
        let mut open = presentation.mod_ui().mod_panel_open();
        let editing = open && presentation.mod_ui().mod_panel_editing();
        let capture = presentation.mod_ui().mod_panel_capture_key();
        let mut events = Vec::new();
        let raw_keys = if focused && !absorbed {
            raw_key_presses
        } else {
            Vec::new()
        };
        if !focused {
            update(&mut presentation, |presentation| {
                presentation.mod_ui_mut().cancel_mod_panel_pointer_input()
            });
        }
        if absorbed {
            panel_ui(&mut presentation).cancel_mod_panel_edit();
            open = false;
        }
        for sample in panel_keys {
            let Some((key, text, _, modifiers)) =
                field::route_sample(sample, panel_ui(&mut presentation), focused && !absorbed)
            else {
                continue;
            };
            if !open || !focused || absorbed {
                continue;
            }
            if editing {
                if (modifiers.control || modifiers.super_key)
                    && native_editor_shortcut(
                        panel_ui(&mut presentation),
                        clipboard.as_deref_mut(),
                        &key,
                    )
                {
                    continue;
                }
                let text = if (modifiers.control || modifiers.super_key) && key != TEXT_INPUT {
                    Some("")
                } else {
                    text.as_deref()
                };
                events
                    .extend(panel_ui(&mut presentation).mod_panel_field_key(&key, text, modifiers));
            } else if key == "Escape" && !capture {
                open = false;
            }
        }
        update(&mut presentation, |presentation| {
            field::sync_ime(
                &mut physical,
                &mut window,
                presentation.mod_ui_mut(),
                focused && !absorbed,
            )
        });
        update(&mut presentation, |presentation| {
            presentation.mod_ui_mut().set_mod_panel_open(open)
        });
        if open && focused {
            if let Some(position) = window.cursor_position() {
                panel_pointer(
                    &mut presentation,
                    position,
                    primary_press.filter(|_| primary_pressed),
                    primary_release,
                    physical.left_held,
                    scroll.as_deref(),
                    &mut events,
                );
            } else {
                update(&mut presentation, |presentation| {
                    presentation.mod_ui_mut().cancel_mod_panel_pointer_input()
                });
            }
        }
        open = presentation.mod_ui().mod_panel_open();
        let (pointer_held, pointer_cancelled) = physical.focused_pointer_sample(
            open,
            focused,
            absorbed,
            window.cursor_position().is_some(),
            primary_pressed,
        );
        if !open {
            if let Some(handle) = packets.panel_handle() {
                handle.close();
            }
            packets.panel.owned = false;
        }
        packets.panel.pending = mod_api::panel_input::Input {
            open,
            focused: focused && !absorbed,
            pointer_held,
            pointer_cancelled,
            shift_held: physical.shift_held(focused),
            viewport,
            fields: packets
                .panel
                .owner
                .map(|owner| take_field_events(&mut presentation, owner))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|event| serde_json::to_value(event).ok())
                .take(ui::mod_panel::MAX_PANEL_EVENTS)
                .collect(),
            held: if focused && !absorbed {
                physical.held_sample()
            } else {
                Vec::new()
            },
            pointer: window
                .cursor_position()
                .filter(|_| open && focused && !absorbed)
                .and_then(|position| {
                    presentation.hud_gui_point(
                        position.to_array(),
                        [window.physical_width(), window.physical_height()],
                        window.scale_factor(),
                    )
                }),
            wheel: scroll
                .as_deref()
                .filter(|_| open && focused && !absorbed)
                .map_or(0.0, wheel_notches),
            events: events
                .into_iter()
                .take(ui::mod_panel::MAX_PANEL_EVENTS)
                .map(|event| mod_api::panel_input::Event {
                    id: event.id,
                    value: event.value,
                })
                .collect(),
            keys: raw_keys
                .into_iter()
                .take(mod_api::MAX_CONTROL_KEYS)
                .collect(),
        };
        if let Some(extension) = extension.as_mut() {
            extension.controls = mod_host::empty_controls();
            extension.controls.panel_open = open;
        }
        if was_open
            && !open
            && focused
            && !absorbed
            && let Some(focus) = focus.as_deref_mut()
        {
            focus.authorize_screen_return();
        }
        let restore = physical.finish_panel(
            open,
            focused,
            absorbed,
            crate::camera::mouse_input_active(&window, &cursor, focus.as_deref(), driven.is_some()),
        );
        finish_capture(
            open,
            was_open,
            restore,
            &mut keys,
            mouse.as_deref_mut(),
            motion.as_deref_mut(),
            &mut cursor,
        );
        return;
    }
    let Some(mut extension) = extension else {
        update(&mut presentation, |presentation| {
            field::sync_ime(&mut physical, &mut window, presentation.mod_ui_mut(), false)
        });
        let absorbed = menu.as_deref().map_or_else(
            || ui.ui_focused(&player),
            |menu| presentation.base_absorbs_gameplay_input(&player, &ui, menu),
        );
        let restore = physical.finish_panel(
            false,
            focused,
            absorbed,
            crate::camera::mouse_input_active(&window, &cursor, focus.as_deref(), driven.is_some()),
        );
        if let Some(mouse) = mouse.as_mut() {
            mouse.clear();
        }
        keys.reset(KeyCode::Escape);
        if restore {
            set_cursor_capture(&mut cursor, true);
            if let Some(motion) = motion.as_mut() {
                motion.delta = Vec2::ZERO;
            }
        }
        return;
    };
    let was_open = physical.panel_owned;
    let owner = extension.hosts.panel_owner();
    let mut open =
        extension.hosts.host(owner).panel_open() && presentation.mod_ui().mod_panel_open();
    let editing = open && presentation.mod_ui().mod_panel_editing();
    if !focused {
        update(&mut presentation, |presentation| {
            presentation.mod_ui_mut().cancel_mod_panel_pointer_input()
        });
    }
    if absorbed {
        panel_ui(&mut presentation).cancel_mod_panel_edit();
    }
    let mut pressed = pointer_pressed;
    let mut events = Vec::new();
    for sample in panel_keys {
        let Some((key, text, repeat, modifiers)) =
            field::route_sample(sample, panel_ui(&mut presentation), focused && !absorbed)
        else {
            continue;
        };
        if POINTER_BUTTONS.iter().any(|(_, name)| *name == key) {
            continue;
        }
        if open && focused && !absorbed && editing {
            if (modifiers.control || modifiers.super_key)
                && native_editor_shortcut(
                    panel_ui(&mut presentation),
                    clipboard.as_deref_mut(),
                    &key,
                )
            {
                continue;
            }
            // An empty text value also suppresses the editor's physical digit fallback.
            let text = if (modifiers.control || modifiers.super_key) && key != TEXT_INPUT {
                Some("")
            } else {
                text.as_deref()
            };
            events.extend(panel_ui(&mut presentation).mod_panel_field_key(&key, text, modifiers));
        } else if key != TEXT_INPUT && !repeat {
            pressed.push(key);
        }
    }
    let editor_closed_panel = open && !presentation.mod_ui().mod_panel_open();
    open &= presentation.mod_ui().mod_panel_open();
    let close_requested = pressed.iter().any(|key| key == "Escape")
        && open
        && !extension
            .hosts
            .host(owner)
            .panel()
            .is_some_and(|panel| panel.capture_key);
    if !extension.hosts.host(owner).is_active() || (focused && (absorbed || close_requested)) {
        open = false;
    }
    extension.hosts.host_mut(owner).set_panel_open(open);
    update(&mut presentation, |presentation| {
        presentation.mod_ui_mut().set_mod_panel_open(open)
    });
    let before_pointer_open = open;
    let was_held = mouse
        .as_ref()
        .is_some_and(|buttons| buttons.just_pressed(MouseButton::Left));
    if open && focused {
        if let Some(position) = window.cursor_position() {
            let press = primary_press.filter(|_| was_held);
            panel_pointer(
                &mut presentation,
                position,
                press,
                primary_release,
                physical.left_held,
                scroll.as_deref(),
                &mut events,
            );
            if !absorbed
                && press.is_some_and(Vec2::is_finite)
                && let Some(fresh_press) = fresh_press.as_mut()
            {
                fresh_press.0 = presentation
                    .mod_ui()
                    .mod_panel_press()
                    .map(|(owner, _)| owner);
            }
        } else if !physical.left_held {
            // A release outside the window must end capture before a later pointer re-entry.
            update(&mut presentation, |presentation| {
                presentation.mod_ui_mut().cancel_mod_panel_pointer_input()
            });
        }
    }
    // Chat clicks go to the chat-action owner, which need not own the panel.
    let mut chat_actions = Vec::new();
    update(&mut presentation, |presentation| {
        chat_actions = presentation.take_chat_extension_actions();
        !chat_actions.is_empty()
    });
    extension.chat_events = chat_actions
        .into_iter()
        .take(ui::mod_panel::MAX_PANEL_EVENTS)
        .map(|id| mod_host::ControlEvent { id, value: 1. })
        .collect();
    let events = events
        .into_iter()
        .take(ui::mod_panel::MAX_PANEL_EVENTS)
        .map(|event| mod_host::ControlEvent {
            id: event.id,
            value: event.value,
        })
        .collect();
    open = presentation.mod_ui().mod_panel_open();
    let pointer_closed = before_pointer_open && !open;
    if !open
        && focused
        && !absorbed
        && extension.hosts.host(owner).is_active()
        && (close_requested || pointer_closed || editor_closed_panel)
        && let Some(focus) = focus.as_deref_mut()
    {
        focus.authorize_screen_return();
    }
    extension.hosts.host_mut(owner).set_panel_open(open);
    let restore = physical.finish_panel(
        open,
        focused,
        absorbed,
        crate::camera::mouse_input_active(&window, &cursor, focus.as_deref(), driven.is_some()),
    );
    // The editor state in which this frame's keys were routed, before Escape or a commit
    // could end the edit.
    extension.native_editing = (editing && focused && !absorbed).then_some(owner);
    extension.controls = mod_host::ControlFrame {
        seconds: time
            .as_ref()
            .map_or(0.0, |time| time.delta_secs().clamp(0.0, 1.0)),
        focused,
        gameplay: false,
        panel_open: open,
        keys_pressed: if focused {
            raw_key_presses
                .into_iter()
                .map(|key| key.key)
                .filter(|_| !absorbed)
                .take(mod_api::MAX_CONTROL_KEYS)
                .collect()
        } else {
            Vec::new()
        },
        keys_held: if focused && !absorbed {
            physical.held_sample()
        } else {
            Vec::new()
        },
        keys_admitted: Vec::new(),
        events,
        pointer: window
            .cursor_position()
            .filter(|_| open && focused && !absorbed)
            .and_then(|position| {
                presentation.hud_gui_point(
                    position.to_array(),
                    [window.physical_width(), window.physical_height()],
                    window.scale_factor(),
                )
            })
            .map(|[x, y]| (x, y)),
        wheel: scroll
            .as_deref()
            .filter(|_| open && focused && !absorbed)
            .map_or(0.0, wheel_notches),
    };
    let gameplay_scroll = focused
        && !absorbed
        && !open
        && !was_open
        && !editing
        && crate::camera::mouse_input_active(&window, &cursor, focus.as_deref(), driven.is_some());
    if gameplay_scroll && wheel_received {
        let runtime = &mut *extension;
        if runtime
            .hosts
            .route_scroll(&wheel_frame, &runtime.controls.keys_held)
        {
            if let Some(reserved) = reserved.as_deref_mut() {
                reserved.scroll = true;
            }
            if let Some(scroll) = scroll.as_deref_mut() {
                scroll.delta = Vec2::ZERO;
            }
        }
    }
    update(&mut presentation, |presentation| {
        field::sync_ime(
            &mut physical,
            &mut window,
            presentation.mod_ui_mut(),
            focused && !absorbed,
        )
    });
    let text_events = presentation
        .bypass_change_detection()
        .mod_ui_mut()
        .take_mod_panel_text_events(extension.panel_ui_owner(owner));
    if focused
        && !absorbed
        && !text_events.is_empty()
        && let Err(error) = extension
            .hosts
            .host_mut(owner)
            .queue_text_events(text_events)
    {
        warn!(%error,"native mod text edit rejected");
    }
    let field_events = take_field_events(&mut presentation, extension.panel_ui_owner(owner));
    if focused
        && !absorbed
        && !field_events.is_empty()
        && let Err(error) = extension
            .hosts
            .host_mut(owner)
            .queue_field_events(field_events)
    {
        warn!(%error, "native mod field input rejected");
    }
    finish_capture(
        open,
        was_open,
        restore,
        &mut keys,
        mouse.as_deref_mut(),
        motion.as_deref_mut(),
        &mut cursor,
    );
    if !open {
        let subscriptions = extension.hosts.reserved_keys();
        consume_reserved(
            &mut keys,
            mouse.as_deref_mut(),
            &subscriptions,
            reserved.as_deref_mut(),
        );
    }
}

/// Applies shared pointer capture and input consumption for every native personal panel.
/// One frame's wheel turn in notches, positive away from the player; a pixel-precise wheel
/// reports its pixels / 16.
fn wheel_notches(scroll: &AccumulatedMouseScroll) -> f32 {
    match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / 16.0,
    }
}

fn finish_capture(
    open: bool,
    was_open: bool,
    restore: bool,
    keys: &mut ButtonInput<KeyCode>,
    mut mouse: Option<&mut ButtonInput<MouseButton>>,
    mut motion: Option<&mut AccumulatedMouseMotion>,
    cursor: &mut Mut<CursorOptions>,
) {
    if (open || was_open)
        && let Some(mouse) = mouse.as_mut()
    {
        mouse.clear();
    }
    if was_open && !open {
        keys.reset(KeyCode::Escape);
    }
    if open {
        client_shell::physical_input::release_cursor(cursor);
        keys.clear();
        if let Some(motion) = motion.as_mut() {
            motion.delta = Vec2::ZERO;
        }
    } else if restore {
        set_cursor_capture(cursor, true);
        if let Some(motion) = motion.as_mut() {
            motion.delta = Vec2::ZERO;
        }
        keys.reset(KeyCode::Escape);
    }
}

/// Removes reserved held state and edges from both gameplay input paths.
fn consume_reserved(
    keys: &mut ButtonInput<KeyCode>,
    mouse: Option<&mut ButtonInput<MouseButton>>,
    reserved: &[String],
    mut consumed: Option<&mut super::ReservedControls>,
) {
    let is_reserved = |name: &str| reserved.iter().any(|key| key == name);
    let consumed_keys: Vec<_> = keys
        .get_pressed()
        .chain(keys.get_just_pressed())
        .chain(keys.get_just_released())
        .copied()
        .filter(|key| {
            let name = format!("{key:?}");
            is_reserved(&name)
        })
        .collect();
    for key in consumed_keys {
        keys.reset(key);
    }
    if let Some(mouse) = mouse {
        let consumed_buttons: Vec<_> = mouse
            .get_pressed()
            .chain(mouse.get_just_pressed())
            .chain(mouse.get_just_released())
            .copied()
            .filter(|button| {
                pointer_button(*button).is_some_and(|index| is_reserved(POINTER_BUTTONS[index].1))
            })
            .collect();
        for button in consumed_buttons {
            mouse.reset(button);
        }
    }
    if let Some(consumed) = consumed.as_mut() {
        consumed.keys.extend_from_slice(reserved);
    }
}

#[cfg(test)]
pub(super) mod focus_tests;

#[cfg(test)]
mod tests;

//! A player mod package's screens beside the container screens: the session data it reads, the
//! layout it lays out against, and the pointer, wheel, edit box and declared-key events its
//! callbacks receive. Input reaches the mod only while a container screen (or its view) is up.
//! Every loaded package reads the session; one, the screen owner, draws and gets the input.

use std::sync::Arc;

use bevy::{
    ecs::{message::MessageReader, system::SystemParam},
    input::{
        keyboard::KeyboardInput,
        mouse::{MouseButtonInput, MouseScrollUnit, MouseWheel},
    },
    prelude::*,
};
use client_ui::ui_runtime::{
    UiRuntime,
    presentation::{UiPresentationRuntime, publish::hovered_stack},
    session_data::{SessionDataCache, session_data, session_stack},
};
use mod_ui::mod_screens::ModScreensInput;
use server_experience::screen::ScreenLayout;
use {
    experience_sdk::mod_manifest::{KeyDecl, Modifier},
    mod_host::{KeyModifiers, ModEvent, ModHost},
};

use super::{ModHosts, ModRuntime, actor_details::FrameActors};

/// What the adapter keeps between frames.
#[derive(Default)]
pub(super) struct ScreenState {
    session: SessionDataCache,
    cells: Option<CellCache>,
    /// The mod that owned the screens last frame.
    owner: Option<usize>,
    /// The layout last delivered to the owner as `screen-changed`.
    layout: Option<ScreenLayout>,
    /// The owner's session notification, delivered with its current layout.
    data_change: Option<ModEvent>,
}

/// The slots of the last drawn layout. Its hit list includes scroll, clipping and paint
/// transforms.
struct CellCache {
    hits: Arc<[json_ui::HitRegion]>,
    layout: ui_screens::containers::ScreenLayout,
    rows: Option<mod_host::ScreenCells>,
}

impl ScreenState {
    /// Reuses the slot snapshot while the same layout and hit regions are drawn.
    fn screen_cells(
        &mut self,
        presentation: &UiPresentationRuntime,
        current: Option<&str>,
    ) -> Option<mod_host::ScreenCells> {
        let drawn = presentation
            .engine_container_projection()
            .filter(|(_, layout)| Some(layout.screen().0) == current);
        let Some((frame, layout)) = drawn else {
            self.cells = None;
            return None;
        };
        if presentation.mod_ui().mod_view_shown() {
            return Some(mod_host::ScreenCells::default());
        }
        self.layout_cells(frame, layout)
    }

    /// Resolves the slots again only when a hit region changed. New slot or progress data lays
    /// the screen out afresh, usually into equal regions.
    fn layout_cells(
        &mut self,
        frame: &ui_engine::frame::EngineFrame,
        layout: ui_screens::containers::ScreenLayout,
    ) -> Option<mod_host::ScreenCells> {
        if let Some(cache) = &mut self.cells
            && layout == cache.layout
            && (Arc::ptr_eq(&frame.hits, &cache.hits) || frame.hits == cache.hits)
        {
            cache.hits = Arc::clone(&frame.hits);
            return cache.rows.clone();
        }
        let rows = mod_host::ScreenCells::collect(layout.cell_boxes(frame));
        self.cells = Some(CellCache {
            hits: Arc::clone(&frame.hits),
            layout,
            rows: rows.clone(),
        });
        rows
    }

    /// A host that leaves the screens on the next frame with `event` still undelivered.
    #[cfg(test)]
    pub(super) fn departing(owner: usize, event: ModEvent) -> Self {
        Self {
            owner: Some(owner),
            data_change: Some(event),
            ..Default::default()
        }
    }

    /// Keeps cached layout and pending notifications attached to their reordered instance.
    pub(super) fn swap_hosts(&mut self, left: usize, right: usize) {
        if self.owner == Some(left) {
            self.owner = Some(right);
        } else if self.owner == Some(right) {
            self.owner = Some(left);
        }
    }
    /// Releases a departing owner without dispatching its events to the shifted successor.
    pub(super) fn remove_host(&mut self, index: usize) {
        self.replace_host(index);
        if let Some(owner) = self.owner.as_mut()
            && *owner > index
        {
            *owner -= 1;
        }
    }

    /// Makes a replacement receive its own layout and data notifications on the next frame.
    pub(super) fn replace_host(&mut self, index: usize) {
        if self.owner == Some(index) {
            self.owner = None;
            self.layout = None;
            self.cells = None;
            self.data_change = None;
        }
    }
}

#[derive(SystemParam)]
pub(super) struct ScreenInput<'w, 's> {
    keyboard: MessageReader<'w, 's, KeyboardInput>,
    buttons: MessageReader<'w, 's, MouseButtonInput>,
    wheel: MessageReader<'w, 's, MouseWheel>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    presses: Local<'s, Vec<KeyPress>>,
    modifier_state: Local<'s, ButtonInput<KeyCode>>,
    time: Option<Res<'w, Time<Real>>>,
}

/// A physical press and the modifiers held when it arrived.
struct KeyPress {
    key: KeyCode,
    text: Option<String>,
    modifiers: KeyModifiers,
}

/// Reads both physical sides of each modifier from the retained state.
fn held_modifiers(held: &ButtonInput<KeyCode>) -> KeyModifiers {
    let pressed = |left, right| held.pressed(left) || held.pressed(right);
    KeyModifiers {
        ctrl: pressed(KeyCode::ControlLeft, KeyCode::ControlRight),
        shift: pressed(KeyCode::ShiftLeft, KeyCode::ShiftRight),
        alt: pressed(KeyCode::AltLeft, KeyCode::AltRight),
    }
}

impl ScreenInput<'_, '_> {
    /// Retains modifiers and each ordered press's state; focus loss clears both.
    pub(super) fn modifiers(&mut self, focused: bool) -> KeyModifiers {
        self.presses.clear();
        if !focused {
            self.modifier_state.reset_all();
            self.keyboard.clear();
            return KeyModifiers::default();
        }
        let events: Vec<_> = self.keyboard.read().cloned().collect();
        crate::ui_runtime::interaction::chat_modifiers::capture_before_events(
            &mut self.modifier_state,
            &self.keys,
            &events,
        );
        for event in events {
            crate::ui_runtime::interaction::chat_modifiers::track(&mut self.modifier_state, &event);
            if event.state.is_pressed() {
                let modifiers = held_modifiers(&self.modifier_state);
                self.presses.push(KeyPress {
                    key: event.key_code,
                    text: event.text.as_deref().map(str::to_owned),
                    modifiers,
                });
            }
        }
        held_modifiers(&self.modifier_state)
    }
}

/// One frame of the packages' screens: deliver the session data to every package and this
/// frame's events to the screen owner, then publish what the owner committed. A refused
/// template quarantines the owner. Whether the presentation changed.
#[allow(
    clippy::too_many_arguments,
    reason = "Player authority is borrowed separately from UI state."
)]
pub(super) fn drive(
    runtime: &mut ModRuntime,
    actors: &mut FrameActors<'_>,
    player_runtime: &player_state::PlayerState,
    ui: &UiRuntime,
    presentation: &mut UiPresentationRuntime,
    menu: Option<&client_shell::menu::MenuRuntime>,
    cursor: Option<[f32; 2]>,
    focused: bool,
    input: &mut ScreenInput,
) -> bool {
    let owner = runtime.hosts.screen_owner();
    let mut changes = Vec::new();
    let mut session = None;
    let mut snapshot = None;
    for (index, host) in runtime.hosts.iter_mut().enumerate() {
        if !host.is_active() {
            continue;
        }
        // Any component may read the slots. Only input and drawing need an owner.
        if host.reads_screen_cells() {
            let rows = snapshot.get_or_insert_with(|| {
                runtime.screens.screen_cells(
                    presentation,
                    super::drive::observed_container_screen(player_runtime, ui),
                )
            });
            host.set_screen_cells(rows.clone());
        }
        let grants = host.grants();
        if host.package().is_some() && (grants.items || grants.recipes) {
            let data = session.get_or_insert_with(|| {
                session_data(&mut runtime.screens.session, player_runtime, ui)
            });
            if let Some(event) = host.update_session(Arc::clone(data)) {
                changes.push((index, event));
            }
        }
    }
    if snapshot.is_none() {
        runtime.screens.cells = None;
    }
    set_owner(runtime, actors, owner);
    for (index, event) in changes {
        if Some(index) == owner {
            runtime.screens.data_change = Some(event);
        } else if let Err(error) = actors
            .observe(&mut runtime.hosts, index)
            .and_then(|()| runtime.hosts.host_mut(index).dispatch(vec![event]))
        {
            warn!("Cinnabar mod data-changed failed: {error:#}");
        }
    }
    let owner = runtime.hosts.screen_owner();
    set_owner(runtime, actors, owner);
    let Some(owner) = owner else {
        input.modifiers(false);
        input.buttons.clear();
        input.wheel.clear();
        return presentation.set_mod_screens(None);
    };
    let mut state = std::mem::take(&mut runtime.screens);
    let changed = drive_owner(
        &mut runtime.hosts,
        owner,
        &mut state,
        actors,
        player_runtime,
        ui,
        presentation,
        menu,
        cursor,
        focused,
        input,
    );
    runtime.screens = state;
    changed
}

/// Closes the departing owner's layout before any pending session notification.
fn set_owner(runtime: &mut ModRuntime, actors: &mut FrameActors<'_>, owner: Option<usize>) {
    if owner == runtime.screens.owner {
        return;
    }
    if let Some(previous) = runtime.screens.owner {
        let mut events = vec![ModEvent::ScreenChanged(None)];
        events.extend(runtime.screens.data_change.take());
        if let Err(error) = actors
            .observe(&mut runtime.hosts, previous)
            .and_then(|()| runtime.hosts.host_mut(previous).dispatch(events))
        {
            warn!("Cinnabar departing mod screen closure failed: {error:#}");
        }
    }
    runtime.screens.owner = owner;
    runtime.screens.layout = None;
}

/// The screen owner's frame: its layout, input events and committed screens. Whether the
/// presentation changed, which input may do on any frame the screens are up.
#[allow(
    clippy::too_many_arguments,
    reason = "Player authority is borrowed separately from UI state."
)]
fn drive_owner(
    hosts: &mut ModHosts,
    owner: usize,
    state: &mut ScreenState,
    actors: &mut FrameActors<'_>,
    player_runtime: &player_state::PlayerState,
    ui: &UiRuntime,
    presentation: &mut UiPresentationRuntime,
    menu: Option<&client_shell::menu::MenuRuntime>,
    cursor: Option<[f32; 2]>,
    focused: bool,
    input: &mut ScreenInput,
) -> bool {
    let host = hosts.host_mut(owner);
    let Some(package) = host.package() else {
        return false;
    };
    let keys = package.keys.clone();
    let mut changed = false;
    if !presentation
        .mod_ui()
        .mod_screens_match(&package.id, &package.files)
    {
        changed |= publish(host, presentation);
    }
    if let Some(reason) = presentation.mod_ui().mod_screens_failure() {
        warn!("Cinnabar mod screens refused, mod quarantined: {reason}");
        host.quarantine();
    }
    let mut events: Vec<ModEvent> = state.data_change.take().into_iter().collect();
    if host.is_active() {
        let layout = presentation.mod_ui().mod_screen_layout().cloned();
        if layout != state.layout {
            state.layout.clone_from(&layout);
            events.push(ModEvent::ScreenChanged(layout));
        }
    }
    let up = state.layout.is_some();
    let mut close_view = false;
    if up && focused {
        let modifiers = held_modifiers(&input.modifier_state);
        host.set_held_modifiers(modifiers);
        let (pressed, cancel) =
            pointer_events(presentation, menu, cursor, modifiers, input, &mut events);
        let frame = KeyFrame {
            keys: &keys,
            menu,
            cursor,
            pressed,
            cancel,
        };
        close_view = key_events(player_runtime, ui, presentation, frame, input, &mut events);
    } else {
        input.modifiers(false);
        input.buttons.clear();
        input.wheel.clear();
    }
    let result = if close_view || !events.is_empty() {
        actors.observe(hosts, owner).and_then(|()| {
            let host = hosts.host_mut(owner);
            if close_view {
                host.dispatch_and_close_view(events)
            } else {
                host.dispatch(events).map(|_| ())
            }
        })
    } else {
        Ok(())
    };
    if let Err(error) = result {
        warn!("Cinnabar mod event refused: {error:#}");
    }
    changed | up | publish(hosts.host(owner), presentation)
}

/// The overlay's and view's hover, wheel, presses and secondary presses; returns whether the
/// primary button went down, which the edit boxes also follow, and whether a Menu Cancel mouse
/// button did.
fn pointer_events(
    presentation: &mut UiPresentationRuntime,
    menu: Option<&client_shell::menu::MenuRuntime>,
    cursor: Option<[f32; 2]>,
    modifiers: KeyModifiers,
    input: &mut ScreenInput,
    events: &mut Vec<ModEvent>,
) -> (bool, bool) {
    presentation.mod_ui_mut().hover_mod_screens(cursor);
    let notches: f64 = input
        .wheel
        .read()
        .map(|event| match event.unit {
            MouseScrollUnit::Line => -f64::from(event.y),
            MouseScrollUnit::Pixel => -f64::from(event.y) / 16.0,
        })
        .sum();
    if let Some(point) = cursor
        && let Some([x, y]) = presentation.mod_ui_mut().scroll_mod_screens(point, notches)
    {
        events.push(ModEvent::Scrolled {
            delta: notches,
            x,
            y,
            modifiers,
        });
    }
    let (mut pressed, mut released) = (false, false);
    let (mut secondary_pressed, mut secondary_released) = (false, false);
    let mut cancel = false;
    for event in input.buttons.read() {
        cancel |= event.state.is_pressed()
            && client_shell::menu::settings_options::control_bindings::menu_cancel_button(
                menu,
                event.button,
            );
        match event.button {
            MouseButton::Left => {
                pressed |= event.state.is_pressed();
                released |= !event.state.is_pressed();
            }
            MouseButton::Right => {
                secondary_pressed |= event.state.is_pressed();
                secondary_released |= !event.state.is_pressed();
            }
            _ => {}
        }
    }
    if let Some((id, index)) = presentation
        .mod_ui_mut()
        .press_mod_screens(cursor, pressed, released)
    {
        events.push(ModEvent::Action {
            id,
            index: index.and_then(|index| u32::try_from(index).ok()),
        });
    }
    if let Some((id, index)) = presentation.mod_ui_mut().secondary_press_mod_screens(
        cursor,
        secondary_pressed,
        secondary_released,
    ) {
        events.push(ModEvent::SecondaryAction {
            id,
            index: index.and_then(|index| u32::try_from(index).ok()),
        });
    }
    (pressed, cancel)
}

/// What the key events of one frame read besides the input.
struct KeyFrame<'a> {
    keys: &'a [KeyDecl],
    menu: Option<&'a client_shell::menu::MenuRuntime>,
    cursor: Option<[f32; 2]>,
    /// The primary button went down this frame.
    pressed: bool,
    /// A Menu Cancel mouse button went down this frame.
    cancel: bool,
}

/// Typing into the mod's edit boxes, Escape or Menu Cancel (which deselects a box, else returns
/// from the view), and declared keys; returns whether to close the view after dispatch. A
/// key-bound Menu Cancel types instead while an edit box is focused.
fn key_events(
    player_runtime: &player_state::PlayerState,
    ui: &UiRuntime,
    presentation: &mut UiPresentationRuntime,
    frame: KeyFrame<'_>,
    input: &mut ScreenInput,
    events: &mut Vec<ModEvent>,
) -> bool {
    let KeyFrame {
        keys,
        menu,
        cursor,
        pressed,
        cancel,
    } = frame;
    let view = presentation.mod_ui().mod_view_shown();
    let presses: Vec<_> = input.presses.drain(..).collect();
    let typed: Vec<String> = presses
        .iter()
        .filter_map(|press| {
            client_ui::ui_runtime::forms::engine_input::typed_text(
                client_shell::physical_input::keyboard_key(press.key),
                press.text.as_deref(),
                press.modifiers.ctrl,
            )
        })
        .collect();
    let typing = presentation.mod_ui().mod_text_focused();
    let escape = cancel
        || presses.iter().any(|press| {
            press.key == KeyCode::Escape
                || (!typing
                    && client_shell::menu::settings_options::control_bindings::menu_cancel_key(
                        menu, press.key,
                    ))
        });
    let now = input
        .time
        .as_ref()
        .map_or(0.0, |time| time.elapsed_secs_f64());
    let edits = presentation
        .mod_ui_mut()
        .edit_mod_screens(cursor, pressed, &typed, escape, now);
    let text_focused = presentation.mod_ui().mod_text_focused();
    for (control, text) in edits.edits {
        events.push(ModEvent::TextChanged { control, text });
    }
    let close_view = escape && !edits.escape_consumed && view;
    if text_focused || edits.escape_consumed || (!view && ui.screen_state().text_focused()) {
        return close_view;
    }
    for press in &presses {
        let key = &press.key;
        if crate::ui_runtime::interaction::inventory_consumes_key(menu, *key, view) {
            continue;
        }
        let Some(declared) = keys.iter().find(|declared| {
            key_code(&declared.key) == Some(*key) && matches(press.modifiers, declared)
        }) else {
            continue;
        };
        let registry = ui
            .inventory_ledger(player_runtime)
            .negotiated_item_registry();
        let hovered = hovered_stack(player_runtime, ui)
            .and_then(|(stack, _)| session_stack(registry, &stack));
        let row = cursor.and_then(|point| presentation.mod_ui_mut().mod_screens_row(point));
        events.push(ModEvent::Key {
            id: declared.id.clone(),
            hovered,
            row,
        });
    }
    close_view
}

/// A declared key fires only with exactly its modifiers held.
fn matches(held: KeyModifiers, declared: &KeyDecl) -> bool {
    let wants = |modifier| declared.modifiers.contains(&modifier);
    held.ctrl == wants(Modifier::Ctrl)
        && held.shift == wants(Modifier::Shift)
        && held.alt == wants(Modifier::Alt)
}

/// The key a declaration's name binds: letters, digits, F1 to F12, Backspace, Page Up and
/// Page Down.
fn key_code(name: &str) -> Option<KeyCode> {
    const LETTERS: [KeyCode; 26] = [
        KeyCode::KeyA,
        KeyCode::KeyB,
        KeyCode::KeyC,
        KeyCode::KeyD,
        KeyCode::KeyE,
        KeyCode::KeyF,
        KeyCode::KeyG,
        KeyCode::KeyH,
        KeyCode::KeyI,
        KeyCode::KeyJ,
        KeyCode::KeyK,
        KeyCode::KeyL,
        KeyCode::KeyM,
        KeyCode::KeyN,
        KeyCode::KeyO,
        KeyCode::KeyP,
        KeyCode::KeyQ,
        KeyCode::KeyR,
        KeyCode::KeyS,
        KeyCode::KeyT,
        KeyCode::KeyU,
        KeyCode::KeyV,
        KeyCode::KeyW,
        KeyCode::KeyX,
        KeyCode::KeyY,
        KeyCode::KeyZ,
    ];
    const DIGITS: [KeyCode; 10] = [
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
    ];
    const FUNCTIONS: [KeyCode; 12] = [
        KeyCode::F1,
        KeyCode::F2,
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
        KeyCode::F11,
        KeyCode::F12,
    ];
    match name {
        "backspace" => return Some(KeyCode::Backspace),
        "page_up" => return Some(KeyCode::PageUp),
        "page_down" => return Some(KeyCode::PageDown),
        _ => {}
    }
    let mut chars = name.chars();
    match (chars.next()?, chars.as_str()) {
        (letter @ 'a'..='z', "") => LETTERS.get(usize::from(letter as u8 - b'a')).copied(),
        (digit @ '0'..='9', "") => DIGITS.get(usize::from(digit as u8 - b'0')).copied(),
        ('f', number) => FUNCTIONS
            .get(number.parse::<usize>().ok()?.checked_sub(1)?)
            .copied(),
        _ => None,
    }
}

/// Hands the host's committed screens to the presentation; a stopped mod draws nothing. Whether
/// they changed.
pub(super) fn publish(host: &ModHost, presentation: &mut UiPresentationRuntime) -> bool {
    let (Some(package), true) = (host.package(), host.is_active()) else {
        return presentation.set_mod_screens(None);
    };
    let screens = host.screens();
    let files: &Arc<_> = &package.files;
    presentation.set_mod_screens(Some(ModScreensInput {
        id: &package.id,
        files,
        overlay: screens.overlay.as_ref(),
        view: screens.view.as_ref(),
        focus: screens.focus.as_ref(),
        data: &screens.data,
    }))
}

#[cfg(test)]
#[path = "screens/input_tests.rs"]
mod input_tests;

#[cfg(test)]
#[path = "screens/lifecycle_tests.rs"]
mod lifecycle_tests;

#[cfg(test)]
mod tests {
    use {
        super::*,
        experience_sdk::mod_manifest::{KeyDecl, Modifier},
    };

    #[test]
    fn declared_key_names_map_to_their_keys() {
        assert_eq!(key_code("r"), Some(KeyCode::KeyR));
        assert_eq!(key_code("u"), Some(KeyCode::KeyU));
        assert_eq!(key_code("0"), Some(KeyCode::Digit0));
        assert_eq!(key_code("f1"), Some(KeyCode::F1));
        assert_eq!(key_code("f12"), Some(KeyCode::F12));
        assert_eq!(key_code("f13"), None);
        assert_eq!(key_code("f0"), None);
        assert_eq!(key_code("space"), None);
        assert_eq!(key_code("backspace"), Some(KeyCode::Backspace));
        assert_eq!(key_code("page_up"), Some(KeyCode::PageUp));
        assert_eq!(key_code("page_down"), Some(KeyCode::PageDown));
        for name in experience_sdk::mod_manifest::KEY_NAMES {
            assert!(key_code(name).is_some(), "{name}");
        }
    }

    #[test]
    fn declared_modifiers_must_match_exactly() {
        let declared = |modifiers: Vec<Modifier>| KeyDecl {
            id: "bei.toggle".into(),
            key: "o".into(),
            modifiers,
            label: "k".into(),
        };
        let ctrl = KeyModifiers {
            ctrl: true,
            ..KeyModifiers::default()
        };
        assert!(matches(ctrl, &declared(vec![Modifier::Ctrl])));
        assert!(!matches(ctrl, &declared(vec![])));
        assert!(!matches(
            ctrl,
            &declared(vec![Modifier::Ctrl, Modifier::Shift])
        ));
    }
}

//! Bounded, transactional mod controls. No import exposes arbitrary files or synthetic button presses.

use super::{State, cinnabar};
use crate::{ControlFrame, InteractionOutput, ModHost, empty_controls};
use anyhow::{Context, Result, bail, ensure};
use std::sync::Arc;
use ui::mod_panel::{MAX_PANEL_BYTES, Panel, PanelBundle, PanelPatch, ValidPanelBundle};

impl ModHost {
    /// Queues validated native text edits for this owner's next executed frame callback.
    pub fn queue_text_events(&mut self, events: Vec<ui::mod_panel::TextEvent>) -> Result<()> {
        self.instance.queue_text_events(events)
    }
    /// Queues additive live field input for this owner's next frame callback.
    pub fn queue_field_events(&mut self, events: Vec<ui::mod_panel::FieldEvent>) -> Result<()> {
        self.instance.queue_field_events(events)
    }
    /// Shares the validated local UI catalog with presentation preparation workers.
    pub fn panel_bundle(&self) -> Option<Arc<ValidPanelBundle>> {
        self.instance.panel_bundle()
    }

    /// Returns the panel from the last successful callback.
    pub fn panel(&self) -> Option<&Panel> {
        self.instance.panel()
    }

    /// Prepares a bounded local UI catalog once, outside component callbacks.
    pub fn set_panel_bundle(&mut self, json: &str) -> Result<()> {
        ensure!(
            self.grants.controls && self.instance.is_active(),
            "controls capability denied"
        );
        let bundle = PanelBundle::parse(json).map_err(anyhow::Error::msg)?;
        let bundle = Arc::new(bundle);
        self.instance.set_panel_bundle(Arc::clone(&bundle))?;
        self.panel_bundle_override = Some(bundle);
        Ok(())
    }

    /// Last committed opening request, comparable across admitted runtimes.
    pub fn panel_open_order(&self) -> u64 {
        self.instance.panel_open_order()
    }

    /// Consumes an explicit committed guest request to open this owner's panel.
    pub fn take_panel_open_request(&mut self) -> bool {
        self.instance.take_panel_open_request()
    }

    /// Reports whether the retained panel is open.
    pub fn panel_open(&self) -> bool {
        self.instance.panel_open()
    }

    /// Changes the retained panel's open state without entering the guest.
    pub fn set_panel_open(&mut self, open: bool) {
        self.instance.set_panel_open(open);
    }

    /// Supplies whether a native editor on this mod's open panel owns the next frame's keys.
    pub fn set_native_editing(&mut self, editing: bool) {
        self.instance.set_native_editing(editing);
    }

    /// Returns the physical keys reserved by the last successful callback.
    pub fn reserved_keys(&self) -> &[String] {
        self.instance.reserved_keys()
    }

    /// The committed physical chord which claims gameplay scrolling; empty disables it.
    pub fn scroll_capture_keys(&self) -> &[String] {
        self.instance.scroll_capture_keys()
    }

    /// Supplies this frame's native wheel input, readable only in its frame callback.
    pub fn observe_scroll(&mut self, scroll: crate::ScrollFrame) {
        self.instance.observe_scroll(scroll);
    }

    /// Consumes committed local interaction requests once.
    pub fn take_interaction(&mut self) -> InteractionOutput {
        self.instance.take_interaction()
    }
}

pub(super) struct ControlState {
    pub pointer: super::input_host::PointerState,
    pub frame: ControlFrame,
    pub scroll: crate::ScrollFrame,
    pub scroll_keys: Vec<String>,
    pub bindings: Option<Arc<crate::InputBindings>>,
    pub(crate) binding_writes: super::input_bindings::BindingWrites,
    pub text_events: Vec<ui::mod_panel::TextEvent>,
    pub field_events: Vec<ui::mod_panel::FieldEvent>,
    pub(super) in_frame_callback: bool,
    pub(super) fresh_press: bool,
    pub(super) clipboard_attempts: usize,
    pub(super) pending_clipboard: Option<String>,
    pub(super) clipboard: Option<String>,
    pub panel: Option<Arc<Panel>>,
    pub bundle: Option<Arc<ValidPanelBundle>>,
    /// The bundle's world references named a world that has since ended.
    pub(super) bundle_world_ended: bool,
    pub open: bool,
    pub open_requested: bool,
    pub open_order: u64,
    /// A native field or editor on this mod's open panel owns this frame's key input.
    pub native_editing: bool,
    /// The supplied editor state, applied when the next frame's controls are staged.
    pub native_editing_next: bool,
    /// Where the host last laid out this mod's panel; none while another mod's panel or no
    /// panel is up.
    pub layout: Option<ui::mod_hud::PanelLayout>,
    /// This mod's open panel's last pointer press on a declared control, as last observed.
    pub press: Option<ui::mod_hud::PanelPress>,
    pub keys: Vec<String>,
    pub interaction: InteractionOutput,
    pub dirty_settings: Option<String>,
    settings: Arc<String>,
    pending_panel: Option<Option<Arc<Panel>>>,
    pending_open: Option<bool>,
    pending_keys: Option<Vec<String>>,
    pending_scroll_keys: Option<Vec<String>>,
    pending_settings: Option<String>,
    pub pending_interaction: InteractionOutput,
    reads: u32,
    writes: u32,
}

impl ControlState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            pointer: self.pointer.transaction(),
            frame: self.frame.clone(),
            scroll: self.scroll,
            scroll_keys: self.scroll_keys.clone(),
            bindings: self.bindings.clone(),
            binding_writes: self.binding_writes.transaction(),
            text_events: self.text_events.clone(),
            field_events: self.field_events.clone(),
            in_frame_callback: self.in_frame_callback,
            fresh_press: self.fresh_press,
            clipboard_attempts: 0,
            pending_clipboard: None,
            clipboard: None,
            panel: self.panel.clone(),
            bundle: self.bundle.clone(),
            bundle_world_ended: self.bundle_world_ended,
            open: self.open,
            open_requested: false,
            open_order: 0,
            native_editing: self.native_editing,
            native_editing_next: false,
            layout: self.layout,
            press: self.press.clone(),
            keys: Vec::new(),
            interaction: Default::default(),
            dirty_settings: None,
            settings: self.settings.clone(),
            pending_panel: None,
            pending_open: None,
            pending_keys: None,
            pending_scroll_keys: None,
            pending_settings: None,
            pending_interaction: Default::default(),
            reads: 0,
            writes: 0,
        }
    }

    /// Applies guest writes without restoring consumed input or overwriting native UI ownership.
    pub(super) fn accept(&mut self, transaction: Self, current_frame: bool, same_ui: bool) {
        if same_ui {
            self.pending_panel = transaction.pending_panel;
        }
        self.pending_clipboard = transaction.pending_clipboard;
        self.pending_settings = transaction.pending_settings;
        self.binding_writes.accept(transaction.binding_writes);
        self.pending_keys = transaction.pending_keys;
        self.pending_scroll_keys = transaction.pending_scroll_keys;
        if current_frame && same_ui {
            self.pending_open = transaction.pending_open;
            self.pending_interaction = transaction.pending_interaction;
            self.pointer.accept(transaction.pointer);
        }
    }

    /// Installs a catalog admitted in the current world and shows its panel.
    pub(super) fn admit_bundle(&mut self, bundle: Arc<ValidPanelBundle>) {
        self.bundle = Some(bundle);
        self.bundle_world_ended = false;
        self.restore_bundle_panel();
    }

    /// Starts a fresh guest from the admitted panel, whose world references work only in the
    /// world it was admitted to.
    pub(super) fn restore_bundle_panel(&mut self) {
        self.panel = self.bundle.as_ref().map(|bundle| {
            let mut panel = bundle.panel.clone();
            if self.bundle_world_ended {
                super::world_lifecycle::clear_surface_world(&mut panel.surface);
            }
            Arc::new(panel)
        });
    }

    /// Retains panel preferences while removing references into the departed world.
    pub(super) fn clear_world_projections(&mut self) {
        self.bundle_world_ended = true;
        self.pointer = Default::default();
        for panel in self
            .panel
            .iter_mut()
            .chain(self.pending_panel.iter_mut().flatten())
        {
            super::world_lifecycle::clear_surface_world(&mut Arc::make_mut(panel).surface);
        }
    }

    /// Discards failed guest writes while retaining committed preferences and native input.
    pub(super) fn rollback(&mut self) {
        let Self {
            pointer,
            frame: _,
            scroll: _,
            scroll_keys: _,
            bindings: _,
            binding_writes,
            text_events: _,
            field_events: _,
            in_frame_callback: _,
            fresh_press: _,
            clipboard_attempts: _,
            pending_clipboard,
            clipboard: _,
            panel: _,
            bundle: _,
            bundle_world_ended: _,
            open: _,
            open_requested: _,
            open_order: _,
            native_editing: _,
            native_editing_next: _,
            layout: _,
            press: _,
            keys: _,
            interaction: _,
            dirty_settings: _,
            settings: _,
            pending_panel,
            pending_open,
            pending_keys,
            pending_scroll_keys,
            pending_settings,
            pending_interaction,
            reads: _,
            writes: _,
        } = self;
        *pending_clipboard = None;
        pointer.rollback();
        binding_writes.rollback();
        *pending_panel = None;
        *pending_open = None;
        *pending_keys = None;
        *pending_scroll_keys = None;
        *pending_settings = None;
        *pending_interaction = InteractionOutput::default();
    }

    pub(super) fn settings(&self) -> &str {
        &self.settings
    }
    pub fn new(settings: String) -> Self {
        Self {
            pointer: Default::default(),
            frame: empty_controls(),
            scroll: crate::empty_scroll(),
            scroll_keys: Vec::new(),
            bindings: None,
            binding_writes: Default::default(),
            text_events: Vec::new(),
            field_events: Vec::new(),
            in_frame_callback: false,
            fresh_press: false,
            clipboard_attempts: 0,
            pending_clipboard: None,
            clipboard: None,
            panel: None,
            bundle: None,
            bundle_world_ended: false,
            open: false,
            open_requested: false,
            open_order: 0,
            native_editing: false,
            native_editing_next: false,
            layout: None,
            press: None,
            keys: Vec::new(),
            interaction: InteractionOutput::default(),
            dirty_settings: None,
            settings: Arc::new(settings),
            pending_panel: None,
            pending_open: None,
            pending_keys: None,
            pending_scroll_keys: None,
            pending_settings: None,
            pending_interaction: InteractionOutput::default(),
            reads: 0,
            writes: 0,
        }
    }

    /// Starts a callback's import budget without changing retained controls or pending output.
    pub(super) fn reset_budget(&mut self) {
        self.clipboard_attempts = 0;
        self.reads = 0;
        self.writes = 0;
    }

    pub fn begin_frame(&mut self) {
        self.in_frame_callback = false;
        self.reset_budget();
        self.frame = empty_controls();
        self.interaction = InteractionOutput::default();
        self.pending_interaction = InteractionOutput::default();
    }

    pub fn commit(&mut self) {
        if let Some(text) = self.pending_clipboard.take() {
            self.clipboard = Some(text);
        }
        self.pointer.commit();
        self.binding_writes.commit();
        if let Some(panel) = self.pending_panel.take() {
            self.panel = panel;
            if self.panel.is_none() {
                self.open = false;
            }
        }
        if let Some(open) = self.pending_open.take() {
            self.open = open && self.panel.is_some();
            if self.open {
                self.open_requested = true;
                self.open_order = crate::panel_order::next_panel_open_order();
            }
        }
        if let Some(keys) = self.pending_keys.take() {
            self.keys = keys;
        }
        if let Some(keys) = self.pending_scroll_keys.take() {
            self.scroll_keys = keys;
        }
        if let Some(settings) = self.pending_settings.take() {
            Arc::make_mut(&mut self.settings).clone_from(&settings);
            self.dirty_settings = Some(settings);
        }
        self.interaction = std::mem::take(&mut self.pending_interaction);
    }

    pub fn revoke(&mut self) {
        self.pointer = Default::default();
        self.fresh_press = false;
        self.pending_clipboard = None;
        self.clipboard = None;
        self.binding_writes = Default::default();
        self.text_events.clear();
        self.field_events.clear();
        self.in_frame_callback = false;
        self.panel = None;
        self.open = false;
        self.keys.clear();
        self.scroll_keys.clear();
        self.scroll = crate::empty_scroll();
        self.pending_panel = None;
        self.pending_open = None;
        self.pending_keys = None;
        self.pending_scroll_keys = None;
        self.pending_settings = None;
        self.pending_interaction = InteractionOutput::default();
        self.interaction = InteractionOutput::default();
        self.frame = empty_controls();
    }

    pub(super) fn budget(&mut self, read: bool) -> Result<()> {
        let count = if read {
            &mut self.reads
        } else {
            &mut self.writes
        };
        *count += 1;
        if *count > mod_api::MAX_IMPORT_WRITES {
            bail!("controls import budget exhausted");
        }
        Ok(())
    }

    /// Exposes committed native text only while a regular frame callback owns input.
    pub(super) fn begin_text_frame(&mut self) {
        self.in_frame_callback = true;
    }

    /// Keeps input for a deferred frame while preventing unrelated callbacks from reading it.
    pub(super) fn finish_text_frame(&mut self, deferred: bool) {
        self.in_frame_callback = false;
        self.fresh_press = false;
        if !deferred {
            self.text_events.clear();
            self.field_events.clear();
        }
    }
}

/// Admits an entire native batch before updating its retained values or pending input.
pub(super) fn queue_text_events(
    state: &mut State,
    events: Vec<ui::mod_panel::TextEvent>,
) -> Result<()> {
    ensure!(state.grants.controls, "controls capability denied");
    ensure!(
        events.len() <= ui::mod_panel::MAX_PANEL_EVENTS,
        "too many native text events"
    );
    if events.is_empty() {
        return Ok(());
    }
    let panel = state
        .controls
        .panel
        .as_mut()
        .context("native text events require a retained panel")?;
    let mut pending = state.controls.text_events.clone();
    for event in &events {
        pending.retain(|old| old.id != event.id);
        ensure!(
            pending.len() < ui::mod_panel::MAX_PANEL_EVENTS,
            "too many native text events"
        );
        pending.push(event.clone());
    }
    for event in &events {
        let Some(ui::mod_panel::Control::Text {
            min_chars,
            max_chars,
            ..
        }) = panel.controls.iter().find(|c| c.id() == event.id)
        else {
            bail!("native text event does not match a text control");
        };
        ui::mod_panel::validate_text_value(&event.value, *min_chars, *max_chars)
            .map_err(anyhow::Error::msg)?;
    }
    for event in &events {
        if let Some(ui::mod_panel::Control::Text { value, .. }) = Arc::make_mut(panel)
            .controls
            .iter_mut()
            .find(|c| c.id() == event.id)
        {
            value.clone_from(&event.value);
        }
    }
    state.controls.text_events = pending;
    Ok(())
}

/// Reads the native text batch without changing its stable view during this callback.
pub(super) fn read_text_events(
    state: &mut State,
) -> Result<Result<Vec<cinnabar::extension::input::TextEvent>, String>> {
    state.controls.budget(true)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    if !state.controls.in_frame_callback {
        return Ok(Ok(Vec::new()));
    }
    Ok(Ok(state
        .controls
        .text_events
        .iter()
        .map(|event| cinnabar::extension::input::TextEvent {
            id: event.id.clone(),
            value: event.value.clone(),
        })
        .collect()))
}

fn key_valid(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= mod_api::MAX_CONTROL_KEY_BYTES
        && key.bytes().all(|c| c.is_ascii_alphanumeric())
}

pub(super) fn validate_frame(frame: &ControlFrame) -> Result<()> {
    ensure!(
        frame.seconds.is_finite() && (0.0..=1.0).contains(&frame.seconds),
        "invalid controls frame duration"
    );
    ensure!(
        frame.keys_pressed.len() <= mod_api::MAX_CONTROL_KEYS
            && frame.keys_pressed.iter().all(|key| key_valid(key))
            && frame.keys_held.len() <= mod_api::MAX_CONTROL_KEYS
            && frame.keys_held.iter().all(|key| key_valid(key))
            && frame.keys_admitted.len() <= mod_api::MAX_CONTROL_KEYS
            && frame.keys_admitted.iter().all(|key| key_valid(key)),
        "invalid controls key edges"
    );
    ensure!(
        frame.events.len() <= ui::mod_panel::MAX_PANEL_EVENTS
            && frame.events.iter().all(|event| !event.id.is_empty()
                && event.id.len() <= ui::mod_panel::MAX_PANEL_ID_BYTES
                && event
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
                && event.value.is_finite()),
        "invalid panel events"
    );
    ensure!(
        frame
            .pointer
            .is_none_or(|(x, y)| x.is_finite() && y.is_finite())
            && frame.wheel.is_finite(),
        "invalid panel pointer"
    );
    Ok(())
}

pub(super) fn read(state: &mut State) -> Result<Result<ControlFrame, String>> {
    state.controls.budget(true)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    Ok(Ok(state.controls.frame.clone()))
}

/// Imports only requested current keys and events without changing native input ownership.
pub(super) fn read_selected(
    state: &mut State,
    selection: cinnabar::extension::input::Selection,
) -> Result<Result<ControlFrame, String>> {
    state.controls.budget(true)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    if ![
        selection.keys_pressed.as_deref(),
        selection.keys_held.as_deref(),
        selection.keys_admitted.as_deref(),
    ]
    .into_iter()
    .all(|names| {
        names.is_none_or(|names| {
            names.len() <= mod_api::MAX_CONTROL_KEYS && names.iter().all(|key| key_valid(key))
        })
    }) {
        return Ok(Err("invalid controls selection".into()));
    }
    let frame = &state.controls.frame;
    Ok(Ok(ControlFrame {
        seconds: frame.seconds,
        focused: frame.focused,
        gameplay: frame.gameplay,
        panel_open: frame.panel_open,
        keys_pressed: selected_keys(&frame.keys_pressed, selection.keys_pressed.as_deref()),
        keys_held: selected_keys(&frame.keys_held, selection.keys_held.as_deref()),
        keys_admitted: selected_keys(&frame.keys_admitted, selection.keys_admitted.as_deref()),
        events: if selection.events {
            frame.events.clone()
        } else {
            Vec::new()
        },
        pointer: frame.pointer,
        wheel: frame.wheel,
    }))
}

/// Retains matching physical key observations in their original native order.
fn selected_keys(keys: &[String], selection: Option<&[String]>) -> Vec<String> {
    let Some(names) = selection else {
        return keys.to_vec();
    };
    keys.iter()
        .filter(|key| names.contains(*key))
        .cloned()
        .collect()
}

pub(super) fn reserve(state: &mut State, keys: Vec<String>) -> Result<Result<(), String>> {
    state.controls.budget(false)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    if keys.len() > mod_api::MAX_CONTROL_KEYS || !keys.iter().all(|key| key_valid(key)) {
        return Ok(Err("invalid reserved key list".into()));
    }
    let mut keys = keys;
    keys.sort();
    keys.dedup();
    state.controls.pending_keys = Some(keys);
    Ok(Ok(()))
}

/// Reads the native frame without changing its value or legacy controls ABI.
pub(super) fn read_scroll(state: &mut State) -> Result<Result<crate::ScrollFrame, String>> {
    state.controls.budget(true)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    Ok(Ok(
        if state.controls.in_frame_callback
            && state.controls.frame.focused
            && !state.controls.frame.panel_open
        {
            state.controls.scroll
        } else {
            crate::empty_scroll()
        },
    ))
}

/// Stages a physical chord; revocation and callback failure discard it with other controls.
pub(super) fn reserve_scroll(
    state: &mut State,
    mut keys: Vec<String>,
) -> Result<Result<(), String>> {
    state.controls.budget(false)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    if keys.len() > mod_api::MAX_CONTROL_KEYS || !keys.iter().all(|key| key_valid(key)) {
        return Ok(Err("invalid scroll key list".into()));
    }
    keys.sort();
    keys.dedup();
    state.controls.pending_scroll_keys = Some(keys);
    Ok(Ok(()))
}

impl State {
    /// Stages visibility after authority and retained-content validation.
    fn request_panel_open(&mut self, open: bool) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.controls {
            return Ok(Err("controls capability denied".into()));
        }
        let present = self
            .controls
            .pending_panel
            .as_ref()
            .map_or(self.controls.panel.is_some(), |p| p.is_some());
        if open && !present {
            return Ok(Err("opening requires a panel".into()));
        }
        self.controls.pending_open = Some(open);
        Ok(Ok(()))
    }
}

impl cinnabar::extension::panel::Host for State {
    fn open(&mut self) -> Result<Result<(), String>> {
        self.request_panel_open(true)
    }
    fn close(&mut self) -> Result<Result<(), String>> {
        self.request_panel_open(false)
    }
    fn toggle(&mut self) -> Result<Result<(), String>> {
        let open = self.controls.pending_open.unwrap_or(self.controls.open);
        self.request_panel_open(!open)
    }
    fn set_content(&mut self, json: String) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.controls {
            return Ok(Err("controls capability denied".into()));
        }
        if json.len() > MAX_PANEL_BYTES {
            return Ok(Err("panel exceeds byte limit".into()));
        }
        if json.is_empty() {
            self.controls.pending_panel = Some(None);
            return Ok(Ok(()));
        }
        let panel = match serde_json::from_str::<Panel>(&json).and_then(|panel| {
            panel
                .validate()
                .map(|()| panel)
                .map_err(serde::de::Error::custom)
        }) {
            Ok(panel) => panel,
            Err(error) => return Ok(Err(format!("invalid mod panel: {error}"))),
        };
        if let Err(error) = super::hud::surface::actor_authority(self, &panel.surface) {
            return Ok(Err(error));
        }
        self.controls.pending_panel = Some(Some(Arc::new(panel)));
        Ok(Ok(()))
    }

    fn update_content(&mut self, json: String) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.controls {
            return Ok(Err("controls capability denied".into()));
        }
        let current = self
            .controls
            .pending_panel
            .as_ref()
            .map_or(self.controls.panel.as_ref(), Option::as_ref);
        let Some(current) = current else {
            return Ok(Err("panel update requires retained content".into()));
        };
        if let Some(bundle) = &self.controls.bundle
            && !bundle.matches_schema(current)
        {
            return Ok(Err(
                "panel update schema differs from the registered bundle".into(),
            ));
        }
        match PanelPatch::parse(&json)
            .and_then(|patch| match &self.controls.bundle {
                Some(bundle) => patch.apply_bundle(current, bundle),
                None => patch.apply(current, &std::collections::BTreeMap::new()),
            })
            .and_then(|panel| {
                super::hud::surface::actor_authority(self, &panel.surface).map(|()| panel)
            }) {
            Ok(panel) => {
                self.controls.pending_panel = Some(Some(Arc::new(panel)));
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(format!("invalid panel update: {error}"))),
        }
    }

    fn read_layout(&mut self) -> Result<Option<cinnabar::extension::panel::PanelLayout>> {
        Ok(self
            .controls
            .layout
            .filter(|_| self.grants.controls && self.controls.open)
            .map(|layout| cinnabar::extension::panel::PanelLayout {
                width: layout.size[0],
                height: layout.size[1],
                scale: layout.scale,
                offset: (layout.offset[0], layout.offset[1]),
            }))
    }

    fn read_press(&mut self) -> Result<Option<cinnabar::extension::panel::PanelPress>> {
        Ok(self
            .controls
            .press
            .as_ref()
            .filter(|_| self.grants.controls && self.controls.open)
            .map(|press| cinnabar::extension::panel::PanelPress {
                id: press.id.clone(),
                x: press.rect[0],
                y: press.rect[1],
                width: press.rect[2],
                height: press.rect[3],
                held: press.held,
                to_local: {
                    let [a, b, c, d, e, f] = press.to_local;
                    cinnabar::extension::panel::LocalMap { a, b, c, d, e, f }
                },
            }))
    }
}

impl cinnabar::extension::settings::Host for State {
    fn load(&mut self) -> Result<Result<String, String>> {
        self.controls.budget(true)?;
        if !self.grants.settings {
            return Ok(Err("settings capability denied".into()));
        }
        Ok(Ok(self
            .controls
            .pending_settings
            .as_ref()
            .unwrap_or(&self.controls.settings)
            .clone()))
    }

    fn save(&mut self, json: String) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.settings {
            return Ok(Err("settings capability denied".into()));
        }
        if json.len() > mod_api::MAX_SETTINGS_BYTES
            || !serde_json::from_str::<serde_json::Value>(&json)
                .is_ok_and(|value| value.is_object())
        {
            return Ok(Err("settings must be a bounded JSON object".into()));
        }
        self.controls.pending_settings = Some(json);
        Ok(Ok(()))
    }
}

impl State {
    pub(super) fn set_reach(&mut self, blocks: Option<f32>) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.interaction {
            return Ok(Err("interaction capability denied".into()));
        }
        if blocks.is_some_and(|blocks| {
            !blocks.is_finite() || !(0.0..=mod_api::MAX_ENTITY_REACH_BLOCKS).contains(&blocks)
        }) {
            return Ok(Err("attack reach exceeds local range limit".into()));
        }
        if blocks.is_some() && self.snapshot.is_none() {
            return Ok(Err("attack reach requires a current gameplay frame".into()));
        }
        self.controls.pending_interaction.attack_reach = blocks;
        Ok(Ok(()))
    }

    pub(super) fn pulse_attack(&mut self) -> Result<Result<(), String>> {
        self.controls.budget(false)?;
        if !self.grants.interaction {
            return Ok(Err("interaction capability denied".into()));
        }
        if !self
            .snapshot
            .as_ref()
            .is_some_and(|frame| frame.attack_held)
        {
            return Ok(Err(
                "attack pulse requires a held current gameplay attack".into()
            ));
        }
        self.controls.pending_interaction.attack_pulse = true;
        Ok(Ok(()))
    }
}

#[cfg(test)]
#[path = "controls_collection_reveal_tests.rs"]
mod collection_reveal_tests;
#[cfg(test)]
#[path = "controls_tests.rs"]
mod tests;

/// Admits a batch transactionally, retaining new values independently of deferred delivery history.
pub(super) fn queue_field_events(
    state: &mut State,
    events: Vec<ui::mod_panel::FieldEvent>,
) -> Result<()> {
    use ui::mod_panel::{Control, FieldEvent, MAX_PANEL_EVENTS};
    ensure!(state.grants.controls, "controls capability denied");
    if events.is_empty() {
        return Ok(());
    }
    let panel = state
        .controls
        .panel
        .as_mut()
        .context("native field events require a retained panel")?;
    for event in &events {
        let id = match event {
            FieldEvent::Change(e) | FieldEvent::Submit(e) => &e.id,
            FieldEvent::Key(e) => &e.id,
        };
        let Some(Control::Text {
            min_chars,
            max_chars,
            live,
            navigation_keys,
            ..
        }) = panel.controls.iter().find(|c| c.id() == id)
        else {
            bail!("native field event does not match a text control");
        };
        match event {
            FieldEvent::Change(e) => {
                ensure!(*live, "native change event requires a live field");
                ui::mod_panel::validate_text_value(&e.value, 0, *max_chars)
                    .map_err(anyhow::Error::msg)?;
            }
            FieldEvent::Submit(e) => {
                ui::mod_panel::validate_text_value(&e.value, *min_chars, *max_chars)
                    .map_err(anyhow::Error::msg)?;
            }
            FieldEvent::Key(e) => {
                ensure!(
                    *navigation_keys && ui::mod_panel::is_field_navigation_key(&e.key),
                    "invalid native field navigation key"
                );
            }
        }
    }
    let mut pending = state.controls.field_events.clone();
    for event in &events {
        if let FieldEvent::Change(next) = event {
            pending.retain(|old| !matches!(old, FieldEvent::Change(old) if old.id == next.id));
        }
        ensure!(
            pending.len() < MAX_PANEL_EVENTS,
            "too many native field events"
        );
        pending.push(event.clone());
    }
    for event in &events {
        if let FieldEvent::Change(e) | FieldEvent::Submit(e) = event
            && let Some(Control::Text {
                value,
                min_chars,
                max_chars,
                ..
            }) = Arc::make_mut(panel)
                .controls
                .iter_mut()
                .find(|c| c.id() == e.id)
            && ui::mod_panel::validate_text_value(&e.value, *min_chars, *max_chars).is_ok()
        {
            value.clone_from(&e.value);
        }
    }
    state.controls.field_events = pending;
    Ok(())
}

/// Exposes one stable field batch only in a regular frame callback with controls authority.
pub(super) fn read_field_events(
    state: &mut State,
) -> Result<Result<Vec<cinnabar::extension::input::FieldEvent>, String>> {
    use cinnabar::extension::input as abi;
    use ui::mod_panel::FieldEvent;
    state.controls.budget(true)?;
    if !state.grants.controls {
        return Ok(Err("controls capability denied".into()));
    }
    if !state.controls.in_frame_callback {
        return Ok(Ok(Vec::new()));
    }
    Ok(Ok(state
        .controls
        .field_events
        .iter()
        .map(|event| match event {
            FieldEvent::Change(e) => abi::FieldEvent::Change(abi::TextEvent {
                id: e.id.clone(),
                value: e.value.clone(),
            }),
            FieldEvent::Submit(e) => abi::FieldEvent::Submit(abi::TextEvent {
                id: e.id.clone(),
                value: e.value.clone(),
            }),
            FieldEvent::Key(e) => abi::FieldEvent::Key(abi::FieldKey {
                id: e.id.clone(),
                key: e.key.clone(),
                shift: e.modifiers.shift,
                control: e.modifiers.control,
                alt: e.modifiers.alt,
                super_key: e.modifiers.super_key,
            }),
        })
        .collect()))
}

#[cfg(test)]
#[path = "controls_admission_tests.rs"]
mod admission_tests;

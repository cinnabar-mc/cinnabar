//! Native input imports and admission for text edits owned by one component.

use super::{Instance, State, cinnabar, controls};
use anyhow::Result;

impl cinnabar::extension::input::Host for State {
    /// Only an owner-routed gesture in this invocation can replace clipboard text.
    fn write_clipboard(&mut self, text: String) -> Result<Result<(), String>> {
        self.charge()?;
        let controls = &mut self.controls;
        controls.clipboard_attempts += 1;
        Ok(
            if controls.clipboard_attempts > mod_api::MAX_CLIPBOARD_WRITES {
                Err("clipboard write limit exceeded".into())
            } else if !self.grants.controls {
                Err("controls capability denied".into())
            } else if !controls.in_frame_callback
                || !(controls.fresh_press
                    || controls
                        .field_events
                        .iter()
                        .any(|event| matches!(event, ui::mod_panel::FieldEvent::Submit(_))))
            {
                Err(
                    "clipboard requires a panel press or field submission in this frame callback"
                        .into(),
                )
            } else if text.len() > mod_api::MAX_CLIPBOARD_BYTES {
                Err("clipboard text too long".into())
            } else if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
            {
                Err("unsupported clipboard control character".into())
            } else {
                controls.pending_clipboard = Some(text);
                Ok(())
            },
        )
    }

    /// Exposes only the current container identity under controls authority.
    fn read_container_screen(&mut self) -> Result<Result<Option<String>, String>> {
        self.charge()?;
        Ok(if self.grants.controls {
            Ok(self.controls.pointer.screen.clone())
        } else {
            Err("controls permission denied".into())
        })
    }
    /// Stages a bounded local pointer request for the observed container.
    fn position_pointer(&mut self, x: f32, y: f32) -> Result<Result<(), String>> {
        self.charge()?;
        Ok(if self.grants.controls {
            self.controls.pointer.stage(x, y)
        } else {
            Err("controls permission denied".into())
        })
    }

    /// Keeps native text payloads separate from the existing numeric event ABI.
    fn read_text_events(
        &mut self,
    ) -> Result<Result<Vec<cinnabar::extension::input::TextEvent>, String>> {
        controls::read_text_events(self)
    }
    /// Reads the same stable additive field batch throughout a frame callback.
    fn read_field_events(
        &mut self,
    ) -> Result<Result<Vec<cinnabar::extension::input::FieldEvent>, String>> {
        controls::read_field_events(self)
    }
    /// Reads only the host's one-frame action edge, never raw keyboard state.
    fn demo_pressed(&mut self) -> Result<bool> {
        Ok(self.pressed)
    }

    fn read_bindings(
        &mut self,
        after: Option<u64>,
        offset: u32,
        limit: u32,
    ) -> Result<Result<Option<crate::InputBindings>, String>> {
        super::input_bindings::read(self, after, offset, limit)
    }

    fn write_binding(
        &mut self,
        action: String,
        change: cinnabar::extension::input::BindingChange,
    ) -> Result<Result<(), String>> {
        super::input_bindings::write(self, action, change)
    }

    fn read_controls(&mut self) -> Result<Result<crate::ControlFrame, String>> {
        controls::read(self)
    }

    fn read_selected_controls(
        &mut self,
        selection: cinnabar::extension::input::Selection,
    ) -> Result<Result<crate::ControlFrame, String>> {
        controls::read_selected(self, selection)
    }

    fn reserve_keys(&mut self, keys: Vec<String>) -> Result<Result<(), String>> {
        controls::reserve(self, keys)
    }

    fn read_scroll(&mut self) -> Result<Result<crate::ScrollFrame, String>> {
        controls::read_scroll(self)
    }

    fn reserve_scroll(&mut self, keys: Vec<String>) -> Result<Result<(), String>> {
        controls::reserve_scroll(self, keys)
    }

    /// Reports native editor ownership of this frame's keys under controls authority.
    fn read_native_editing(&mut self) -> Result<Result<bool, String>> {
        self.charge()?;
        Ok(if self.grants.controls {
            Ok(self.controls.native_editing)
        } else {
            Err("controls permission denied".into())
        })
    }
}

impl crate::ModHost {
    /// Drains the successful callback's write once, discarding it on loss of authority.
    pub fn take_clipboard_write(&mut self) -> Option<String> {
        let text = self.instance.store.data_mut().controls.clipboard.take();
        text.filter(|_| self.is_active() && self.grants().controls)
    }
}

impl Instance {
    pub(crate) fn scroll_capture_keys(&self) -> &[String] {
        &self.store.data().controls.scroll_keys
    }

    pub(crate) fn observe_scroll(&mut self, scroll: crate::ScrollFrame) {
        let allowed = self.is_active()
            && self.store.data().grants.controls
            && [scroll.line_x, scroll.line_y, scroll.pixel_x, scroll.pixel_y]
                .iter()
                .all(|v| v.is_finite());
        self.store.data_mut().controls.scroll = if allowed {
            scroll
        } else {
            crate::empty_scroll()
        };
    }
}

impl Instance {
    /// Records whether a native editor on this instance's open panel owns the next frame's
    /// keys; the value applies once that frame's controls are staged.
    pub(crate) fn set_native_editing(&mut self, editing: bool) {
        self.store.data_mut().controls.native_editing_next = editing;
    }

    /// Retains native committed text while a callback is deferred, without granting guest writes.
    pub(crate) fn queue_text_events(
        &mut self,
        events: Vec<ui::mod_panel::TextEvent>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.is_active(),
            "native text events require an active component"
        );
        let changed = !events.is_empty();
        controls::queue_text_events(self.store.data_mut(), events)?;
        if changed {
            self.ui_generation = self.ui_generation.wrapping_add(1);
        }
        Ok(())
    }
}

impl Instance {
    /// Admits bounded live field input only for an active component.
    pub(crate) fn queue_field_events(
        &mut self,
        events: Vec<ui::mod_panel::FieldEvent>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.is_active(),
            "native field events require an active component"
        );
        let changed = !events.is_empty();
        controls::queue_field_events(self.store.data_mut(), events)?;
        if changed {
            self.ui_generation = self.ui_generation.wrapping_add(1);
        }
        if self.continuation.is_some() {
            // Values are current state; submit and navigation keys are expired input edges.
            self.store
                .data_mut()
                .controls
                .field_events
                .retain(|event| matches!(event, ui::mod_panel::FieldEvent::Change(_)));
        }
        Ok(())
    }
}

/// Transactional one-shot output scoped to the currently observed container.
#[derive(Default)]
pub(crate) struct PointerState {
    screen: Option<String>,
    available: bool,
    pending: Option<[f32; 2]>,
    committed: Option<[f32; 2]>,
}
impl PointerState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            screen: self.screen.clone(),
            available: self.available,
            pending: None,
            committed: None,
        }
    }

    /// Transfers a request only while the native container and pointer owner still agree.
    pub(super) fn accept(&mut self, transaction: Self) {
        if self.available && self.screen == transaction.screen {
            self.pending = transaction.pending;
        }
    }

    /// Reconciles input ownership before each callback and invalidates departed requests.
    fn observe(&mut self, screen: Option<&str>, available: bool) {
        if self.screen.as_deref() != screen || !available {
            self.screen = screen.map(str::to_owned);
            self.pending = None;
            self.committed = None;
        }
        self.available = available;
    }
    /// Accepts finite normalized positions only while a container owns focused input.
    fn stage(&mut self, x: f32, y: f32) -> Result<(), String> {
        if self.screen.is_none() || !self.available {
            return Err("no focused container".into());
        }
        if ![x, y]
            .into_iter()
            .all(|v| v.is_finite() && (0.0..=1.0).contains(&v))
        {
            return Err("pointer position must be normalized".into());
        }
        self.pending = Some([x, y]);
        Ok(())
    }
    /// Publishes only successful callback output, retaining unconsumed requests.
    pub(crate) fn commit(&mut self) {
        if let Some(point) = self.pending.take() {
            self.committed = Some(point);
        }
    }
    /// Drops output staged by a failed callback.
    pub(crate) fn rollback(&mut self) {
        self.pending = None;
    }
}
impl crate::ModHost {
    /// Supplies the open container identity and native pointer eligibility independently of packages.
    pub fn observe_container_screen(&mut self, screen: Option<&str>, pointer_available: bool) {
        self.instance
            .store
            .data_mut()
            .controls
            .pointer
            .observe(screen, pointer_available);
    }
    /// Consumes one successful pointer request; inactive or revoked mods cannot move it.
    pub fn take_pointer_position(&mut self) -> Option<[f32; 2]> {
        let allowed = self.is_active() && self.grants().controls;
        self.instance
            .store
            .data_mut()
            .controls
            .pointer
            .committed
            .take()
            .filter(|_| allowed)
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::{PointerState, State, cinnabar};
    use cinnabar::extension::input::Host;
    /// Both observation and writes require controls authority, even with an observed screen.
    #[test]
    fn pointer_imports_require_controls() {
        let mut state = State::new(
            crate::ModGrants::default(),
            String::new(),
            Default::default(),
        );
        state
            .controls
            .pointer
            .observe(Some("container.example"), true);
        assert!(state.read_container_screen().unwrap().is_err());
        assert!(state.position_pointer(0.25, 0.75).unwrap().is_err());
        state.grants.controls = true;
        assert_eq!(
            state.read_container_screen().unwrap().unwrap().as_deref(),
            Some("container.example")
        );
        state.position_pointer(0.25, 0.75).unwrap().unwrap();
        state.controls.commit();
        assert_eq!(state.controls.pointer.committed, Some([0.25, 0.75]));
        state.controls.revoke();
        assert!(state.controls.pointer.committed.is_none());
    }

    /// Pointer requests are bounded, transactional, consumed once and scoped to a screen.
    #[test]
    fn pointer_request_lifecycle() {
        let mut state = PointerState::default();
        assert!(state.stage(0.5, 0.5).is_err());
        state.observe(Some("container.example"), true);
        for point in [
            [f32::NAN, 0.5],
            [0.5, f32::INFINITY],
            [-0.1, 0.5],
            [0.5, 1.1],
        ] {
            assert!(state.stage(point[0], point[1]).is_err());
        }
        state.stage(0.25, 0.75).unwrap();
        assert!(state.committed.is_none());
        state.rollback();
        state.commit();
        assert!(state.committed.is_none());
        state.stage(0.25, 0.75).unwrap();
        state.commit();
        assert_eq!(state.committed.take(), Some([0.25, 0.75]));
        assert!(state.committed.take().is_none());
        state.stage(0.5, 0.5).unwrap();
        state.commit();
        state.observe(Some("container.example"), false);
        assert!(state.committed.is_none());
        assert!(state.stage(0.5, 0.5).is_err());
        assert_eq!(state.screen.as_deref(), Some("container.example"));
        state.observe(None, false);
        assert!(state.committed.is_none());
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::{State, cinnabar::extension::input::Host};
    use ui::mod_panel::{FieldEvent, TextEvent};

    /// Starts a frame with a native field submission on this host.
    fn submitted() -> State {
        let mut state = State::new(Default::default(), String::new(), Default::default());
        state.grants.controls = true;
        state.controls.begin_text_frame();
        state
            .controls
            .field_events
            .push(FieldEvent::Submit(TextEvent {
                id: "field".into(),
                value: "value".into(),
            }));
        state
    }

    #[test]
    fn clipboard_requires_controls_and_a_fresh_owned_gesture() {
        let mut state = submitted();
        state.grants.controls = false;
        assert!(
            state
                .write_clipboard("x".into())
                .unwrap()
                .unwrap_err()
                .contains("denied")
        );
        state.grants.controls = true;
        state.controls.finish_text_frame(true);
        state.begin_callback();
        assert!(state.write_clipboard("x".into()).unwrap().is_err());
        state.controls.begin_text_frame();
        state.controls.field_events.clear();
        state
            .controls
            .field_events
            .push(FieldEvent::Change(TextEvent {
                id: "field".into(),
                value: "value".into(),
            }));
        state.controls.frame.events.push(crate::ControlEvent {
            id: "click".into(),
            value: 1.,
        });
        state.begin_callback();
        assert!(
            state
                .write_clipboard("x".into())
                .unwrap()
                .unwrap_err()
                .contains("panel press")
        );
        state.controls.fresh_press = true;
        let mut frozen = state.frame_transaction();
        frozen.begin_callback();
        state.controls.finish_text_frame(false);
        frozen.write_clipboard("first".into()).unwrap().unwrap();
        assert!(frozen.write_clipboard("second".into()).unwrap().is_err());
        state.accept_frame(frozen, false, false, 0);
        assert!(state.controls.clipboard.is_none());
        state.controls.commit();
        assert_eq!(state.controls.clipboard.take().as_deref(), Some("first"));
        state.controls.begin_text_frame();
        state.begin_callback();
        assert!(state.write_clipboard("x".into()).unwrap().is_err());
    }

    #[test]
    fn clipboard_bounds_rollback_and_revocation() {
        let mut state = submitted();
        let limit = "é".repeat(mod_api::MAX_CLIPBOARD_BYTES / 2);
        for bad in [format!("{limit}x"), "x\0".into(), "\u{85}".into()] {
            state.begin_callback();
            assert!(state.write_clipboard(bad).unwrap().is_err());
            assert!(state.write_clipboard("retry".into()).unwrap().is_err());
        }
        state.begin_callback();
        state.write_clipboard(limit).unwrap().unwrap();
        state.controls.rollback();
        state.controls.commit();
        assert!(state.controls.clipboard.is_none());
        state.begin_callback();
        state.write_clipboard("a\tb\r\nc".into()).unwrap().unwrap();
        state.controls.commit();
        assert_eq!(state.controls.clipboard.as_deref(), Some("a\tb\r\nc"));
        state.controls.revoke();
        assert!(state.controls.clipboard.is_none());
    }
}

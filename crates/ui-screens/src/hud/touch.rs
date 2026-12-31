//! Touches on the HUD's own controls. A resource pack may restyle or add buttons and toggles, so
//! each press goes through its control's button mappings, as on any other screen.

use json_ui::{
    ButtonEvent, ButtonInput, Dispatcher, HitKind, HitRegion, InputMode, Mapping, MappingType,
    PointerInput, ScreenEvent, ViewState, vanilla::Button,
};
use protocol::HOTBAR_SLOT_COUNT;
use std::collections::HashMap;

/// The buttons that select a fixed hotbar slot, in slot order.
const SLOT_BUTTONS: [Button; HOTBAR_SLOT_COUNT as usize] = [
    Button::Slot1,
    Button::Slot2,
    Button::Slot3,
    Button::Slot4,
    Button::Slot5,
    Button::Slot6,
    Button::Slot7,
    Button::Slot8,
    Button::Slot9,
];

/// What pressing a HUD button asks of the game.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudAction {
    SelectSlot(u8),
    PreviousSlot,
    NextSlot,
    OpenInventory,
}

impl HudAction {
    /// The first press mapping that accepts touch may follow a gamepad-only mapping.
    pub fn of(region: &HitRegion) -> Option<Self> {
        let mapping = region.input.mappings.iter().find(|mapping| {
            mapping.from == Button::MenuSelect.as_str()
                && mapping.kind == MappingType::Pressed
                && mapping.input_mode_condition.admits(InputMode::Touch)
        })?;
        Self::from_mapping(region, mapping)
    }

    /// Global mappings can share a slot's target even when the finger is on another control.
    pub fn on_release(button: &ButtonEvent) -> Option<Self> {
        if !button.interacted
            || !matches!(
                button.mapping_type,
                Some(MappingType::Pressed | MappingType::DoublePressed)
            )
            || button.from != Button::MenuSelect.as_str()
        {
            return None;
        }
        Self::mapped(
            &button.id,
            button.collection.as_ref().and(button.collection_index),
        )
    }

    /// A direct hotbar press takes priority over its global mapping. A slot listening
    /// outside its bounds must not take another control's tap.
    fn accepts_mapping(hit: &HitRegion, mapping: &Mapping, targeted: bool) -> bool {
        match mapping.kind {
            MappingType::Global => !targeted,
            MappingType::Pressed | MappingType::DoublePressed if mapping.ignore_input_scope => {
                targeted || Self::from_mapping(hit, mapping).is_none()
            }
            _ => true,
        }
    }

    /// Resolves a control's mapping using its collection binding.
    fn from_mapping(hit: &HitRegion, mapping: &Mapping) -> Option<Self> {
        Self::mapped(
            &mapping.to,
            hit.collection.as_ref().and(hit.collection_index),
        )
    }

    /// Resolves a mapped target and its bound collection index.
    fn mapped(target: &str, index: Option<usize>) -> Option<Self> {
        let is = |button: Button| target == button.as_str();
        if is(Button::HotbarInventoryButton) {
            return Some(Self::OpenInventory);
        }
        if is(Button::HotbarInventoryLeft) {
            return Some(Self::PreviousSlot);
        }
        if is(Button::HotbarInventoryRight) {
            return Some(Self::NextSlot);
        }
        let slot = if is(Button::HotbarSelect) {
            // The slot is the button's `collection_details` index; without that binding it has none.
            index.filter(|slot| *slot < SLOT_BUTTONS.len())
        } else {
            SLOT_BUTTONS.iter().position(|button| is(*button))
        };
        slot.and_then(|slot| u8::try_from(slot).ok())
            .map(Self::SelectSlot)
    }
}

/// The topmost enabled control under `point` that takes a press.
pub fn press_target(hits: &[HitRegion], point: [f64; 2]) -> Option<&HitRegion> {
    hits.iter()
        .rev()
        .filter(|hit| hit.kind == HitKind::Modal || (hit.enabled && hit.pressed.is_some()))
        .find(|hit| hit.contains(point))
        .filter(|hit| hit.kind != HitKind::Modal)
}

/// One step of a finger on the HUD.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudTouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

/// A finger's step at `point`, in the HUD's virtual pixels.
#[derive(Clone, Copy, Debug)]
pub struct HudContact {
    pub finger: u64,
    pub phase: HudTouchPhase,
    pub point: [f64; 2],
    /// Seconds on the app clock.
    pub now: f64,
}

/// What a contact did to the HUD.
#[derive(Debug, Default)]
pub struct HudTouched {
    pub events: Vec<ScreenEvent>,
    /// Whether the HUD now draws or binds differently.
    pub changed: bool,
}

/// The HUD controls' interaction state, kept between frames.
#[derive(Default)]
pub(super) struct HudTouch {
    pub(super) view: ViewState,
    dispatcher: Dispatcher,
    /// Only the newest finger drives the HUD's visible pointer.
    pointer: Option<HudPress>,
    /// Displaced hotbar presses still need their original mapping state at release.
    held_hotbar: HashMap<u64, Dispatcher>,
}

struct HudPress {
    finger: u64,
    hotbar: bool,
}

impl HudTouch {
    /// Passes `contact` to the controls laid out as `hits`. Fingers that did not press one are
    /// ignored.
    pub(super) fn apply(&mut self, hits: &[HitRegion], contact: HudContact) -> HudTouched {
        let HudContact { finger, phase, .. } = contact;
        if matches!(phase, HudTouchPhase::Down | HudTouchPhase::Cancel) {
            self.held_hotbar.remove(&finger);
        }
        if phase == HudTouchPhase::Down {
            let Some(hit) = press_target(hits, contact.point) else {
                return HudTouched::default();
            };
            let hotbar = HudAction::of(hit).is_some();
            let press = HudPress { finger, hotbar };
            if let Some(old) = self.pointer.replace(press)
                && old.hotbar
                && old.finger != finger
            {
                self.dispatcher
                    .swap_pointer(self.held_hotbar.entry(old.finger).or_default());
            }
            self.dispatcher.set_touch_target(hotbar.then_some(hit));
        } else if self
            .pointer
            .as_ref()
            .is_none_or(|press| press.finger != finger)
        {
            if phase == HudTouchPhase::Up
                && let Some(mut dispatcher) = self.held_hotbar.remove(&finger)
            {
                // Finish this mapping without taking the visible pointer back.
                self.dispatcher.swap_pointer(&mut dispatcher);
                let pointer = self.pointer.take();
                let view = std::mem::take(&mut self.view);
                let events = self.dispatch(hits, contact);
                self.view = view;
                self.pointer = pointer;
                self.dispatcher.swap_pointer(&mut dispatcher);
                return HudTouched {
                    events,
                    changed: false,
                };
            }
            return HudTouched::default();
        }
        if phase == HudTouchPhase::Cancel {
            return HudTouched {
                changed: self.cancel_pointer(),
                ..HudTouched::default()
            };
        }
        let before = self.view.clone();
        let events = self.dispatch(hits, contact);
        HudTouched {
            events,
            changed: !self.view.same_drawing(&before),
        }
    }

    /// Sends a captured touch through the same mapping on both edges.
    fn dispatch(&mut self, hits: &[HitRegion], contact: HudContact) -> Vec<ScreenEvent> {
        let HudContact {
            phase, point, now, ..
        } = contact;
        let mut events = self.point_at(hits, Some(point), now);
        if phase != HudTouchPhase::Move {
            let edge = ButtonInput {
                id: Button::MenuSelect.as_str(),
                down: phase == HudTouchPhase::Down,
                point: Some(point),
                mode: InputMode::Touch,
                now,
            };
            let dispatch = self.dispatcher.button_with_mapping_filter(
                hits,
                &mut self.view,
                edge,
                HudAction::accepts_mapping,
            );
            events.extend(dispatch.events);
        }
        if phase == HudTouchPhase::Up {
            self.pointer = None;
            events.extend(self.point_at(hits, None, now));
        }
        events
    }

    /// Cancels the HUD's held presses when gameplay loses its touches.
    pub(super) fn cancel(&mut self) -> bool {
        self.held_hotbar.clear();
        self.cancel_pointer()
    }

    /// Releases the visible pointer without affecting other fingers.
    fn cancel_pointer(&mut self) -> bool {
        if self.pointer.take().is_none() {
            return false;
        }
        // The dispatcher also holds the press, which a later release would complete.
        self.dispatcher.swap_pointer(&mut Dispatcher::default());
        self.view.hovered.take().is_some() | self.view.pressed.take().is_some()
    }

    /// Moves the HUD's pointer, returning what hovering raised.
    fn point_at(
        &mut self,
        hits: &[HitRegion],
        point: Option<[f64; 2]>,
        now: f64,
    ) -> Vec<ScreenEvent> {
        let pointer = PointerInput {
            point,
            held: point.is_some(),
            mode: InputMode::Touch,
            now,
        };
        self.dispatcher
            .pointer(hits, &mut self.view, pointer)
            .events
    }
}

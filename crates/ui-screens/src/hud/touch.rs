//! Touches on the HUD's own controls. A resource pack may restyle or add buttons and toggles, so
//! each press goes through its control's button mappings, as on any other screen.

use json_ui::{
    ButtonInput, Dispatcher, HitKind, HitRegion, InputMode, PointerInput, ScreenEvent, ViewState,
    vanilla::Button,
};
use protocol::HOTBAR_SLOT_COUNT;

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
    /// The action `region`'s press maps to; `None` for a button the game does not answer.
    pub fn of(region: &HitRegion) -> Option<Self> {
        let pressed = region.pressed.as_deref()?;
        let is = |button: Button| pressed == button.as_str();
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
            region
                .collection
                .as_ref()
                .and(region.collection_index)
                .filter(|slot| *slot < SLOT_BUTTONS.len())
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
    /// The finger pressing a control. The HUD has one pointer, so the newest press takes it.
    finger: Option<u64>,
}

impl HudTouch {
    /// Passes `contact` to the controls laid out as `hits`. Fingers that did not press one are
    /// ignored.
    pub(super) fn apply(&mut self, hits: &[HitRegion], contact: HudContact) -> HudTouched {
        let HudContact {
            finger,
            phase,
            point,
            now,
        } = contact;
        let ours = if phase == HudTouchPhase::Down {
            press_target(hits, point).is_some()
        } else {
            self.finger == Some(finger)
        };
        if !ours {
            return HudTouched::default();
        }
        if phase == HudTouchPhase::Cancel {
            return HudTouched {
                changed: self.cancel(),
                ..HudTouched::default()
            };
        }
        let before = self.view.clone();
        self.finger = Some(finger);
        let mut events = self.point_at(hits, Some(point), now);
        if phase != HudTouchPhase::Move {
            let edge = ButtonInput {
                id: Button::MenuSelect.as_str(),
                down: phase == HudTouchPhase::Down,
                point: Some(point),
                mode: InputMode::Touch,
                now,
            };
            events.extend(self.dispatcher.button(hits, &mut self.view, edge).events);
        }
        if phase == HudTouchPhase::Up {
            self.finger = None;
            events.extend(self.point_at(hits, None, now));
        }
        HudTouched {
            events,
            changed: !self.view.same_drawing(&before),
        }
    }

    /// Lets go of a held press without completing it. Whether the HUD now draws differently.
    pub(super) fn cancel(&mut self) -> bool {
        if self.finger.take().is_none() {
            return false;
        }
        // The dispatcher also holds the press, which a later release would complete.
        self.dispatcher = Dispatcher::default();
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

//! A captured chat finger scrolls history or completes one tap, including cancellation.

use bevy::{
    ecs::{
        message::{MessageCursor, Messages},
        system::SystemParam,
    },
    input::touch::{TouchInput, Touches},
    prelude::{Local, Res},
};
use client_ui::ui_runtime::presentation::UiPresentationRuntime;
use ui::UiPoint;

/// Finger state and the ordered events behind it.
#[derive(SystemParam)]
pub(crate) struct ChatTouchInput<'w, 's> {
    pub(super) touches: Res<'w, Touches>,
    messages: Option<Res<'w, Messages<TouchInput>>>,
    cursor: Local<'s, MessageCursor<TouchInput>>,
}

impl ChatTouchInput<'_, '_> {
    /// Drains the events not yet read.
    pub(super) fn events(&mut self) -> Vec<TouchInput> {
        self.messages
            .as_deref()
            .map(|messages| self.cursor.read(messages).copied().collect())
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(crate) struct ChatTouch {
    finger: Option<(u64, UiPoint, UiPoint)>,
    dragged: bool,
    history: bool,
    background_start: bool,
    slider: Option<u16>,
    last_action: Option<launcher::menu::MenuAction>,
}

/// A completed ordinary tap or one changed value from the finger's captured slider.
pub(super) enum ChatTouchAction {
    Tap(UiPoint, UiPoint),
    Dismiss,
    Slider(launcher::menu::MenuAction),
}

impl ChatTouch {
    /// Drops a finger when chat loses input ownership.
    pub(super) fn cancel(&mut self) {
        *self = Self::default();
    }

    /// Returns a completed tap or moves the history, retaining the first finger's ownership. Only
    /// a finger that lands while `dismiss_on_background` can dismiss chat.
    pub(super) fn drive(
        &mut self,
        touches: &Touches,
        events: &[TouchInput],
        presentation: &mut UiPresentationRuntime,
        dismiss_on_background: bool,
    ) -> Option<ChatTouchAction> {
        if self.finger.is_none()
            && let Some(touch) = touches.iter_just_pressed().next()
            && let Ok(point) = UiPoint::new(touch.position().x, touch.position().y)
        {
            self.finger = Some((touch.id(), point, point));
            self.dragged = false;
            self.history = presentation.chat_history_contains(point);
            self.background_start =
                dismiss_on_background && is_chat_background(presentation, point);
            self.slider = presentation.chat_slider_at(point);
            self.last_action = None;
        }
        let (id, start, last) = self.finger?;
        let touch = touches.get_pressed(id).or_else(|| touches.get_released(id));
        let Some(point) =
            touch.and_then(|touch| UiPoint::new(touch.position().x, touch.position().y).ok())
        else {
            self.cancel();
            return None;
        };
        if let Some(index) = self.slider {
            let action = presentation.chat_slider_action(index, point);
            let changed = action.filter(|action| self.last_action != Some(*action));
            self.last_action = action;
            if action.is_none() || touches.get_pressed(id).is_none() {
                self.cancel();
            }
            return changed.map(ChatTouchAction::Slider);
        }
        self.dragged |=
            touch.is_some_and(|touch| client_shell::touch_travel::left_tap(touch, events));
        if self.dragged && self.history {
            presentation.scroll_chat(point.y() - last.y(), true);
        }
        self.finger = Some((id, start, if self.dragged { point } else { last }));
        if touches.get_pressed(id).is_some() {
            None
        } else {
            let tap = (!self.dragged).then(|| {
                if self.background_start && is_chat_background(presentation, point) {
                    ChatTouchAction::Dismiss
                } else {
                    ChatTouchAction::Tap(start, point)
                }
            });
            self.cancel();
            tap
        }
    }
}

/// A point on the chat background can dismiss chat when no chat dialog is open. Plain message text
/// deliberately counts: on a small phone the history fills most of the space above the keyboard.
fn is_chat_background(presentation: &UiPresentationRuntime, point: UiPoint) -> bool {
    !presentation.chat_settings_open()
        && !presentation.chat_link_confirmation_open()
        && presentation.hit_test_chat(point).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        input::touch::{TouchInput, TouchPhase, touch_screen_input_system},
        prelude::*,
    };

    #[derive(Resource)]
    struct Fixture {
        gesture: ChatTouch,
        presentation: UiPresentationRuntime,
        taps: Vec<(UiPoint, UiPoint)>,
        dismiss_on_background: bool,
        dismissals: usize,
    }

    /// Runs the production touch adapter after Bevy has collected this frame's touch changes.
    fn drive(
        touches: Res<Touches>,
        mut events: MessageReader<TouchInput>,
        mut fixture: ResMut<Fixture>,
    ) {
        let events: Vec<_> = events.read().copied().collect();
        let Fixture {
            gesture,
            presentation,
            taps,
            dismiss_on_background,
            dismissals,
        } = &mut *fixture;
        match gesture.drive(&touches, &events, presentation, *dismiss_on_background) {
            Some(ChatTouchAction::Tap(start, end)) => taps.push((start, end)),
            Some(ChatTouchAction::Dismiss) => *dismissals += 1,
            _ => {}
        }
    }

    /// Queues one event for the next update.
    fn queue(app: &mut App, id: u64, phase: TouchPhase, y: f32) {
        app.world_mut().write_message(TouchInput {
            window: Entity::PLACEHOLDER,
            id,
            phase,
            position: Vec2::new(30.0, y),
            force: None,
        });
    }

    /// Sends one edge through the platform-independent touch collector.
    fn step(app: &mut App, id: u64, phase: TouchPhase, y: f32) {
        queue(app, id, phase, y);
        app.update();
    }

    #[test]
    fn swipes_cancellation_and_second_fingers_do_not_activate_chat_links() {
        let mut app = App::new();
        app.add_message::<TouchInput>()
            .init_resource::<Touches>()
            .insert_resource(Fixture {
                gesture: ChatTouch::default(),
                taps: Vec::new(),
                dismiss_on_background: false,
                dismissals: 0,
                presentation: UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                    .unwrap(),
            })
            .add_systems(PreUpdate, touch_screen_input_system)
            .add_systems(Update, drive);
        assert!(!app.world().resource::<Fixture>().presentation.chat_drawn());
        step(&mut app, 1, TouchPhase::Started, 30.0);
        step(&mut app, 2, TouchPhase::Started, 60.0);
        step(&mut app, 2, TouchPhase::Ended, 60.0);
        assert!(app.world().resource::<Fixture>().taps.is_empty());
        step(&mut app, 1, TouchPhase::Moved, 90.0);
        step(&mut app, 1, TouchPhase::Ended, 90.0);
        step(&mut app, 3, TouchPhase::Started, 30.0);
        step(&mut app, 3, TouchPhase::Canceled, 30.0);
        assert!(app.world().resource::<Fixture>().taps.is_empty());
        step(&mut app, 4, TouchPhase::Started, 30.0);
        step(&mut app, 4, TouchPhase::Ended, 30.0);
        assert_eq!(app.world().resource::<Fixture>().taps.len(), 1);
        step(&mut app, 9, TouchPhase::Started, 30.0);
        app.world_mut()
            .resource_mut::<Fixture>()
            .dismiss_on_background = true;
        step(&mut app, 9, TouchPhase::Ended, 30.0);
        assert_eq!(app.world().resource::<Fixture>().dismissals, 0);
        step(&mut app, 5, TouchPhase::Started, 30.0);
        assert_eq!(app.world().resource::<Fixture>().dismissals, 0);
        step(&mut app, 5, TouchPhase::Moved, 95.0);
        step(&mut app, 5, TouchPhase::Ended, 95.0);
        step(&mut app, 6, TouchPhase::Started, 30.0);
        step(&mut app, 6, TouchPhase::Canceled, 30.0);
        assert_eq!(app.world().resource::<Fixture>().dismissals, 0);
        queue(&mut app, 8, TouchPhase::Started, 30.0);
        queue(&mut app, 8, TouchPhase::Moved, 95.0);
        queue(&mut app, 8, TouchPhase::Moved, 30.0);
        step(&mut app, 8, TouchPhase::Ended, 30.0);
        assert_eq!(app.world().resource::<Fixture>().dismissals, 0);
        step(&mut app, 7, TouchPhase::Started, 30.0);
        step(&mut app, 7, TouchPhase::Ended, 30.0);
        assert_eq!(app.world().resource::<Fixture>().dismissals, 1);
    }
}

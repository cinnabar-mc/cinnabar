//! Keeps developer cursor state inside application input processing.

use bevy::{
    app::MainScheduleOrder,
    ecs::{
        change_detection::{MAX_CHANGE_AGE, Tick},
        schedule::ScheduleLabel,
    },
    prelude::*,
    window::{CursorOptions, InternalWindowState, PrimaryWindow, WindowEvent, WindowEventSystems},
};
use client_state::DrivenInput;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct EndVirtualCursor;

struct PhysicalState {
    entity: Entity,
    internal: InternalWindowState,
    focused: bool,
    cursor: CursorOptions,
    isolated: bool,
}

#[derive(Resource)]
pub(crate) struct Isolation {
    hidden: bool,
    physical: Option<PhysicalState>,
    virtual_position: Option<Vec2>,
    virtual_moves: std::ops::Range<usize>,
    before_move: Option<(Entity, InternalWindowState)>,
}

/// The controller and window persist across world changes.
impl session_scope::ProcessScoped for Isolation {}

impl Isolation {
    /// Creates cursor isolation for the explicitly selected developer window mode.
    pub(super) fn new(hidden: bool) -> Self {
        Self {
            hidden,
            physical: None,
            virtual_position: None,
            virtual_moves: 0..0,
            before_move: None,
        }
    }

    /// A synthetic move will overwrite any native move earlier in the same batch.
    pub(super) fn before_pointer<'a>(
        &mut self,
        entity: Entity,
        window: &Window,
        events: impl Iterator<Item = &'a WindowEvent>,
    ) {
        let position = events
            .filter_map(|event| match event {
                WindowEvent::CursorMoved(moved) if moved.window == entity => {
                    Some(Some(moved.physical_position))
                }
                WindowEvent::CursorLeft(left) if left.window == entity => Some(None),
                _ => None,
            })
            .last();
        let internal = if let Some(position) = position {
            let mut physical = window.clone();
            physical.set_physical_cursor_position(position);
            physical.internal.take_cursor_position_request();
            physical.internal
        } else {
            window.internal
        };
        self.before_move = Some((entity, internal));
    }

    /// The injector writes one uninterrupted batch of window events.
    pub(super) fn record_move(&mut self, id: usize, position: Vec2) {
        if self.virtual_moves.is_empty() {
            self.virtual_moves.start = id;
        }
        self.virtual_moves.end = id + 1;
        self.virtual_position = Some(position);
    }

    /// Whether a cursor move in the ordered window stream belongs to this frame's controller.
    pub(crate) fn is_virtual_move(&self, id: usize) -> bool {
        self.virtual_moves.contains(&id)
    }
}

/// Moves the active cursor owner, preserving virtual coordinates across isolation boundaries.
pub(crate) fn position_pointer(
    window: &mut Mut<'_, Window>,
    isolation: Option<&mut Isolation>,
    driven: bool,
    position: Vec2,
) {
    if driven {
        if let Some(isolation) = isolation {
            isolation.virtual_position = Some(position);
        }
        window
            .bypass_change_detection()
            .set_cursor_position(Some(position));
    } else {
        window.set_cursor_position(Some(position));
    }
}

/// Installs the virtual cursor's application-frame boundary.
pub(super) fn configure(app: &mut App, hidden: bool) {
    app.insert_resource(Isolation::new(hidden))
        .add_systems(
            PreUpdate,
            begin
                .after(WindowEventSystems)
                .before(bevy::input::InputSystems),
        )
        .add_systems(EndVirtualCursor, end);
    let mut order = app.world_mut().resource_mut::<MainScheduleOrder>();
    // Winit consumes cursor and window changes in Last. This separate schedule also
    // covers every UI writer in PostUpdate, independent of their relative ordering.
    order.insert_before(Last, EndVirtualCursor);
}

/// Saves physical cursor state before application systems receive synthetic input.
pub(super) fn begin(
    mut isolation: ResMut<Isolation>,
    driven: Option<Res<DrivenInput>>,
    mut windows: Query<(Entity, &mut Window, &CursorOptions), With<PrimaryWindow>>,
) {
    isolation.physical = None;
    let before_move = isolation.before_move.take();
    if driven.is_none() {
        isolation.virtual_position = None;
    }
    let Ok((entity, mut window, cursor)) = windows.single_mut() else {
        return;
    };
    let isolated = isolation.hidden || driven.is_some();
    isolation.physical = Some(PhysicalState {
        entity,
        internal: before_move
            .filter(|(owner, _)| *owner == entity)
            .map_or(window.internal, |(_, state)| state),
        focused: window.focused,
        cursor: cursor.clone(),
        isolated,
    });
    if driven.is_some() {
        window
            .bypass_change_detection()
            .set_cursor_position(isolation.virtual_position);
    }
}

/// Restores physical state before native output, retaining unrelated window requests.
fn end(
    mut isolation: ResMut<Isolation>,
    driven: Option<Res<DrivenInput>>,
    mut windows: Query<(Entity, &mut Window, &mut CursorOptions), With<PrimaryWindow>>,
) {
    isolation.virtual_moves = 0..0;
    let Some(physical) = isolation.physical.take() else {
        return;
    };
    let Ok((entity, mut window, mut cursor)) = windows.single_mut() else {
        return;
    };
    if entity != physical.entity || !(physical.isolated || driven.is_some()) {
        return;
    }
    if driven.is_none() {
        isolation.virtual_position = None;
    }
    let window = window.bypass_change_detection();
    // Copy the opaque cursor state exactly, including subpixel positions and positions
    // outside the window. Preserve this frame's non-cursor backend requests as well.
    let mut requests = std::mem::replace(&mut window.internal, physical.internal);
    if let Some(maximized) = requests.take_maximize_request() {
        window.set_maximized(maximized);
    }
    if let Some(minimized) = requests.take_minimize_request() {
        window.set_minimized(minimized);
    }
    if requests.take_move_request() {
        window.start_drag_move();
    }
    if let Some(direction) = requests.take_resize_request() {
        window.start_drag_resize(direction);
    }
    window.focused = physical.focused;
    *cursor.bypass_change_detection() = physical.cursor;
    // Restoring equal values alone is insufficient: Winit attempts a grab for every
    // Changed<CursorOptions>, including None. Roll back the virtual component's tick
    // beyond any observer's change window so it cannot enter that native query.
    cursor.set_last_changed(Tick::new(
        cursor.this_run().get().wrapping_sub(MAX_CHANGE_AGE),
    ));
    // Visible driven control must release capture held before isolation began. Once
    // released, this helper leaves later synthetic cursor changes suppressed.
    if !isolation.hidden {
        client_shell::physical_input::release_cursor(&mut cursor);
    }
}

#[cfg(test)]
mod tests;

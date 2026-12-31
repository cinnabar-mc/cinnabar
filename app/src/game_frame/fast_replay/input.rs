//! Winit queues WindowEvent before PreUpdate fans it out into typed messages.
use super::*;
use crate::semantic_controls::SemanticInputRuntime;
use bevy::{
    ecs::message::MessageCursor,
    input::{
        gamepad::GamepadEvent,
        keyboard::{KeyboardFocusLost, KeyboardInput},
        mouse::{AccumulatedMouseMotion, MouseButtonInput, MouseMotion, MouseWheel},
    },
    window::WindowEvent,
};

#[derive(Default)]
pub(super) struct Pending {
    windows: MessageCursor<WindowEvent>,
    motion: MessageCursor<MouseMotion>,
    keys: MessageCursor<KeyboardInput>,
    buttons: MessageCursor<MouseButtonInput>,
    wheel: MessageCursor<MouseWheel>,
    gamepad: MessageCursor<GamepadEvent>,
    focus: MessageCursor<KeyboardFocusLost>,
    exit: MessageCursor<AppExit>,
}

/// Full updates can retain messages across several redraws. Start after those already routed.
fn tail<M: Message>(world: &World) -> MessageCursor<M> {
    world
        .get_resource::<Messages<M>>()
        .map(Messages::get_cursor_current)
        .unwrap_or_default()
}

/// Check only events newer than the last full update, independently of held buttons.
fn fresh<M: Message>(world: &World, cursor: &MessageCursor<M>) -> bool {
    world
        .get_resource::<Messages<M>>()
        .is_some_and(|events| !cursor.is_empty(events))
}

impl Pending {
    /// Retain independent positions for winit and directly injected typed messages.
    pub(super) fn baseline(world: &World) -> Self {
        Self {
            windows: tail(world),
            motion: tail(world),
            keys: tail(world),
            buttons: tail(world),
            wheel: tail(world),
            gamepad: tail(world),
            focus: tail(world),
            exit: tail(world),
        }
    }

    /// Inspect without consuming. A mixed motion/click batch belongs entirely to PreUpdate.
    pub(super) fn sample(&self, world: &World, window: Entity) -> Option<Vec2> {
        if fresh(world, &self.keys)
            || fresh(world, &self.buttons)
            || fresh(world, &self.wheel)
            || fresh(world, &self.gamepad)
            || fresh(world, &self.focus)
            || fresh(world, &self.exit)
        {
            return None;
        }
        let mut delta = world
            .get_resource::<AccumulatedMouseMotion>()
            .map_or(Vec2::ZERO, |motion| motion.delta);
        if let Some(events) = world.get_resource::<Messages<MouseMotion>>() {
            for motion in self.motion.clone().read(events) {
                delta += motion.delta;
            }
        }
        if let Some(events) = world.get_resource::<Messages<WindowEvent>>() {
            for event in self.windows.clone().read(events) {
                match event {
                    WindowEvent::MouseMotion(motion) => delta += motion.delta,
                    // Locked cursor positions are for window bookkeeping, not relative look.
                    WindowEvent::CursorMoved(moved)
                        if moved.window == window
                            && world.get::<CursorOptions>(window).is_some_and(|cursor| {
                                cursor.grab_mode == bevy::window::CursorGrabMode::Locked
                                    && !cursor.visible
                            }) => {}
                    _ => return None,
                }
            }
        }
        delta.is_finite().then_some(delta)
    }
}

/// Route device counts through the same bindings, inversion, sensitivity and camera locks as Update.
pub(super) fn apply(world: &mut World, motion: Vec2) -> bool {
    if motion != Vec2::ZERO {
        let Some(snapshot) = world
            .get_resource_mut::<SemanticInputRuntime>()
            .and_then(|mut runtime| runtime.replay_motion(motion.to_array()))
        else {
            return false;
        };
        world
            .resource_mut::<SemanticInputSnapshot>()
            .replace(snapshot);
        if crate::ordered_interactions::run_cached(
            world,
            client_interaction::camera::update_look,
            (),
        )
        .is_err()
        {
            return false;
        }
    }
    // Only the admitted suffix is ours. Preserve retained discrete messages for other readers.
    world.resource_scope(|world, mut replay: Mut<Replay>| {
        if let Some(mut events) = world.get_resource_mut::<Messages<WindowEvent>>() {
            for event in replay.input.windows.read_mut(&mut events) {
                if let WindowEvent::MouseMotion(motion) = event {
                    motion.delta = Vec2::ZERO;
                }
            }
        }
        if let Some(mut events) = world.get_resource_mut::<Messages<MouseMotion>>() {
            for motion in replay.input.motion.read_mut(&mut events) {
                motion.delta = Vec2::ZERO;
            }
        }
    });
    if let Some(mut accumulated) = world.get_resource_mut::<AccumulatedMouseMotion>() {
        accumulated.delta = Vec2::ZERO;
    }
    true
}

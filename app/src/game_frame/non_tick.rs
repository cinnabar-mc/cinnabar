//! Frame admission after ingress and semantic routing, before hand actions and physics.
use bevy::{
    ecs::{message::MessageCursor, system::SystemParam},
    prelude::*,
    window::WindowEvent,
};
use client_interaction::movement::LocalPhysicsController;
use client_shell::{
    input_activity::{PointerMessages, RawInput},
    ui_resources::FrameInputOwner,
};
use client_state::{ClientFrameSet, ScreenFocus, SemanticInputSnapshot};
use session_world::{ClientWorld, WorldStreamFramePoll};
use std::time::Duration;

/// Work whose inputs stay constant between gameplay events and ticks.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct OnActivity;

/// A new session, world commit, block edit or actor lifetime invalidates retained output.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    session: u64,
    dimension: i32,
    sequence: u64,
    blocks: u64,
    actors: usize,
}

impl Revision {
    /// Reads producer revisions instead of Bevy's mutable world borrow.
    fn read(world: &ClientWorld) -> Option<Self> {
        let stream = world.stream()?;
        Some(Self {
            session: stream.authority().actor_session_id(),
            dimension: stream.current_dimension(),
            sequence: stream.committed_sequence(),
            blocks: stream.collision_store().content_revision(),
            // Local look writes the synthetic actor pose. Server replacements at equal
            // count still change the commit sequence or arrive through ingress.
            actors: stream.authority().actor_count(),
        })
    }
}

#[derive(Resource, Default)]
pub(crate) struct NonTickFrameGate {
    pub(crate) received: bool,
    revision: Option<Revision>,
    focus: Option<ScreenFocus>,
    slot: Option<(u32, u128)>,
    pub(crate) idle: bool,
    reuse: bool,
}

impl session_scope::ProcessScoped for NonTickFrameGate {}

impl NonTickFrameGate {
    /// Keep a fixed slot origin so an early wake does not shift the display cadence.
    fn begin(
        &mut self,
        now: Duration,
        refresh: Option<render_model::FrameRate>,
        revision: Option<Revision>,
        focus: ScreenFocus,
        busy: bool,
    ) {
        let hz = refresh.map_or(0, |rate| rate.millihertz()).max(120_000);
        let slot = (hz, now.as_nanos() * u128::from(hz) / 1_000_000_000_000);
        self.idle = !busy
            && !self.received
            && revision.is_some()
            && self.revision == revision
            && self.focus == Some(focus)
            && !focus.menu_visible
            && !focus.ui_focused
            && !focus.absorbs_input;
        self.reuse = self.idle && self.slot == Some(slot);
        self.slot = Some(slot);
        self.revision = revision;
        self.focus = Some(focus);
        self.received = false;
    }

    /// An independent actor tick or a prediction after input sampling also wakes presentation.
    pub(crate) fn observe_motion(&mut self, world: &ClientWorld, ticks: u32) {
        if ticks != 0 || self.revision != Revision::read(world) {
            self.idle = false;
            self.reuse = false;
        }
    }

    /// True only between display slots on a settled frame.
    pub(crate) fn reuse(&self) -> bool {
        self.reuse
    }
}

/// Registers one decision shared across gameplay and presentation.
pub(crate) fn configure(app: &mut App) {
    app.init_resource::<NonTickFrameGate>()
        .add_systems(
            Update,
            sample
                .after(ClientFrameSet::SemanticFinalize)
                .after_ignore_deferred(client_state::ModCameraInputSet)
                .before(crate::hotbar::flush_hotbar_selection)
                .before(crate::block_use::produce_block_use)
                .before(ClientFrameSet::Physics),
        )
        .configure_sets(Update, OnActivity.run_if(active));
}

/// Isolated schedules without frame admission take the full path.
fn active(gate: Option<Res<NonTickFrameGate>>) -> bool {
    gate.is_none_or(|gate| !gate.idle)
}

#[derive(SystemParam)]
struct Devices<'w, 's> {
    raw: RawInput<'w, 's>,
    pointer: PointerMessages<'w>,
    gamepad_events: Option<Res<'w, Messages<bevy::input::gamepad::GamepadEvent>>>,
    events: Option<Res<'w, Messages<WindowEvent>>>,
    cursor: Local<'s, MessageCursor<WindowEvent>>,
}

impl Devices<'_, '_> {
    /// Raw motion alone changes the camera, without waking discrete input consumers.
    fn active(&mut self) -> bool {
        let window = self.events.as_ref().is_some_and(|events| {
            let mut active = false;
            for event in self.cursor.read(events) {
                active |= !matches!(event, WindowEvent::MouseMotion(_));
            }
            active
        });
        self.raw.active()
            || self.pointer.buffered()
            || window
            || self
                .gamepad_events
                .as_ref()
                .is_some_and(|events| !events.is_empty())
    }
}

/// Use the physics owner's tick debt before hand actions can decide to hold a tick.
#[allow(clippy::too_many_arguments)]
fn sample(
    mut gate: ResMut<NonTickFrameGate>,
    mut devices: Devices,
    time: Res<Time<Real>>,
    world: Res<ClientWorld>,
    poll: Res<WorldStreamFramePoll>,
    focus: Res<ScreenFocus>,
    owner: Option<Res<FrameInputOwner>>,
    consumed: Option<Res<client_state::ScreenInputConsumed>>,
    fatal: Option<Res<session_world::FatalError>>,
    input: Res<SemanticInputSnapshot>,
    physics: Option<Res<LocalPhysicsController>>,
    #[cfg(not(target_arch = "wasm32"))] display: Option<Res<crate::present_mode::DisplayRefresh>>,
) {
    #[cfg(not(target_arch = "wasm32"))]
    let refresh = display.and_then(|display| display.0.refresh);
    #[cfg(target_arch = "wasm32")]
    let refresh = None;
    let report = &poll.report;
    let busy = devices.active()
        || consumed.is_some_and(|consumed| consumed.0)
        || fatal.is_some_and(|error| error.0.is_some())
        || world
            .session
            .as_ref()
            .is_some_and(|session| session.joining || session.pending_surface_spawn.is_some())
        || owner
            .is_some_and(|owner| owner.0 != client_ui::ui_runtime::scene_stack::Scene::Gameplay)
        || world.dimension_transfer_active()
        || world.connection.transfer_notice.is_some()
        || report.commit_steps != 0
        || report.decoded_results != 0
        || report.light_results != 0
        || report.mesh_results != 0
        || report.mesh_changes_queued != 0
        || physics.is_none_or(|physics| {
            !physics.is_active()
                || physics.ticks_due(time.delta().min(simulation_clock::MAX_FRAME_ELAPSED)) != 0
        })
        || input.snapshot().is_none_or(|snapshot| {
            snapshot.authority_released
                || snapshot.input_mode != semantic_input::InputMode::KeyboardMouse
                || snapshot
                    .ordered
                    .as_ref()
                    .is_some_and(|batch| batch.overflowed() || !batch.events().is_empty())
                || [semantic_input::Action::Use, semantic_input::Action::Attack]
                    .into_iter()
                    .any(|action| snapshot.phases[action as usize].held)
                || snapshot
                    .phases
                    .iter()
                    .any(|phase| phase.pressed || phase.released)
        });
    gate.begin(
        time.elapsed(),
        refresh,
        Revision::read(&world),
        *focus,
        busy,
    );
}

/// Each visual producer accumulates its own clock, including frames another producer woke early.
#[derive(SystemParam)]
pub(crate) struct VisualClock<'w, 's> {
    gate: Option<Res<'w, NonTickFrameGate>>,
    elapsed: Local<'s, Duration>,
}

impl VisualClock<'_, '_> {
    /// Return elapsed simulation time once per publication, without borrowing output mutably.
    pub(crate) fn advance(&mut self, delta: Duration, wake: bool) -> Option<Duration> {
        *self.elapsed += delta;
        if !wake && self.gate.as_deref().is_some_and(NonTickFrameGate::reuse) {
            return None;
        }
        Some(std::mem::take(&mut *self.elapsed))
    }
}

#[cfg(test)]
pub(crate) mod tests;

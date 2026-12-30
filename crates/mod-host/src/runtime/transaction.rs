//! Callback transaction boundaries and publication into current native state.

use super::*;

impl State {
    /// Builds frozen import reads and empty output deltas, leaving committed owners in place.
    /// The complete field list makes each new capability choose its transaction policy.
    pub(super) fn frame_transaction(&self) -> Self {
        Self {
            exclusive: crate::exclusive::Exclusive {
                camera: self.exclusive.camera,
                camera_claimed: false,
                environment: self.exclusive.environment,
                refused: 0,
            },
            terrain: self.terrain.transaction(),
            limits: self.limits.clone(),
            pressed: self.pressed,
            label: None,
            hud: self.hud.transaction(),
            presentation: self.presentation.transaction(),
            facts: self.facts.transaction(),
            files: self.files.transaction(),
            storage: self.storage.transaction(),
            pending: None,
            writes: 0,
            grants: self.grants.clone(),
            environment: Default::default(),
            motion: output_lifecycle::Movement {
                snapshot: self.motion.snapshot,
                ..Default::default()
            },
            snapshot: self.snapshot.clone(),
            gameplay_reads: 0,
            camera_writes: 0,
            pending_camera: None,
            camera_delta: None,
            gameplay_facts: self.gameplay_facts,
            controls: self.controls.transaction(),
            world: self.world.transaction(),
            camera_policy: Default::default(),
            item_use_policy: Default::default(),
            player_state: self.player_state.transaction(),
            render: self.render.transaction(),
            drawing_policy: self.drawing_policy,
            presentation_epoch: self.presentation_epoch,
            asset_files: Arc::clone(&self.asset_files),
            declared: Arc::clone(&self.declared),
            server_policy: Arc::clone(&self.server_policy),
            layout: self.layout.clone(),
            session: Arc::clone(&self.session),
            screens: Arc::clone(&self.screens),
            pending_screens: None,
            calls: 0,
            output: 0,
            inventory: Default::default(),
            events: player_mod::EventContext {
                modifiers: self.events.modifiers,
                started: self.events.started,
                elapsed: self.events.elapsed,
                imports_cells: self.events.imports_cells,
                cells: self.events.cells.clone(),
            },
            touch: self.touch.transaction(),
            imports_clock: self.imports_clock,
            clock: self.clock,
            packet_link: self.packet_link.clone(),
        }
    }

    /// Starts counters and immutable clocks exactly once per invocation, including post-return.
    pub(super) fn begin_callback(&mut self) {
        let state = self;
        state.writes = 0;
        state.environment.begin_callback();
        state.gameplay_reads = 0;
        state.camera_writes = 0;
        state.item_use_policy.tap_calls = 0;
        state.player_state.begin_callback();
        state.motion.begin_callback();
        state.controls.reset_budget();
        state.calls = 0;
        state.output = 0;
        state.pending_screens = None;
        state.inventory.begin();
        state.hud.begin_callback();
        state.render.begin_callback();
        state.touch.begin_callback();
        state.presentation.begin();
        state.facts.begin();
        state.files.begin();
        state.storage.begin();
        // A first read after a yield still observes the invocation's start time.
        state.clock = (state.grants.clock && state.imports_clock).then(local_time);
        state.events.elapsed = Some(state.events.started.elapsed().as_secs_f64());
    }

    /// Moves guest writes into current host owners, preserving native observations and queues.
    /// Exhaustive matching makes every new import owner choose its publication policy.
    pub(super) fn accept_frame(
        &mut self,
        transaction: Self,
        current_frame: bool,
        same_ui: bool,
        refused_before: u64,
    ) {
        let Self {
            exclusive,
            terrain,
            limits: _,
            pressed: _,
            label: _,
            hud,
            presentation,
            facts,
            files,
            storage,
            pending,
            writes: _,
            grants: _,
            environment,
            motion,
            snapshot: _,
            gameplay_reads: _,
            camera_writes: _,
            pending_camera,
            camera_delta: _,
            gameplay_facts: _,
            controls,
            world,
            camera_policy,
            item_use_policy,
            player_state,
            render,
            drawing_policy: _,
            presentation_epoch: _,
            asset_files: _,
            declared: _,
            server_policy: _,
            layout: _,
            session: _,
            screens: _,
            mut pending_screens,
            calls: _,
            output: _,
            inventory,
            events: _,
            touch,
            imports_clock: _,
            clock: _,
            packet_link,
        } = transaction;
        self.exclusive.refused = self
            .exclusive
            .refused
            .saturating_add(exclusive.refused.saturating_sub(refused_before));
        self.pending = pending;
        self.hud.accept(hud);
        self.presentation.accept(presentation);
        self.controls.accept(controls, current_frame, same_ui);
        self.touch.accept(touch);
        self.packet_link.accept(packet_link);
        self.terrain.accept(terrain);
        self.world
            .accept(world, current_frame, self.exclusive.camera);
        self.inventory.accept(inventory, current_frame);
        self.environment
            .accept(environment, self.exclusive.environment);
        self.player_state.accept_reads(player_state);
        self.facts.accept_reads(facts);
        self.files.accept(files);
        self.storage.accept(storage);
        // Drawing owns both tokens and staging, and must reconcile current actor lifetimes.
        self.render.accept(render);
        if !current_frame && let Some(screens) = &mut pending_screens {
            screens.expire_focus();
        }
        self.pending_screens = if same_ui { pending_screens } else { None };
        if current_frame {
            self.motion.pending_jump = motion.pending_jump;
            self.motion.pending_jump_cancel = motion.pending_jump_cancel;
            self.camera_policy.pending_hand_motion = camera_policy.pending_hand_motion;
            if !self.exclusive.camera {
                self.pending_camera = pending_camera;
                self.camera_policy = camera_policy;
            }
            self.item_use_policy = item_use_policy;
        }
    }
}

/// Publishes retained presentation changes after the entire callback succeeds.
pub(super) fn commit(store: &mut Store<State>) {
    commit_frame_outputs(store, false);
}

/// Finishes a frame whose drawing may already have reconciled native observations.
pub(super) fn commit_frame_outputs(store: &mut Store<State>, drawing_committed: bool) {
    let state = store.data_mut();
    state.motion.commit_frame();
    state.terrain.commit();
    // Retained drawing is committed once, by `commit_event`, so frame groups survive.
    if !drawing_committed {
        state.render.commit_primitives();
    }
    state.world.commit();
    state.camera_policy.committed_view_scale = (state.snapshot.is_some()
        && state.controls.frame.focused
        && !state.controls.frame.panel_open)
        .then_some(state.camera_policy.pending_view_scale)
        .flatten();
    state.camera_policy.committed_yaw_offset = (state.snapshot.is_some()
        && state.controls.frame.focused
        && !state.controls.frame.panel_open)
        .then_some(state.camera_policy.pending_yaw_offset)
        .flatten();
    state.camera_policy.committed_perspective = (state.snapshot.is_some()
        && state.controls.frame.focused
        && !state.controls.frame.panel_open)
        .then_some(state.camera_policy.pending_perspective)
        .flatten();
    state.camera_policy.committed_view_tilt = state.camera_policy.pending_view_tilt;
    state.camera_policy.committed_hand_motion = state.camera_policy.pending_hand_motion;
    state.presentation.commit_frame();
    state.item_use_policy.commit(state.snapshot.is_some());
    state.camera_delta = state.pending_camera.take();
    state.exclusive.camera_claimed = state.camera_output();
    commit_event_outputs(store.data_mut(), drawing_committed);
}

/// Publishes retained drawing, label, visual time, panel, settings and screen changes.
/// Immediate primitives, camera and command output belong to `frame` alone;
/// an event's staged changes to those outputs are dropped by the next frame.
pub(super) fn commit_event(store: &mut Store<State>) {
    commit_event_outputs(store.data_mut(), false);
}

/// Commits retained owners once after a complete call and post-return.
fn commit_event_outputs(state: &mut State, drawing_committed: bool) {
    if !state.world_output_available() {
        state.clear_world_output();
    }
    if !drawing_committed {
        state.render.commit_retained();
    }
    state.hud.commit();
    state.presentation.commit();
    state.controls.commit();
    state.touch.commit();
    state.files.commit();
    state.storage.commit();
    state.packet_link.commit();
    state.inventory.commit();
    state.environment.commit();
    if let Some(text) = state.pending.take() {
        state.label = (!text.is_empty()).then_some(text);
    }
    if let Some(screens) = state
        .pending_screens
        .take()
        .and_then(player_mod::ScreenTransaction::commit)
    {
        state.screens = Arc::new(screens);
    }
}

//! World output has a shorter lifetime than the guest's memory and local UI.

use super::State;

/// Makes world and actor anchors unavailable while preserving projected control semantics.
pub(super) fn clear_surface_world(surface: &mut ui::mod_panel::Surface) {
    for value in surface.bindings.values_mut() {
        value.invalidate_projection();
    }
}

impl State {
    /// Unbound standalone hosts keep their caller-managed lifecycle; a bound loading scope
    /// cannot publish world output, including from init, events or fuel recovery.
    pub(super) fn world_output_available(&self) -> bool {
        self.drawing_policy
            .is_none_or(|session| session.connection != 0)
    }

    /// Discards staged and committed world output together. New state fields require an
    /// explicit lifetime decision here; local UI, preferences and input routing survive.
    pub(super) fn clear_world_output(&mut self) {
        let Self {
            exclusive,
            terrain: _,
            limits: _,
            pressed: _,
            label: _,
            hud,
            presentation,
            facts: _,
            pending: _,
            writes: _,
            grants: _,
            environment,
            motion,
            snapshot: _,
            gameplay_reads: _,
            camera_writes: _,
            pending_camera,
            camera_delta,
            packet_delay_ms,
            pending_packet_delay,
            packet_delay_writes: _,
            gameplay_facts: _,
            controls,
            world,
            camera_policy,
            item_use_policy,
            player_state: _,
            render,
            drawing_policy: _,
            presentation_epoch: _,
            asset_files: _,
            declared: _,
            server_policy: _,
            layout: _,
            session: _,
            screens: _,
            pending_screens: _,
            calls: _,
            output: _,
            inventory,
            events: _,
            clock: _,
            touch: _,
        } = self;
        environment.revoke();
        motion.revoke();
        *world = Default::default();
        *pending_camera = None;
        *camera_delta = None;
        camera_policy.begin_frame();
        item_use_policy.begin_frame();
        inventory.revoke();
        *packet_delay_ms = 0;
        *pending_packet_delay = None;
        exclusive.camera_claimed = false;
        controls.interaction = Default::default();
        controls.pending_interaction = Default::default();
        controls.clear_world_projections();
        hud.clear_world_projections();
        render.revoke();
        presentation.clear_world();
    }
}

impl super::Instance {
    /// Whether this mod retains opt-in client use-delay suppression under the item-use grant.
    pub(crate) fn skip_use_delay(&self) -> bool {
        self.is_active()
            && self.store.data().grants.item_use
            && self.store.data().item_use_policy.skip_use_delay
    }

    /// Whether this mod preserves presented yaw/pitch on server teleport resets under camera grant.
    pub(crate) fn preserves_view_on_teleport(&self) -> bool {
        self.is_active()
            && self.store.data().grants.camera
            && !self.store.data().exclusive.camera
            && self
                .store
                .data()
                .camera_policy
                .committed_preserve_view_on_teleport
    }

    /// Whether this mod suppresses native hurt camera tilt without claiming exclusive camera.
    pub(crate) fn hurt_shake_suppressed(&self) -> bool {
        self.is_active()
            && self.store.data().grants.camera
            && !self.store.data().exclusive.camera
            && self
                .store
                .data()
                .camera_policy
                .committed_hurt_shake_suppressed
    }

    /// Host read interfaces/functions statically imported by this loaded component.
    pub(crate) fn observed_imports(&self) -> super::ObservedImports {
        self.observed_imports
    }
}

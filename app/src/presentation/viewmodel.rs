//! Samples the viewmodel's world, screen and movement observations in the current frame.
use bevy::{ecs::system::SystemParam, prelude::*};
use {crate::runtime::world::ClientWorld, client_state::PlayerRuntime};

use client_presentation::presentation::viewmodel::{ViewmodelAuthority, ViewmodelWorld};
use client_ui::ui_runtime::UiRuntime;

#[derive(SystemParam)]
pub(crate) struct ViewmodelPublish<'w, 's> {
    inner: client_presentation::presentation::viewmodel::ViewmodelPublish<'w, 's>,
    #[cfg(not(target_arch = "wasm32"))]
    menu: Option<Res<'w, client_shell::menu::MenuRuntime>>,
    movement: Option<Res<'w, client_interaction::movement::MovementTicker>>,
}

impl<'w, 's> std::ops::Deref for ViewmodelPublish<'w, 's> {
    type Target = client_presentation::presentation::viewmodel::ViewmodelPublish<'w, 's>;
    /// Exposes presentation operations that require no app observations.
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl std::ops::DerefMut for ViewmodelPublish<'_, '_> {
    /// Exposes presentation operations that require no app observations.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// Borrows the current authority and artwork without retaining another mutable owner.
fn observation<'a>(
    world: &'a ClientWorld,
    movement: Option<&client_interaction::movement::MovementTicker>,
    renders_game: bool,
) -> ViewmodelWorld<'a> {
    ViewmodelWorld {
        stream: world.stream(),
        entity_assets: world.entity_assets.as_ref(),
        runtime_assets: &world.runtime_assets,
        block_registry_hash: assets::pinned_world_provenance().block_registry_sha256,
        renders_game,
        movement: movement.map(|movement| {
            let (session, epoch) = movement.interaction_authority_identity();
            ViewmodelAuthority {
                session,
                epoch,
                authorized: movement.physics_is_authorized(),
            }
        }),
    }
}

impl ViewmodelPublish<'_, '_> {
    /// Publishes from the same borrowed owners as the UI's pre-send capture.
    pub(crate) fn observe(
        &mut self,
        player: &PlayerRuntime,
        ui: &UiRuntime,
        world: &ClientWorld,
        first_person: bool,
        hidden: bool,
        viewport: [u32; 2],
    ) -> bool {
        #[cfg(target_arch = "wasm32")]
        let renders_game = true;
        #[cfg(not(target_arch = "wasm32"))]
        let renders_game =
            client_shell::screen_policy::renders_game(player, Some(ui), self.menu.as_deref(), None);
        self.inner.observe(
            player,
            ui,
            &observation(world, self.movement.as_deref(), renders_game),
            first_person,
            hidden,
            viewport,
        )
    }

    /// Samples the evidence fields from exactly the same borrowed presentation inputs.
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // Mirrors the existing presentation snapshot inputs.
    pub(crate) fn diagnostic_snapshot(
        &self,
        player: &PlayerRuntime,
        ui: &UiRuntime,
        world: &ClientWorld,
        first_person: bool,
        hidden: bool,
        viewport: [u32; 2],
        completed: bool,
    ) -> (u8, [i128; 32]) {
        #[cfg(target_arch = "wasm32")]
        let renders_game = true;
        #[cfg(not(target_arch = "wasm32"))]
        let renders_game =
            client_shell::screen_policy::renders_game(player, Some(ui), self.menu.as_deref(), None);
        self.inner.diagnostic_snapshot(
            player,
            ui,
            &observation(world, self.movement.as_deref(), renders_game),
            first_person,
            hidden,
            viewport,
            completed,
        )
    }
}

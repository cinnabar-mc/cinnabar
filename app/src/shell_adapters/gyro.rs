//! Keeps the menu, scene stack and profile writer behind the shell boundary.
use bevy::{
    ecs::system::SystemParam,
    prelude::{Res, ResMut},
};
use client_shell::{menu::MenuRuntime, ui_resources::UiRuntimeResource};
use client_ui::ui_runtime::scene_stack::Scene;
use launcher::menu::settings_options::gyro::GyroView;

#[derive(SystemParam)]
pub(crate) struct GyroPanel<'w> {
    menu: ResMut<'w, MenuRuntime>,
    ui: Res<'w, UiRuntimeResource>,
    player: Res<'w, client_state::PlayerRuntime>,
    owner: crate::ui_runtime::input_owner::InputOwner<'w>,
}
impl GyroPanel<'_> {
    /// Whether the preview is visible and needs sensor updates.
    pub(crate) fn open(&self) -> bool {
        self.menu.gyro_panel_open()
    }
    /// Checks scene ownership at both ends of UI dispatch.
    pub(crate) fn gameplay(&self) -> bool {
        self.owner
            .frame(&self.ui, &self.player, Some(&self.menu))
            .reads(|scene| scene == Scene::Gameplay)
    }
    /// Borrows the panel's transient calibration and reticle state.
    pub(crate) fn view(&mut self) -> &mut GyroView {
        self.menu.gyro_view()
    }
    /// Publishes completed measurements through the existing profile writer.
    pub(crate) fn save(&mut self, bias: [f32; 3]) {
        self.menu.save_gyro_bias(bias);
    }
}

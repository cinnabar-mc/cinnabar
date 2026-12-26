//! Retained presentation surfaces for independently registered components.

use super::*;

/// Restores retained surfaces from the remaining hosts after a registration transition. It also
/// runs every frame, so it marks the presentation changed only for a changed or rejected output.
pub(in crate::modding) fn refresh_presentation(world: &mut World) {
    if !world.contains_resource::<ModRuntime>() {
        return;
    }
    world.resource_scope(|world, mut runtime: Mut<ModRuntime>| {
        let Some(mut presentation) = world.get_resource_mut::<UiPresentationResource>() else {
            return;
        };
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            let mut changed = presentation.set_mod_menu_branding(runtime.menu_branding());
            let owner = runtime.hosts.panel_owner();
            changed |= presentation
                .set_mod_panel_font(runtime.metadata[owner].font.clone())
                .unwrap_or(true);
            changed |= presentation
                .mod_ui_mut()
                .set_mod_panel(
                    runtime.panel_ui_owner(owner),
                    runtime.hosts.host(owner).panel(),
                )
                .unwrap_or(true);
            changed |= presentation
                .mod_ui_mut()
                .set_mod_panel_open(runtime.hosts.host(owner).panel_open());
            let hidden = runtime.hosts.hidden_hud_elements();
            let mod_ui = presentation.mod_ui_mut();
            changed |= mod_ui.set_hud_surfaces(runtime.hud_surfaces());
            changed |= mod_ui.set_hidden_hud_elements(hidden);
            changed |= mod_ui.set_gui_scale(runtime.hosts.gui_scale());
            changed |= presentation.set_mod_presentation(runtime.hosts.merged_presentation());
            changed |= presentation
                .mod_ui_mut()
                .set_mod_label(runtime.hosts.merged_label())
                .unwrap_or(true);
            changed
        });
    });
}

/// Releases extension-owned surfaces and gameplay presentation policies.
pub(super) fn clear_presentation(world: &mut World) {
    if let Some(mut style) =
        world.get_resource_mut::<client_presentation::actor_publication::ActorPresentationStyle>()
    {
        *style = Default::default();
    }
    if let Some(mut physics) =
        world.get_resource_mut::<client_interaction::movement::LocalPhysicsController>()
    {
        physics.set_jump_pulse_scope(None);
    }
    if let Some(mut policy) = world.get_resource_mut::<crate::item_use::ModItemUsePolicy>() {
        policy.pulse = false;
    }
    if let Some(mut scene) = world.get_resource_mut::<render_scene::ModRenderScene>() {
        scene.clear();
    }
    if let Some(mut cues) = world.get_resource_mut::<super::super::ModCueFeed>() {
        cues.0.clear();
    }
    if let Some(mut camera) =
        world.get_resource_mut::<client_presentation::camera::CameraSettingsAuthority>()
    {
        camera.set_rig(None);
        camera.set_presented_view(None);
        camera.set_mod_perspective(None);
        camera.set_view_yaw_offset(None);
        camera.set_view_scale(1.0, 1.0);
        camera.set_view_tilt(None);
        camera.set_hand_motion(None);
    }
    if let Some(mut presentation) = world.get_resource_mut::<UiPresentationResource>() {
        presentation.set_mod_menu_branding(None);
        presentation.mod_ui_mut().clear_mod_panels();
        presentation
            .mod_ui_mut()
            .set_hud_surfaces(std::iter::empty());
        presentation
            .mod_ui_mut()
            .set_hidden_hud_elements(Default::default());
        presentation.mod_ui_mut().set_gui_scale(None);
        let _ = presentation.mod_ui_mut().set_mod_label(None);
        presentation.set_mod_presentation(Default::default());
        if let Err(error) = presentation.set_mod_panel_font(None) {
            bevy::log::warn!("Personal-panel font could not be released: {error}");
        }
    }
}

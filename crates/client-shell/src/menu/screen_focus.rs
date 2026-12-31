//! Publishes screen ownership and menu-configured controls to gameplay.
use bevy::prelude::{
    ButtonInput, DetectChanges, DetectChangesMut, Gamepad, KeyCode, MouseButton, Query, Res, ResMut,
};
use client_state::{GameplayScreenControls, PlayerRuntime, ScreenFocus};
use client_ui::ui_runtime::{
    presentation::forms::scene_policy::MenuScene,
    scene_stack::{Scene, SceneHost},
};
use semantic_input::InputMode;

use super::{MenuRuntime, settings_options::control_bindings};
use crate::ui_resources::{UiPresentationResource, UiRuntimeResource};
use launcher::menu::settings_options::{BindingId, SettingId};

/// The screen owners that can change between semantic sampling and finalization.
#[derive(bevy::ecs::system::SystemParam)]
pub struct ScreenOwners<'w> {
    player: Res<'w, PlayerRuntime>,
    ui: Option<Res<'w, UiRuntimeResource>>,
    menu: Option<Res<'w, MenuRuntime>>,
    presentation: Option<Res<'w, UiPresentationResource>>,
}

/// Inventory input or a dimension transfer may have changed ownership after sampling.
pub(crate) fn refresh_screen_focus(
    owners: ScreenOwners,
    focus: ResMut<ScreenFocus>,
    ticks: bevy::ecs::system::SystemChangeTick,
) {
    let changed = |tick: bevy::ecs::change_detection::Tick| {
        // An unchanged focus keeps its old change tick. Ignore owner changes already checked.
        tick.is_newer_than(ticks.last_run(), ticks.this_run())
            && tick.is_newer_than(focus.last_changed(), ticks.this_run())
    };
    if changed(owners.player.last_changed())
        || owners
            .ui
            .as_ref()
            .is_none_or(|ui| changed(ui.last_changed()))
        || owners
            .menu
            .as_ref()
            .is_none_or(|menu| changed(menu.last_changed()))
        || owners
            .presentation
            .as_ref()
            .is_none_or(|view| changed(view.last_changed()))
    {
        publish_screen_focus(owners, focus);
    }
}

/// Samples the current screen stack after shell and UI changes become authoritative.
pub fn publish_screen_focus(
    ScreenOwners {
        player,
        ui,
        menu,
        presentation,
    }: ScreenOwners,
    mut focus: ResMut<ScreenFocus>,
) {
    // The first sample and optional-resource removal must both refresh ownership. The
    // later semantic pass still checks for intervening changes on this same frame.
    if !focus.is_changed()
        && !player.is_changed()
        && ui.as_ref().is_some_and(|ui| !ui.is_changed())
        && menu.as_ref().is_some_and(|menu| !menu.is_changed())
        && presentation.as_ref().is_some_and(|view| !view.is_changed())
    {
        return;
    }
    let menu_scene = menu.as_deref().map(|menu| menu as &dyn MenuScene);
    focus.set_if_neq(ScreenFocus {
        menu_visible: menu.as_deref().is_some_and(MenuRuntime::is_visible),
        ui_focused: ui.as_deref().is_some_and(|ui| ui.ui_focused(&player)),
        absorbs_input: crate::screen_policy::absorbs_input(
            &player,
            ui.as_deref().map(|ui| &ui.0),
            menu.as_deref(),
            presentation.as_deref().map(|presentation| &*presentation.0),
        ),
        steals_mouse: ui.as_deref().map(|ui| ui.steals_mouse(&player, menu_scene)),
        draws_cursor: ui.as_deref().is_some_and(|ui| {
            ui.screen_state().controller.position().is_some()
                && ui.input_scene(&player, SceneHost::of(menu_scene, ui)) == Scene::Container
        }),
    });
}

/// Samples bindings after cursor capture retires consumed input, before camera look.
pub fn publish_gameplay_screen_controls(
    menu: Option<Res<MenuRuntime>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mouse: Option<Res<ButtonInput<MouseButton>>>,
    pads: Query<&Gamepad>,
    effective_mode: Option<Res<client_state::EffectiveGameplayInputMode>>,
    mut presentation: Option<ResMut<UiPresentationResource>>,
    mut controls: ResMut<GameplayScreenControls>,
) {
    if let (Some(menu), Some(presentation)) = (menu.as_deref(), presentation.as_mut()) {
        sync_touch_controls(menu, effective_mode.map(|mode| mode.0), presentation);
    }
    let pick_block_with_data = keys
        .as_ref()
        .is_some_and(|keys| keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]));
    controls.set_if_neq(GameplayScreenControls {
        pick_block_pressed: menu.is_some()
            && (control_bindings::binding_gamepad(menu.as_deref(), BindingId::PickItem, &pads)
                || keys.zip(mouse).is_some_and(|(keys, mouse)| {
                    control_bindings::binding_pressed(
                        menu.as_deref(),
                        BindingId::PickItem,
                        &keys,
                        &mouse,
                    )
                })),
        pick_block_with_data,
        spyglass_mouse_damping: menu
            .as_deref()
            .map_or(0.0, |menu| menu.spyglass_damping(InputMode::KeyboardMouse)),
        spyglass_gamepad_damping: menu
            .as_deref()
            .map_or(0.0, |menu| menu.spyglass_damping(InputMode::GamePad)),
        hide_hud: menu
            .as_deref()
            .is_some_and(|menu| menu.preferences.settings_options.value(SettingId::HideHud) != 0),
    });
}

/// Shows the touch controls only where touch is available and, when the platform arbitrates a
/// gameplay input mode, only in `Touch` mode. Without a mode the current state is kept.
///
/// Writes only on change, keeping presentation change detection and open touch utilities intact
/// while the mode holds.
pub fn sync_touch_controls(
    menu: &MenuRuntime,
    mode: Option<InputMode>,
    presentation: &mut ResMut<UiPresentationResource>,
) {
    let enabled = if !menu.nav.touch_available {
        Some(false)
    } else {
        mode.map(|mode| mode == InputMode::Touch)
    };
    if let Some(enabled) = enabled
        && presentation.touch_controls_enabled() != enabled
    {
        presentation.enable_touch_controls(enabled);
    }
}

impl MenuRuntime {
    /// Overrides touch availability for tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_touch_available(&mut self, available: bool) {
        self.nav.touch_available = available;
    }
}

#[cfg(test)]
mod tests;

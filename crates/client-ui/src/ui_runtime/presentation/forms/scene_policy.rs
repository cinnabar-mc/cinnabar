//! Scene-stack policy from the active pack's resolved screen roots.

use json_ui::ScreenSettings;

use ui_screens::menu_screens;
use {
    crate::ui_runtime::{
        UiRuntime,
        presentation::UiPresentationRuntime,
        scene_stack::{Scene, SceneHost},
    },
    launcher::menu::MenuView,
};

/// Synchronous launcher projection supplied by the app until launcher services move.
pub trait MenuScene {
    /// Whether the launcher currently owns a visible screen.
    fn is_visible(&self) -> bool;
    /// The current launcher view, preserving the caller's frame ordering.
    fn view(&self) -> MenuView;
    /// The visible launcher screen at this observation boundary.
    fn scene(&self) -> Option<launcher::menu::MenuScreen>;
    /// Whether the menu was opened over the connected world.
    fn over_world(&self) -> bool;
    /// Whether that launcher screen draws the title panorama.
    fn uses_panorama(&self) -> bool;
    /// Whether the built-in shader comparison owns the Settings surface.
    fn shader_comparison_open(&self) -> bool {
        false
    }
}

impl UiPresentationRuntime {
    /// Input-absorbing screens stop gameplay independently of their background policy. A client
    /// part's open modal is one: like a vanilla container screen it keeps the wheel, hotbar,
    /// movement and attack/use from the player until it closes.
    pub fn absorbs_gameplay_input(
        &self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        menu: &dyn MenuScene,
    ) -> bool {
        self.screens.mod_ui.mod_panel_open()
            || self.base_absorbs_gameplay_input(player_runtime, runtime, menu)
    }

    /// The ordinary scene policy before an optional personal panel takes focus.
    pub fn base_absorbs_gameplay_input(
        &self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        menu: &dyn MenuScene,
    ) -> bool {
        runtime.ui_focused(player_runtime)
            || (menu.is_visible() && self.menu_settings(runtime, &menu.view()).absorbs_input)
            || self.screens.mod_ui.experience_modal_open()
    }

    /// Every visible scene above the world must permit drawing the game behind it.
    pub fn renders_game_behind(
        &self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        menu: Option<&dyn MenuScene>,
    ) -> bool {
        if self
            .loading_stage
            .is_some_and(ui::LoadingStage::is_world_entry)
        {
            return false;
        }
        if let Some(menu) = menu
            && menu.is_visible()
            && (!self.menu_settings(runtime, &menu.view()).render_game_behind
                || menu.uses_panorama())
        {
            return false;
        }
        // Every other screen follows its resolved pack policy through the same scene
        // construction that composes the frame; menus resolve their overlays above.
        let mut covered = false;
        runtime.visit_scenes_in(
            player_runtime,
            SceneHost::of(menu, runtime),
            &self.screen_settings,
            |scene, settings| {
                covered |= !matches!(scene, Scene::Menu(_) | Scene::Loading)
                    && !settings.render_game_behind;
            },
        );
        !covered
    }

    /// Resolves the menu and any popup above it; a popup cannot uncover an opaque parent.
    fn menu_settings(&self, runtime: &UiRuntime, view: &MenuView) -> ScreenSettings {
        if view.out_of_game() {
            return ScreenSettings::default();
        }
        if view.screen == launcher::menu::MenuScreen::Death {
            return crate::ui_runtime::scene_stack::construction::death_settings();
        }
        let Some(engine) = self.engine.as_deref() else {
            return ScreenSettings::default();
        };
        let Some(mut screen) = menu_screens::screen_data(
            view,
            &|key| runtime.translation(key),
            super::menus::unix_seconds(),
        ) else {
            return ScreenSettings::default();
        };
        let mut policy = engine.scene_settings(screen.reference, &screen.context);
        while let Some(overlay) = screen.overlay.take() {
            screen = *overlay;
            let next = engine.scene_settings(screen.reference, &screen.context);
            policy.absorbs_input |= next.absorbs_input;
            policy.render_game_behind &= next.render_game_behind;
            policy.render_only_when_topmost = next.render_only_when_topmost;
        }
        if view.shader_catalog.preview.is_some() {
            policy =
                crate::ui_runtime::scene_stack::construction::shader_comparison_settings(policy);
        }
        if view.popup_open() {
            let popup = engine.scene_settings("popup_dialog.modal_dialog_popup", &screen.context);
            policy.absorbs_input |= popup.absorbs_input;
            policy.render_game_behind &= popup.render_game_behind;
        }
        policy
    }
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use {super::*, launcher::menu::MenuView};
    /// Reads the resolved menu policy for app transition integration tests.
    pub fn menu_settings(
        presentation: &UiPresentationRuntime,
        runtime: &UiRuntime,
        view: &MenuView,
    ) -> ScreenSettings {
        presentation.menu_settings(runtime, view)
    }
}

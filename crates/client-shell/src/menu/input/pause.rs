//! The controller's Menu (Start) button opens Pause over gameplay and resumes from it.

use super::*;
use client_ui::ui_runtime::UiRuntime;
use launcher::menu::{
    MenuScreen,
    flow::MenuInputOwner,
    settings_options::{EXTRA_GAMEPAD, GAMEPAD_BINDINGS, GAMEPAD_OFFSET, SettingsOptions},
};
use semantic_input::PhysicalControl;

/// Whether the player bound a gameplay action to Menu, which then no longer pauses.
fn bound_to_action(settings: &SettingsOptions) -> bool {
    let menu_button = crate::physical_input::TRANSLATED_GAMEPAD_BUTTONS
        .iter()
        .find(|(_, button)| *button == GamepadButton::Start)
        .map(|(code, _)| PhysicalControl::GamepadButton(*code));
    menu_button.is_some()
        && (0..GAMEPAD_BINDINGS.len() + EXTRA_GAMEPAD.len())
            .any(|row| settings.key_control(GAMEPAD_OFFSET + row) == menu_button)
}

/// Whether a controller freshly pressed Menu with no screen, panel or remapped action to own it.
pub(super) fn pressed_in_gameplay(
    gamepads: &Query<&Gamepad>,
    player: &client_state::PlayerRuntime,
    runtime: Option<&UiRuntime>,
    menu: &MenuRuntime,
    presentation: &UiPresentationRuntime,
) -> bool {
    gamepads
        .iter()
        .any(|pad| pad.just_pressed(GamepadButton::Start))
        && !bound_to_action(&menu.settings_options)
        && !runtime.is_some_and(|runtime| runtime.screen_open_besides(player, None))
        && !crate::screen_policy::absorbs_input(player, runtime, Some(menu), Some(presentation))
}

impl MenuRuntime {
    /// Leaves Pause as Back does. Other screens, and popups over Pause, ignore the Menu button.
    pub(super) fn resume_from_menu_button(&mut self) {
        if self.visible
            && self.screen == MenuScreen::Pause
            && self.input_owner() == MenuInputOwner::Screen
        {
            self.go_back_from_input();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use launcher::menu::{MenuAction, MenuDialog, settings_options::BindingId};

    /// A focused window driving menu input over a joined world with one controller.
    fn harness(menu: MenuRuntime) -> (App, Entity) {
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<Touches>()
            .init_resource::<MenuClipboard>()
            .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
                1,
            )))
            .insert_resource(menu)
            .insert_resource(UiPresentationResource(
                UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
            ))
            .add_systems(Update, drive_menu_input);
        app.world_mut().spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ));
        let pad = app.world_mut().spawn(Gamepad::default()).id();
        (app, pad)
    }

    /// The menu of a player in the world with no menu open.
    fn in_world() -> MenuRuntime {
        let mut menu = MenuRuntime::new(false, 2, "Player".into());
        menu.show_world();
        menu
    }

    /// Presses Menu for one frame, holds it for the next, then releases it.
    fn press_start(app: &mut App, pad: Entity) {
        let mut digital = |change: fn(&mut ButtonInput<GamepadButton>)| {
            change(
                app.world_mut()
                    .get_mut::<Gamepad>(pad)
                    .unwrap()
                    .digital_mut(),
            );
            app.update();
        };
        digital(|buttons| {
            buttons.press(GamepadButton::Start);
        });
        digital(ButtonInput::clear);
        digital(ButtonInput::reset_all);
    }

    /// The visible menu screen.
    fn shown(app: &App) -> Option<MenuScreen> {
        let menu = app.world().resource::<MenuRuntime>();
        menu.is_visible().then(|| menu.screen())
    }

    #[test]
    fn start_opens_pause_and_a_second_press_resumes() {
        let (mut app, pad) = harness(in_world());
        app.insert_resource(UiRuntimeResource(UiRuntime::new(1)));
        app.update();
        assert_eq!(shown(&app), None);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Pause));
        let view = app.world().resource::<MenuRuntime>().view();
        assert!(view.gamepad_input && view.navigation_focus_visible);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn start_does_not_open_pause_over_chat() {
        let (mut app, pad) = harness(in_world());
        let mut runtime = UiRuntime::new(1);
        runtime.open_chat(
            &mut app
                .world_mut()
                .resource_mut::<client_state::PlayerRuntime>(),
        );
        app.insert_resource(UiRuntimeResource(runtime));
        press_start(&mut app, pad);
        assert_eq!(shown(&app), None);
        assert!(app.world().resource::<UiRuntimeResource>().chat_focused());

        app.world_mut()
            .resource_mut::<UiRuntimeResource>()
            .close_chat();
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Pause));
    }

    #[test]
    fn start_leaves_screens_and_popups_over_pause_alone() {
        let mut menu = in_world();
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        let (mut app, pad) = harness(menu);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Settings));

        let mut menu = in_world();
        menu.open_pause();
        menu.dialog = Some(MenuDialog::Exit);
        let (mut app, pad) = harness(menu);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Pause));
        assert_eq!(
            app.world().resource::<MenuRuntime>().dialog,
            Some(MenuDialog::Exit)
        );
    }

    #[test]
    fn start_returns_from_the_death_game_menu_to_the_death_screen() {
        let mut menu = in_world();
        assert!(menu.open_death());
        menu.advance_death_controls(crate::menu::death::DEATH_CONTROLS_DELAY_SECONDS);
        menu.activate(MenuAction::OpenDeathGameMenu);
        let (mut app, pad) = harness(menu);
        assert_eq!(shown(&app), Some(MenuScreen::Pause));
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Death));
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Death));
    }

    /// One press never both runs a remapped action and pauses; Pause itself still resumes.
    #[test]
    fn start_bound_to_an_action_does_not_open_pause() {
        let mut menu = in_world();
        assert!(crate::menu::test_support::remap_control(
            &mut menu,
            BindingId::Jump.row(true).unwrap(),
            PhysicalControl::GamepadButton(7),
        ));
        let (mut app, pad) = harness(menu);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), None);
        app.world_mut().resource_mut::<MenuRuntime>().open_pause();
        press_start(&mut app, pad);
        assert_eq!(shown(&app), None);
    }

    #[test]
    fn start_is_captured_while_remapping_a_controller_row() {
        let row = BindingId::Jump.row(true).unwrap();
        let mut menu = in_world();
        menu.open_pause();
        menu.activate(MenuAction::PauseSettings);
        menu.settings.key_remap = Some(row as u16);
        let (mut app, pad) = harness(menu);
        press_start(&mut app, pad);
        assert_eq!(shown(&app), Some(MenuScreen::Settings));
        let menu = app.world().resource::<MenuRuntime>();
        assert_eq!(menu.settings.key_remap, None);
        assert_eq!(
            menu.settings_options.key_control(row),
            Some(PhysicalControl::GamepadButton(7))
        );
    }
}

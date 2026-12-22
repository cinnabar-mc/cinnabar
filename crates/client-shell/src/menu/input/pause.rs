//! Opens and leaves pause from its keyboard and controller buttons.

use super::*;
use bevy::prelude::MessageReader;
use launcher::menu::MenuAction;

impl MenuRuntime {
    /// Opens pause on a fresh Escape or controller Start, draining the frame's keyboard messages.
    ///
    /// Screens that own input consume their Escape before the menu runs. Nothing consumes Start,
    /// so it opens pause only while `world_owns_input`.
    pub(super) fn open_pause_from_input(
        &mut self,
        keys: &ButtonInput<KeyCode>,
        keyboard_messages: &mut MessageReader<KeyboardInput>,
        gamepads: &Query<&Gamepad>,
        world_owns_input: bool,
    ) -> bool {
        let escape = escape_pressed(keys, keyboard_messages);
        let start = world_owns_input && !self.is_connecting() && start_pressed(gamepads);
        if start {
            self.input_mode = MenuInputMode::Gamepad;
        }
        if escape || start {
            self.open_pause();
        }
        escape || start
    }

    /// Returns to the world on Start while pause itself is on top, not a screen or prompt over it.
    pub(super) fn resume_from_start(&mut self, gamepads: &Query<&Gamepad>) {
        if start_pressed(gamepads) && self.focus_actions().contains(&MenuAction::PauseResume) {
            self.activate(MenuAction::PauseResume);
        }
    }
}

/// Whether Escape was newly pressed. One held since a screen closed reaches `keys` as a fresh
/// press on each OS repeat.
fn escape_pressed(
    keys: &ButtonInput<KeyCode>,
    keyboard_messages: &mut MessageReader<KeyboardInput>,
) -> bool {
    let (mut pressed, mut fresh) = (false, false);
    for input in keyboard_messages.read() {
        if input.key_code == KeyCode::Escape && input.state == ButtonState::Pressed {
            pressed = true;
            fresh |= !input.repeat;
        }
    }
    keys.just_pressed(KeyCode::Escape) && (fresh || !pressed)
}

fn start_pressed(gamepads: &Query<&Gamepad>) -> bool {
    gamepads
        .iter()
        .any(|gamepad| gamepad.just_pressed(GamepadButton::Start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use client_ui::ui_runtime::UiRuntime;
    use launcher::menu::MenuScreen;

    /// A world with no screen over it, driven by one controller.
    struct Fixture {
        app: App,
        pad: Entity,
    }

    impl Fixture {
        fn new() -> Self {
            let mut app = App::new();
            let mut menu = MenuRuntime::new(false, 2, "test".into());
            menu.show_world();
            app.add_message::<KeyboardInput>()
                .init_resource::<ButtonInput<KeyCode>>()
                .init_resource::<ButtonInput<MouseButton>>()
                .init_resource::<Touches>()
                .init_resource::<MenuClipboard>()
                .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
                    1,
                )))
                .insert_resource(menu)
                .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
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
            Self { app, pad }
        }

        /// Presses and holds `button` for one frame, then releases it for the next.
        fn tap(&mut self, button: GamepadButton) {
            self.gamepad().digital_mut().press(button);
            self.app.update();
            self.gamepad().digital_mut().reset(button);
            self.app.update();
        }

        fn gamepad(&mut self) -> Mut<'_, Gamepad> {
            self.app.world_mut().get_mut::<Gamepad>(self.pad).unwrap()
        }

        fn menu(&mut self) -> Mut<'_, MenuRuntime> {
            self.app.world_mut().resource_mut::<MenuRuntime>()
        }
    }

    #[test]
    fn start_opens_pause_and_resumes_from_it() {
        let mut fixture = Fixture::new();
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Pause));
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), None);
    }

    #[test]
    fn held_start_toggles_pause_once() {
        let mut fixture = Fixture::new();
        fixture.gamepad().digital_mut().press(GamepadButton::Start);
        fixture.app.update();
        fixture
            .gamepad()
            .digital_mut()
            .clear_just_pressed(GamepadButton::Start);
        for _ in 0..3 {
            fixture.app.update();
            assert_eq!(fixture.menu().scene(), Some(MenuScreen::Pause));
        }
    }

    #[test]
    fn start_does_not_pause_over_a_screen_that_owns_input() {
        let open: [fn(&mut UiRuntime, &mut client_state::PlayerRuntime); 3] = [
            |ui, player| {
                ui.open_chat(player);
            },
            |ui, player| {
                *ui = client_ui::test_support::inventory_session(player);
                ui.toggle_inventory(player, None);
            },
            |ui, _| ui.emotes_mut().open(),
        ];
        for open in open {
            let mut fixture = Fixture::new();
            let world = fixture.app.world_mut();
            world.resource_scope(|world, mut ui: Mut<UiRuntimeResource>| {
                let mut player = world.resource_mut::<client_state::PlayerRuntime>();
                open(&mut ui, &mut player);
                assert!(ui.ui_focused(&player));
            });
            fixture.tap(GamepadButton::Start);
            assert_eq!(fixture.menu().scene(), None);
        }
    }

    #[test]
    fn start_does_not_pause_on_the_frame_a_screen_closes() {
        let mut fixture = Fixture::new();
        fixture
            .app
            .insert_resource(crate::ui_resources::FrameInputOwner(Scene::Chat));
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), None);
        fixture
            .app
            .insert_resource(crate::ui_resources::FrameInputOwner(Scene::Gameplay));
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Pause));
    }

    #[test]
    fn start_is_ignored_while_joining() {
        let mut fixture = Fixture::new();
        fixture.menu().observe_session(client_state::SessionStatus {
            connecting: true,
            ..Default::default()
        });
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), None);
        assert!(!matches!(fixture.menu().input_mode, MenuInputMode::Gamepad));
    }

    #[test]
    fn start_leaves_a_screen_opened_from_pause_alone() {
        let mut fixture = Fixture::new();
        fixture.menu().open_pause();
        fixture.menu().activate(MenuAction::PauseSettings);
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Settings));
    }
}

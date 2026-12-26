//! Opens and leaves pause from its keyboard and controller buttons.

use super::*;
use bevy::prelude::MessageReader;
use launcher::menu::{
    MenuAction,
    settings_options::{EXTRA_GAMEPAD, GAMEPAD_BINDINGS, GAMEPAD_OFFSET, SettingsOptions},
};
use semantic_input::PhysicalControl;

impl MenuRuntime {
    /// Opens pause on a fresh Escape or controller Start, draining the frame's keyboard messages.
    ///
    /// Screens that own input consume their Escape before the menu runs. Nothing consumes Start,
    /// so it opens pause only while `world_owns_input` and no gameplay action is bound to it.
    pub(super) fn open_pause_from_input(
        &mut self,
        keys: &ButtonInput<KeyCode>,
        keyboard_messages: &mut MessageReader<KeyboardInput>,
        gamepads: &Query<&Gamepad>,
        world_owns_input: bool,
    ) -> bool {
        let escape = escape_pressed(keys, keyboard_messages);
        let start = world_owns_input
            && !self.is_connecting()
            && start_pressed(gamepads)
            && !bound_to_action(&self.preferences.settings_options);
        if start {
            self.nav.input_mode = MenuInputMode::Gamepad;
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

/// The binding code Start produces.
fn start_code() -> Option<u8> {
    crate::physical_input::TRANSLATED_GAMEPAD_BUTTONS
        .iter()
        .find_map(|(code, button)| (*button == GamepadButton::Start).then_some(*code))
}

/// Whether the player bound a controller row to Start.
fn bound_to_action(settings: &SettingsOptions) -> bool {
    start_code().is_some_and(|code| {
        let start = Some(PhysicalControl::GamepadButton(code));
        (0..GAMEPAD_BINDINGS.len() + EXTRA_GAMEPAD.len())
            .any(|row| settings.key_control(GAMEPAD_OFFSET + row) == start)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use client_ui::ui_runtime::{SequencedUiEvent, UiRuntime};
    use launcher::menu::{MenuDialog, MenuScreen, settings_options::BindingId};
    use semantic_input::{Action, ControllerFrame, DeviceFrame, SemanticInputRouter};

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
                .insert_resource(UiPresentationResource(Box::new(
                    UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
                )))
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

        /// The revision used to decide whether input invalidated the last UI frame.
        fn presentation_tick(&self) -> bevy::ecs::change_detection::Tick {
            self.app
                .world()
                .resource_ref::<UiPresentationResource>()
                .last_changed()
        }

        /// Idle frames must leave the presentation unchanged.
        fn assert_idle(&mut self) {
            let settled = self.presentation_tick();
            for _ in 0..3 {
                self.app.update();
                assert_eq!(self.presentation_tick(), settled);
            }
        }
    }

    /// Shows a one-button server form.
    fn open_server_form(ui: &mut UiRuntime, player: &mut client_state::PlayerRuntime) {
        ui.apply(
            player,
            SequencedUiEvent {
                session_id: 1,
                fifo_sequence: 1,
                local_millis: 0,
                server_tick: None,
                event: protocol::UiEvent::Form(protocol::FormRequestEvent {
                    form_id: 7,
                    kind: protocol::FormKind::Menu,
                    title: None,
                    json: "{}".into(),
                    model: protocol::ServerFormModel::TextMenu(protocol::TextMenuForm {
                        title: "Test".into(),
                        content: String::new().into(),
                        buttons: vec!["Choose".into()].into(),
                        button_images: [].into(),
                        omitted_images: 0,
                    }),
                }),
            },
        )
        .unwrap();
        assert!(ui.server_forms().owns_input());
    }

    #[test]
    fn a_hidden_menu_leaves_the_presentation_unchanged() {
        let mut fixture = Fixture::new();
        fixture.app.update();
        fixture.assert_idle();
    }

    #[test]
    fn visible_pause_changes_the_presentation_only_when_the_pointer_moves() {
        let mut fixture = Fixture::new();
        fixture.menu().open_pause();
        fixture.app.update();
        fixture.assert_idle();
        let before = fixture.presentation_tick();
        let world = fixture.app.world_mut();
        world
            .query::<&mut Window>()
            .single_mut(world)
            .unwrap()
            .set_cursor_position(Some(Vec2::new(80.0, 60.0)));
        fixture.app.update();
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Pause));
        assert_ne!(fixture.presentation_tick(), before);
        fixture.assert_idle();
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
        let open: [fn(&mut UiRuntime, &mut client_state::PlayerRuntime); 4] = [
            |ui, player| {
                ui.open_chat(player);
            },
            |ui, player| {
                *ui = client_ui::test_support::inventory_session(player);
                ui.toggle_inventory(player, None);
            },
            |ui, _| ui.emotes_mut().open(),
            open_server_form,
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
        assert!(!matches!(
            fixture.menu().nav.input_mode,
            MenuInputMode::Gamepad
        ));
    }

    #[test]
    fn start_leaves_a_screen_opened_from_pause_alone() {
        let mut fixture = Fixture::new();
        fixture.menu().open_pause();
        fixture.menu().activate(MenuAction::PauseSettings);
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Settings));
    }

    #[test]
    fn start_leaves_a_popup_over_pause_alone() {
        let mut fixture = Fixture::new();
        fixture.menu().open_pause();
        fixture.menu().nav.dialog = Some(MenuDialog::Exit);
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), Some(MenuScreen::Pause));
        assert_eq!(fixture.menu().nav.dialog, Some(MenuDialog::Exit));
    }

    #[test]
    fn start_returns_from_the_death_game_menu_to_the_death_screen() {
        let mut fixture = Fixture::new();
        // The first frame adopts the session's life, which would clear a death shown before it.
        fixture.app.update();
        let mut menu = fixture.menu();
        assert!(menu.open_death());
        menu.advance_death_controls(crate::menu::death::DEATH_CONTROLS_DELAY_SECONDS);
        menu.activate(MenuAction::OpenDeathGameMenu);
        assert_eq!(menu.scene(), Some(MenuScreen::Pause));
        for _ in 0..2 {
            fixture.tap(GamepadButton::Start);
            assert_eq!(fixture.menu().scene(), Some(MenuScreen::Death));
        }
    }

    /// One press never both runs a gameplay action and pauses, but Start still resumes.
    #[test]
    fn start_bound_to_an_action_runs_it_instead_of_pausing() {
        let start = start_code().unwrap();
        let mut fixture = Fixture::new();
        assert!(crate::menu::test_support::remap_control(
            &mut fixture.menu(),
            BindingId::Jump.row(true).unwrap(),
            PhysicalControl::GamepadButton(start),
        ));
        let mut router = SemanticInputRouter::default();
        router
            .replace_bindings(
                fixture
                    .menu()
                    .preferences
                    .settings_options
                    .controls()
                    .unwrap(),
            )
            .unwrap();
        router
            .route(DeviceFrame {
                controllers: vec![ControllerFrame {
                    activity_sequence: 1,
                    buttons: vec![start],
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
        assert!(router.finalize().unwrap().phases[Action::Jump as usize].pressed);

        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), None);
        fixture.menu().open_pause();
        fixture.tap(GamepadButton::Start);
        assert_eq!(fixture.menu().scene(), None);
    }

    #[test]
    fn start_is_captured_while_rebinding_a_controller_control() {
        let row = BindingId::Jump.row(true).unwrap();
        let mut fixture = Fixture::new();
        fixture.menu().open_pause();
        fixture.menu().activate(MenuAction::PauseSettings);
        fixture.menu().preferences.settings.key_remap = Some(row as u16);
        fixture.tap(GamepadButton::Start);
        let menu = fixture.menu();
        assert_eq!(menu.scene(), Some(MenuScreen::Settings));
        assert_eq!(menu.preferences.settings.key_remap, None);
        assert_eq!(
            menu.preferences.settings_options.key_control(row),
            start_code().map(PhysicalControl::GamepadButton)
        );
    }
}

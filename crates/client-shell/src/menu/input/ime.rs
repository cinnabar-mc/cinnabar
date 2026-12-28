//! Platform text input follows the editor receiving input on the topmost screen.

use crate::{
    menu::MenuRuntime,
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use bevy::{
    ecs::message::{MessageCursor, Messages},
    prelude::{Local, Query, Res, ResMut, With},
    window::{Ime, PrimaryWindow, Window},
};
use client_ui::ui_runtime::{
    UiRuntime,
    forms::engine_input,
    presentation::UiPresentationRuntime,
    scene_stack::{Scene, SceneHost},
};

/// The editor that owns the window's platform text input this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextOwner {
    Menu,
    Game(Scene, u64),
    ModField { overlay: bool, activation: u64 },
    ExperienceField(u64),
}

/// Android and iOS deliver software keyboard text to in-game editors as key events.
const GAME_PLATFORM_KEYBOARD: bool = game_platform_keyboard(std::env::consts::OS);

/// Selects the platforms where in-game editors need the software keyboard.
const fn game_platform_keyboard(os: &str) -> bool {
    matches!(os.as_bytes(), b"android" | b"ios")
}

/// Picks the visible editor that owns platform text.
fn text_owner(
    available: bool,
    menu: &MenuRuntime,
    scene: Scene,
    runtime: Option<&UiRuntime>,
    view: Option<&UiPresentationRuntime>,
    mobile: bool,
) -> Option<TextOwner> {
    if !available {
        return None;
    }
    if let Scene::Menu(_) = scene {
        // A form the menu is about to refuse still blocks the menu's other input.
        let blocked = runtime.is_some_and(|runtime| {
            runtime.server_forms().owns_input()
                || runtime.credits().owns_input()
                || runtime.data_driven_ui().owns_input()
        });
        return (!blocked && !menu.connection_progress_visible() && menu.text.field.is_some())
            .then_some(TextOwner::Menu);
    }
    if !mobile {
        return None;
    }
    let runtime = runtime?;
    let activation = match scene {
        Scene::Container => runtime.screen_state().keyboard_activation()?,
        Scene::Chat | Scene::SignEditor => 0,
        Scene::CommandBlock => engine_input::keyboard_activation(
            runtime.command_block().engine(),
            view?.command_block_frame()?,
        )?,
        Scene::ServerForm | Scene::ServerSettingsForm => {
            let form = runtime.server_forms();
            if form.handoff_pending() {
                return None;
            }
            let frame = view?.form_engine_frame(form.active()?.identity)?;
            engine_input::keyboard_activation(form.engine(), frame)?
        }
        Scene::DataDriven => runtime.data_driven_text_activation()?,
        Scene::Gameplay
        | Scene::Crosshair
        | Scene::Hud
        | Scene::Bed
        | Scene::Emote
        | Scene::MobEffects
        | Scene::Loading
        | Scene::ResourcePackLoading
        | Scene::Credits
        | Scene::Menu(_) => return None,
    };
    Some(TextOwner::Game(scene, activation))
}

/// Requests the platform keyboard for menu fields and mobile in-game editors, and delivers menu
/// composition once.
#[allow(
    clippy::too_many_arguments,
    reason = "Window text ownership follows menu, screen and platform input authority."
)]
pub fn drive_window_ime(
    mut menu: ResMut<MenuRuntime>,
    mut windows: Query<(bevy::prelude::Entity, &mut Window), With<PrimaryWindow>>,
    presentation: Option<Res<UiPresentationResource>>,
    runtime: Option<Res<UiRuntimeResource>>,
    player: Option<Res<client_state::PlayerRuntime>>,
    pointer: Option<Res<crate::platform_text::PointerGesture>>,
    focus: Option<Res<client_state::CursorFocus>>,
    consent: Option<Res<client_state::ConsentInput>>,
    messages: Option<Res<Messages<Ime>>>,
    mut cursor: Local<MessageCursor<Ime>>,
    mut owned: Local<Option<TextOwner>>,
    mut activation: Local<u64>,
    mut requests: Option<ResMut<crate::platform_text::KeyboardRequests>>,
) {
    let Ok((entity, mut window)) = windows.single_mut() else {
        return;
    };
    let view = presentation.as_ref().map(|view| &*view.0);
    let ui = runtime.as_ref().map(|ui| &ui.0);
    let scene = match (player.as_deref(), ui) {
        (Some(player), Some(ui)) => ui.input_scene(player, SceneHost::of(Some(&*menu), ui)),
        _ => menu.scene().map_or(Scene::Gameplay, Scene::Menu),
    };
    let mods = view.map(UiPresentationRuntime::mod_ui);
    let available = window.focused && focus.as_ref().is_none_or(|focus| focus.available());
    let owner = if !available {
        None
    } else if let Some(mods) = mods.filter(|mods| mods.experience_modal_shown()) {
        mods.experience_modal_text_activation()
            .filter(|_| GAME_PLATFORM_KEYBOARD)
            .map(TextOwner::ExperienceField)
    } else if consent.as_ref().is_some_and(|consent| consent.0)
        || mods.is_some_and(|mods| mods.mod_panel_open())
    {
        None
    } else if let Some(mods) = mods.filter(|mods| {
        scene == Scene::Container && (mods.mod_view_shown() || mods.mod_text_focused())
    }) {
        mods.mod_text_activation()
            .filter(|_| GAME_PLATFORM_KEYBOARD)
            .map(|(overlay, activation)| TextOwner::ModField {
                overlay,
                activation,
            })
    } else {
        text_owner(available, &menu, scene, ui, view, GAME_PLATFORM_KEYBOARD)
    };
    let enabled = owner.is_some();
    // Native mod panel fields drive composition and its position themselves.
    if !mods.is_some_and(|mods| mods.mod_panel_field_focused()) && (enabled || owned.is_some()) {
        if window.ime_enabled != enabled {
            window.ime_enabled = enabled;
        }
        if owner == Some(TextOwner::Menu)
            && let Some(position) = menu.text.field.and_then(|field| {
                presentation
                    .as_ref()
                    .and_then(|presentation| presentation.menu_ime_position(field))
            })
        {
            let position = bevy::prelude::Vec2::from_array(position);
            if window.ime_position != position {
                window.ime_position = position;
            }
        }
    }
    let retapped = match owner {
        Some(TextOwner::Menu) => *activation != menu.text.field_activation,
        // The sign itself is the editor for the lifetime of this screen.
        Some(TextOwner::Game(Scene::SignEditor, _)) => {
            pointer.is_some_and(|pointer| pointer.tapped)
        }
        _ => false,
    };
    if enabled
        && (*owned != owner || retapped)
        && let Some(requests) = requests.as_deref_mut()
    {
        requests.show(entity);
    }
    *activation = menu.text.field_activation;
    *owned = owner;
    if let Some(messages) = messages.as_deref() {
        for event in cursor.read(messages) {
            if owner == Some(TextOwner::Menu)
                && let Ime::Commit { window, value } = event
                && *window == entity
            {
                menu.edit_text(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;
    use launcher::menu::{MenuAction, MenuField, MenuScreen};

    fn owner(
        available: bool,
        menu: &MenuRuntime,
        ui: &UiRuntime,
        mobile: bool,
    ) -> Option<TextOwner> {
        let player = player_state::PlayerState::new(1);
        let scene = ui.input_scene(&player, SceneHost::of(Some(menu), ui));
        text_owner(available, menu, scene, Some(ui), None, mobile)
    }

    /// Mobile chat claims platform input; desktop chat retains hardware key text.
    #[test]
    fn chat_keyboard_platform_support() {
        let menu = MenuRuntime::new(false, 2, "Player".into());
        let mut runtime = client_ui::ui_runtime::UiRuntime::new(1);
        runtime.open_chat(&mut player_state::PlayerState::new(1));
        for (os, expected) in [
            ("ios", true),
            ("android", true),
            ("linux", false),
            ("macos", false),
            ("windows", false),
        ] {
            let keyboard = game_platform_keyboard(os);
            assert_eq!(keyboard, expected, "{os}");
            assert_eq!(
                owner(true, &menu, &runtime, keyboard),
                expected.then_some(TextOwner::Game(Scene::Chat, 0)),
                "{os}"
            );
        }
    }

    #[test]
    fn inventory_keyboard_follows_focus_retaps_and_dismissal() {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = client_ui::test_support::inventory_session(&mut player);
        runtime.toggle_inventory(&mut player, None);
        let menu = MenuRuntime::new(false, 2, "Player".into());
        let owner = |ui: &UiRuntime, mobile| owner(true, &menu, ui, mobile);
        runtime.screen_state_mut().search_focused = true;
        assert!(
            owner(&runtime, true).is_some(),
            "focus alone opens the keyboard"
        );
        runtime.screen_state_mut().press_text_field(true, [0.0; 2]);
        runtime.screen_state_mut().release_text_field(true);
        let first = owner(&runtime, true);
        assert!(matches!(first, Some(TextOwner::Game(Scene::Container, _))));
        assert_eq!(owner(&runtime, false), None);
        runtime.screen_state_mut().press_text_field(true, [0.0; 2]);
        runtime.screen_state_mut().release_text_field(true);
        assert_ne!(owner(&runtime, true), first, "a retap reopens the keyboard");
        runtime.screen_state_mut().press_text_field(false, [0.0; 2]);
        runtime.screen_state_mut().release_text_field(false);
        assert_eq!(owner(&runtime, true), None);
        runtime.screen_state_mut().press_text_field(true, [0.0; 2]);
        runtime.screen_state_mut().release_text_field(true);
        runtime.close_inventory(&mut player);
        assert_eq!(owner(&runtime, true), None);
    }

    #[test]
    fn a_server_form_awaiting_its_busy_reply_blocks_the_menu_field() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::AddServer));
        menu.focus_field(MenuField::Name);
        let mut runtime = UiRuntime::new(1);
        assert_eq!(owner(true, &menu, &runtime, true), Some(TextOwner::Menu));
        runtime
            .apply(
                &mut player_state::PlayerState::new(1),
                client_ui::ui_runtime::SequencedUiEvent {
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
        assert!(runtime.server_forms().owns_input());
        assert_eq!(owner(true, &menu, &runtime, true), None);
    }

    #[test]
    fn a_sign_owns_text_above_inventory_and_releases_it_to_the_next_screen() {
        let mut player = player_state::PlayerState::new(1);
        let mut ui = client_ui::test_support::inventory_session(&mut player);
        ui.toggle_inventory(&mut player, None);
        ui.screen_state_mut().search_focused = true;
        let mut menu = MenuRuntime::new(false, 2, "Player".into());
        ui.sign_editor_mut()
            .open(client_ui::ui_runtime::sign_editor::SignEdit::new(
                [0, 64, 0],
                true,
                Default::default(),
            ));
        assert_eq!(
            owner(true, &menu, &ui, true),
            Some(TextOwner::Game(Scene::SignEditor, 0))
        );
        menu.show_home();
        assert_eq!(owner(true, &menu, &ui, true), None);
        ui.sign_editor_mut().close();
        let menu = MenuRuntime::new(false, 2, "Player".into());
        assert!(matches!(
            owner(true, &menu, &ui, true),
            Some(TextOwner::Game(Scene::Container, _))
        ));
    }

    /// Back dismisses the OS keyboard without changing focus; a new field or retap requests it.
    #[test]
    fn server_name_back_address_and_retap_request_platform_keyboard() {
        let mut app = App::new();
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::AddServer));
        menu.focus_field(MenuField::Name);
        app.add_plugins(MinimalPlugins)
            .init_resource::<crate::platform_text::KeyboardRequests>()
            .insert_resource(menu)
            .add_systems(Update, drive_window_ime);
        let window = app
            .world_mut()
            .spawn((
                Window {
                    focused: true,
                    ..default()
                },
                PrimaryWindow,
            ))
            .id();
        for field in [MenuField::Name, MenuField::Address, MenuField::Address] {
            app.world_mut()
                .resource_mut::<MenuRuntime>()
                .focus_field(field);
            app.update();
            assert!(
                app.world()
                    .resource::<crate::platform_text::KeyboardRequests>()
                    .requested(window)
            );
            // The platform hides its keyboard while Window.ime_enabled remains true.
            app.world_mut()
                .insert_resource(crate::platform_text::KeyboardRequests::default());
            app.update();
            assert!(
                !app.world()
                    .resource::<crate::platform_text::KeyboardRequests>()
                    .requested(window)
            );
            assert!(app.world().get::<Window>(window).unwrap().ime_enabled);
        }
    }

    /// Menu focus requests a keyboard, commits Unicode, and releases it with the scene or window.
    #[test]
    fn friends_search_owns_platform_text_only_while_focused() {
        let mut app = App::new();
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.activate(MenuAction::Navigate(MenuScreen::Friends));
        menu.activate(MenuAction::SearchFriends);
        app.add_plugins(MinimalPlugins)
            .add_message::<Ime>()
            .insert_resource(menu)
            .add_systems(Update, drive_window_ime);
        let window = app
            .world_mut()
            .spawn((
                Window {
                    focused: true,
                    ..default()
                },
                PrimaryWindow,
            ))
            .id();
        app.update();
        assert!(app.world().get::<Window>(window).unwrap().ime_enabled);
        app.world_mut().write_message(Ime::Commit {
            window,
            value: "Player 日本".into(),
        });
        app.update();
        assert_eq!(
            app.world()
                .resource::<MenuRuntime>()
                .field_text(MenuField::FriendQuery),
            "Player 日本"
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<MenuRuntime>()
                .field_text(MenuField::FriendQuery),
            "Player 日本"
        );
        app.insert_resource(client_state::ConsentInput(true));
        app.world_mut().write_message(Ime::Commit {
            window,
            value: "blocked".into(),
        });
        app.update();
        assert!(!app.world().get::<Window>(window).unwrap().ime_enabled);
        assert_eq!(
            app.world()
                .resource::<MenuRuntime>()
                .field_text(MenuField::FriendQuery),
            "Player 日本"
        );
        app.world_mut()
            .remove_resource::<client_state::ConsentInput>();
        app.update();
        assert!(app.world().get::<Window>(window).unwrap().ime_enabled);
        app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
        app.world_mut().write_message(Ime::Commit {
            window,
            value: "discarded".into(),
        });
        app.update();
        assert!(!app.world().get::<Window>(window).unwrap().ime_enabled);
        assert_eq!(
            app.world()
                .resource::<MenuRuntime>()
                .field_text(MenuField::FriendQuery),
            "Player 日本"
        );
        app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
        app.update();
        assert!(app.world().get::<Window>(window).unwrap().ime_enabled);
        app.world_mut().resource_mut::<MenuRuntime>().show_home();
        app.update();
        assert!(!app.world().get::<Window>(window).unwrap().ime_enabled);
    }

    /// Chat owns platform text only where it requests the keyboard, and never over a menu.
    #[test]
    fn chat_owns_platform_text_only_where_it_requests_the_keyboard() {
        let mut menu = MenuRuntime::new(false, 2, "Player".into());
        let mut runtime = client_ui::ui_runtime::UiRuntime::new(1);
        assert_eq!(owner(true, &menu, &runtime, true), None);
        runtime.open_chat(&mut player_state::PlayerState::new(1));
        assert_eq!(
            owner(true, &menu, &runtime, true),
            Some(TextOwner::Game(Scene::Chat, 0))
        );
        assert_eq!(owner(true, &menu, &runtime, false), None);
        assert_eq!(owner(false, &menu, &runtime, true), None);
        menu.show_home();
        assert_eq!(owner(true, &menu, &runtime, true), None);
    }

    /// Opening chat in game requests the platform keyboard where chat uses it, and closing chat
    /// releases platform text input.
    #[test]
    fn gameplay_chat_owns_platform_keyboard_while_focused() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<crate::platform_text::KeyboardRequests>()
            .insert_resource(MenuRuntime::new(false, 2, "Player".into()))
            .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
                7,
            )))
            .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
            .add_systems(Update, drive_window_ime);
        let window = app
            .world_mut()
            .spawn((
                Window {
                    focused: true,
                    ..default()
                },
                PrimaryWindow,
            ))
            .id();
        app.update();
        assert!(!app.world().get::<Window>(window).unwrap().ime_enabled);
        let mut player = player_state::PlayerState::new(7);
        app.world_mut()
            .resource_mut::<UiRuntimeResource>()
            .open_chat(&mut player);
        app.update();
        assert_eq!(
            app.world().get::<Window>(window).unwrap().ime_enabled,
            GAME_PLATFORM_KEYBOARD
        );
        assert_eq!(
            app.world()
                .resource::<crate::platform_text::KeyboardRequests>()
                .requested(window),
            GAME_PLATFORM_KEYBOARD
        );
        app.world_mut()
            .resource_mut::<UiRuntimeResource>()
            .close_chat();
        app.update();
        assert!(!app.world().get::<Window>(window).unwrap().ime_enabled);
    }
}

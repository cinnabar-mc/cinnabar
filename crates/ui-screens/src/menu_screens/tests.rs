use json_ui::{HitKind, RectOut};
use {super::*, launcher::menu::auth::AuthState};

#[test]
fn settings_context_exposes_every_registered_section_selector() {
    let context = settings_context(base_context());
    for (name, index) in SETTINGS_SECTIONS {
        assert_eq!(context.vars().get(*name), Some(&Value::from(*index)));
    }
}

#[test]
fn reconnect_regions_require_a_retryable_failure() {
    let mut shown = view(MenuScreen::Play);
    let button = region(HitKind::Button, Some("button.cinnabar_reconnect"));
    assert_eq!(action_for(&shown, &button), None);
    shown.disconnect_message = Some("network session failed: closed".into());
    assert_eq!(action_for(&shown, &button), None);
    shown.can_reconnect = true;
    assert_eq!(action_for(&shown, &button), Some(MenuAction::Reconnect));
}

fn view(screen: MenuScreen) -> MenuView {
    let mut view = launcher::menu::MenuView::new(true, "Steve".to_owned());
    view.over_world = true;
    view.screen = screen;
    view.auth_state = AuthState::SignedOut;
    view
}

fn region(kind: HitKind, pressed: Option<&str>) -> HitRegion {
    let rect = RectOut {
        x: 0.0,
        y: 0.0,
        w: 10.0,
        h: 10.0,
    };
    HitRegion {
        key: "/screen/button".to_owned(),
        name: "button".to_owned(),
        kind,
        rect,
        clip: rect,
        layer: 0,
        order: 0,
        follows_cursor: false,
        pressed: pressed.map(str::to_owned),
        control_name: None,
        collection_index: None,
        collection: None,
        enabled: true,
        checked: None,
        max_length: None,
        group_index: None,
        radio_index: None,
        renderer: None,
        drag_axes: [false; 2],
        sound: None,
        input: Default::default(),
        focus: None,
        widget: Default::default(),
        collections: Vec::new(),
        modal_root: None,
        transform: None,
        anim: None,
    }
}

fn reference(view: &MenuView) -> Option<&'static str> {
    screen_data(view, &|_| None).map(|screen| screen.reference)
}

#[test]
fn session_flows_open_their_vanilla_screens() {
    let mut connecting = view(MenuScreen::Play);
    connecting.connecting = true;
    assert_eq!(
        reference(&connecting),
        Some("progress.world_loading_progress_screen")
    );
    connecting.feeds.join = launcher::menu::JoinProgress::new(launcher::menu::JoinKind::Realm);
    assert_eq!(
        reference(&connecting),
        Some("progress.realms_stories_loading_progress_screen")
    );
    let mut dropped = view(MenuScreen::Play);
    dropped.disconnect_message = Some("Kicked".into());
    assert_eq!(reference(&dropped), Some(DISCONNECT_SCREEN));
}

// OreUI draws every route but invites, and each keeps its vanilla screen's scene policy.
#[test]
fn only_invites_draw_through_json_ui_while_every_route_keeps_its_scene_policy() {
    for &screen in MenuScreen::ALL {
        let shown = view(screen);
        assert!(!shown.out_of_game());
        let vanilla = launcher::menu::flow::menu_reference(screen);
        assert_eq!(
            scene_target(&shown).map(|(reference, _)| reference),
            vanilla
        );
        assert_eq!(
            reference(&shown),
            vanilla.filter(|_| screen == MenuScreen::Invite)
        );
    }
}

#[test]
fn pressed_buttons_dismiss_a_disconnect_and_leave_a_join() {
    let press = |view: &MenuView, id: &str| action_for(view, &region(HitKind::Button, Some(id)));
    let mut dropped = view(MenuScreen::Pause);
    dropped.disconnect_message = Some("Kicked".into());
    assert_eq!(
        press(&dropped, "button.menu_continue"),
        Some(MenuAction::DismissDialog)
    );
    let mut connecting = view(MenuScreen::Play);
    connecting.connecting = true;
    assert_eq!(
        press(&connecting, "button.menu_exit"),
        Some(MenuAction::AddBack)
    );
    assert_eq!(press(&connecting, "button.menu_play"), None);
}

/// A local world's loading screen wins over the plain connecting screen and cancels the open.
#[test]
fn local_world_progress_opens_the_loading_screen_with_cancel() {
    let mut opening = view(MenuScreen::Play);
    opening.connecting = true;
    opening.local.progress = Some(launcher::local_worlds::Progress::connecting("Home"));
    assert_eq!(reference(&opening), Some(LOCAL_WORLD_PROGRESS_SCREEN));
    let cancel = action_for(&opening, &region(HitKind::Button, Some("button.menu_exit")));
    assert_eq!(
        cancel,
        Some(MenuAction::LocalWorld(
            launcher::menu::LocalWorldAction::Back
        ))
    );
}

// The bar binds `#loading_bar_percentage` as its `#clip_ratio`, so the share it keeps is the share done.
#[test]
fn local_world_download_bar_fills_with_the_bytes_done() {
    let files = [
        ("ui/_global_variables.json", "{}"),
        (
            "ui/_ui_defs.json",
            r#"{"ui_defs":["ui/progress_screen.json"]}"#,
        ),
        (
            "ui/progress_screen.json",
            r##"{"namespace":"progress","world_convert_modal_progress_screen":{"type":"panel","size":[100,5],"controls":[{"fill":{"type":"image","texture":"textures/ui/experiencebarfull","clip_direction":"left","clip_pixelperfect":false,"bindings":[{"binding_name":"#loading_bar_percentage","binding_name_override":"#clip_ratio"}]}}]}}"##,
        ),
    ];
    let catalog =
        json_ui::Catalog::from_files(files.iter().map(|(path, text)| (*path, text.as_bytes())))
            .unwrap();
    let mut opening = view(MenuScreen::Play);
    opening.local.progress = Some(launcher::local_worlds::Progress {
        stage: launcher::local_worlds::Stage::DownloadingServer,
        fraction: Some(0.882),
        detail: "72.2 / 81.8 MB".to_owned(),
    });
    let screen = screen_data(&opening, &|_| None).unwrap();
    let resolved = json_ui::resolve(&catalog, screen.reference, &screen.context)
        .control
        .unwrap();
    let library = json_ui::CatalogLibrary {
        catalog: &catalog,
        context: &screen.context,
    };
    let bound = json_ui::bind(&resolved, &screen.data, &library);
    let env = json_ui::LayoutEnv {
        text: &crate::test_support::FixedText,
        textures: &crate::test_support::NoTextures,
    };
    let laid = json_ui::layout(&bound, [200.0, 100.0], &env);
    let clipped = laid.children[0].clip_ratio.unwrap_or(0.0);
    assert!((1.0 - clipped - 0.882).abs() < 1e-3, "clipped {clipped}");
}

#[test]
fn disconnect_is_never_a_json_ui_screen() {
    let mut shown = view(MenuScreen::Play);
    shown.disconnect_message = Some(launcher::menu::disconnect::from_server(
        "§cDisconnected\n§fTry again.",
    ));
    shown.can_reconnect = true;
    shown.over_world = false;
    assert!(screen_data(&shown, &|_| None).is_none());
}

#[test]
fn every_out_of_game_flow_rejects_json_ui_roots() {
    use launcher::menu::flow::MenuFlow;
    for &flow in MenuFlow::ALL {
        for &screen in MenuScreen::ALL {
            if screen.requires_session() {
                continue;
            }
            let mut shown = view(screen);
            shown.over_world = false;
            match flow {
                MenuFlow::Screen => {}
                MenuFlow::LocalProgress => {
                    shown.local.progress =
                        Some(launcher::local_worlds::Progress::connecting("Fixture"))
                }
                MenuFlow::Connecting => shown.connecting = true,
                MenuFlow::Disconnect => shown.disconnect_message = Some("closed".into()),
                MenuFlow::SignIn => {
                    // A standalone prompt belongs to the launcher, irrespective of its underlying route.
                    shown.screen = MenuScreen::Home;
                    shown.auth_state = AuthState::AwaitingCode {
                        uri: "https://example.invalid".into(),
                        code: "EXAMPLE".into(),
                    };
                }
                MenuFlow::RealmMembership => shown.realm_membership = Some(Default::default()),
            }
            assert_eq!(shown.flow(), flow);
            assert!(shown.out_of_game());
            assert!(
                screen_data(&shown, &|_| None).is_none(),
                "{flow:?}/{screen:?}"
            );
        }
    }
}

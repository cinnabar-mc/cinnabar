use super::*;
use crate::game_frame::configure_client_frame_schedule;
use bevy::ecs::schedule::{IntoSystemSet, NodeId, ScheduleGraph, Schedules, SystemSet};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use server_experience::{
    manifest::{Offer, Scope},
    negotiation::{Grant, VerifiedOffer},
    policy::WIRE_VERSION,
};
use std::collections::BTreeSet;
use {
    crate::{
        app::configure_client_production_frame_systems,
        runtime::world::drain_committed_ui_before_authority,
    },
    session_world::ClientWorld,
    ui_engine::test_support::fixture_font,
};

#[test]
fn server_only_block_availability_expires_without_a_personal_publisher() {
    use bevy::ecs::system::RunSystemOnce;
    use render_scene::mod_scene::retained::DrawingFrame;
    let mut app = join_app(State::Disabled);
    app.world_mut()
        .resource_mut::<DrawingFrame>()
        .loaded_blocks
        .insert([0; 3]);
    app.world_mut()
        .run_system_once(crate::modding::anchors::publish_frame)
        .unwrap();
    assert!(
        app.world()
            .resource::<DrawingFrame>()
            .loaded_blocks
            .is_empty()
    );
}

/// The production frame must clear the actor limit's exemption once no mod can outline.
#[test]
fn actor_outlines_end_when_no_mod_may_draw_them() {
    use client_presentation::camera::CameraSettingsAuthority;
    let mut app = join_app(State::Disabled);
    let mut camera = CameraSettingsAuthority::default();
    camera.set_outlines_actors(true);
    app.insert_resource(camera);
    app.update();
    assert!(
        !app.world()
            .resource::<CameraSettingsAuthority>()
            .outlines_actors()
    );
}

/// Finds a real production system node in Bevy's unbuilt schedule graph.
fn system_node<M>(graph: &ScheduleGraph, system: impl IntoSystemSet<M>) -> NodeId {
    let parent = NodeId::Set(
        graph
            .system_sets
            .get_key(system.into_system_set().intern())
            .unwrap(),
    );
    graph
        .systems
        .iter()
        .find(|(key, _, _)| {
            graph
                .hierarchy()
                .graph()
                .contains_edge(parent, NodeId::System(*key))
        })
        .map(|(key, _, _)| NodeId::System(key))
        .unwrap()
}

/// A verified offer.
fn offer() -> VerifiedOffer {
    VerifiedOffer {
        offer: Offer {
            version: WIRE_VERSION,
            audience: "127.0.0.1:19132".into(),
            server_key: String::new(),
            revision: 1,
            scope: Scope {
                permissions: BTreeSet::new(),
                origins: BTreeSet::new(),
                memory_bytes: 0,
                gpu_bytes: 0,
                personal_mods: Default::default(),
            },
            packages: Vec::new(),
            fallback: String::new(),
            carrier: protocol::EXPERIENCE_CHANNEL.into(),
        },
        digest: String::new(),
    }
}

/// The controller over a closed menu, as on the join's loading screen, saving trust to a
/// private temporary file.
fn join_app(state: State) -> App {
    use bevy::input::{keyboard::KeyboardInput, mouse::MouseButtonInput};
    let mut runtime = UiRuntime::new(1);
    runtime.session.experiences.session.state = state;
    let mut app = App::new();
    app.insert_resource(MenuRuntime::new(false, 2, "Test".into()))
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiPresentationResource(Box::new(
            client_ui::test_support::mini_engine_presentation(),
        )))
        .insert_resource(NetworkHandle::<PackApplication>::disconnected())
        .init_resource::<ClientWorld>()
        .init_resource::<session_world::FatalError>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<bevy::input::mouse::MouseWheel>();
    app.world_mut().spawn((
        Window {
            focused: true,
            ..default()
        },
        PrimaryWindow,
    ));
    app.add_plugins(client_extensions::ClientExtensionsPlugin);
    configure(&mut app);
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let mut service = app.world_mut().resource_mut::<ExperienceService>();
    service.generation = 1;
    service.settings = Some(Settings::default());
    service.settings_path = std::env::temp_dir().join(format!(
        "cinnabar-experience-popup-{}-{}.json",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    app
}

/// Presents one frame, as the renderer does between controller updates.
fn present(app: &mut App) {
    app.world_mut()
        .resource_scope(|world, mut presentation: Mut<UiPresentationResource>| {
            presentation
                .build(
                    world.resource::<client_state::PlayerRuntime>(),
                    world.resource::<UiRuntimeResource>(),
                    0,
                    [1280, 720],
                    ui::DpiScale::new(1.0).unwrap(),
                )
                .unwrap();
        });
}

fn consent_owned(app: &App) -> bool {
    app.world().resource::<client_state::ConsentInput>().0
}

#[test]
fn a_new_offer_wakes_a_settled_service_on_the_arrival_frame() {
    let mut app = join_app(State::Inert);
    app.update();
    app.update();
    assert!(!consent_owned(&app));
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .session
        .state = State::Offered(offer());
    app.update();
    assert!(consent_owned(&app));
}

#[test]
fn join_offer_opens_the_trusted_popup_and_owns_input_without_a_menu() {
    let mut app = join_app(State::Offered(offer()));
    app.update();
    assert!(consent_owned(&app));
    present(&mut app);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .experience_prompt_visible()
    );
}

#[test]
fn popup_keys_answer_the_offer_and_then_release_input() {
    use server_experience::trust::Decision;
    for (key, remembered) in [
        (KeyCode::Escape, None),
        (KeyCode::F8, Some(Decision::Never)),
    ] {
        let mut app = join_app(State::Offered(offer()));
        app.update();
        present(&mut app);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.update();
        assert!(
            matches!(
                app.world()
                    .resource::<UiRuntimeResource>()
                    .session
                    .experiences
                    .session
                    .state,
                State::Disabled
            ),
            "{key:?} must answer the offer"
        );
        let service = app.world().resource::<ExperienceService>();
        let path = service.settings_path.clone();
        let decision = service
            .settings
            .as_ref()
            .unwrap()
            .decision(&offer().offer)
            .unwrap();
        assert_eq!(decision, remembered, "{key:?}");
        assert!(consent_owned(&app), "the answering frame stays consent's");
        app.update();
        assert!(
            !consent_owned(&app),
            "{key:?} must return input to the game"
        );
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn running_or_disabled_experiences_never_open_the_popup() {
    let grant = Grant {
        offer: offer(),
        session: "session".into(),
        connection: "connection".into(),
        subclient: 0,
        wire: server_experience::negotiation::Wire::v1(),
    };
    for state in [State::Disabled, State::Granted(grant)] {
        let mut app = join_app(state);
        app.update();
        present(&mut app);
        assert!(!consent_owned(&app));
        assert!(
            !app.world()
                .resource::<UiPresentationResource>()
                .mod_ui()
                .experience_prompt_visible()
        );
    }
}

/// A granted experience still polls every frame. Only new chrome or revocation wakes the HUD.
#[test]
fn steady_experience_chrome_preserves_ui_change_ticks() {
    let grant = Grant {
        offer: offer(),
        session: "session".into(),
        connection: "connection".into(),
        subclient: 0,
        wire: server_experience::negotiation::Wire::v1(),
    };
    let mut app = join_app(State::Granted(grant));
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .session
        .notice = Some("Status".into());
    let ticks = |app: &App| {
        (
            app.world()
                .resource_ref::<UiRuntimeResource>()
                .last_changed(),
            app.world()
                .resource_ref::<UiPresentationResource>()
                .last_changed(),
        )
    };
    app.update();
    present(&mut app);
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .has_experience_chrome()
    );
    let steady = ticks(&app);
    app.update();
    assert_eq!(ticks(&app), steady);
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .session
        .notice = Some("New status".into());
    app.update();
    let updated = ticks(&app);
    assert_ne!(updated.1, steady.1);
    app.update();
    assert_eq!(ticks(&app), updated);
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .session
        .disable();
    app.update();
    let revoked = ticks(&app);
    assert_ne!(revoked.0, updated.0);
    assert_ne!(revoked.1, updated.1);
    assert!(
        !app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .has_experience_chrome()
    );
}

/// The last closed template remains installed, without invalidating every following frame.
#[test]
fn cached_closed_experience_modal_preserves_presentation_tick() {
    use bevy::ecs::system::RunSystemOnce;
    use server_experience::screen;
    use std::sync::Arc;

    let mut app = join_app(State::Disabled);
    let files = Arc::new(screen::Files {
        namespace: "demo".into(),
        templates: Default::default(),
        textures: Vec::new(),
    });
    let mut follow = |open: bool| {
        let files = Arc::clone(&files);
        app.world_mut()
            .run_system_once(move |mut presentation: ResMut<UiPresentationResource>| {
                let mut modal = screen::Modal::default();
                modal.open(open.then(|| "ui/terminal.json".into()));
                follow_modal(
                    &mut presentation,
                    Some(mod_ui::experience_modal::ExperienceModal {
                        bundle: "demo",
                        files: &files,
                        modal: &modal,
                    }),
                );
                assert!(presentation.mod_ui().has_experience_modal());
                assert_eq!(presentation.mod_ui().experience_modal_open(), open);
                presentation.last_changed()
            })
            .unwrap()
    };
    let open = follow(true);
    let closed = follow(false);
    assert_ne!(open, closed);
    assert_eq!(follow(false), closed);
    assert_ne!(follow(true), closed);
}

#[test]
fn only_an_unanswered_offer_or_a_download_holds_the_world_entry() {
    let mut extension = client_ui::experience_session::ExperienceSession::default();
    assert!(!extension.holds_world_entry());
    extension.marker = Some(std::sync::Arc::from(&b"{}"[..]));
    assert!(
        extension.holds_world_entry(),
        "an unread marker can still offer"
    );
    extension.marker = None;
    extension.handled_marker = true;
    assert!(!extension.holds_world_entry());
    extension.session.state = State::Offered(offer());
    assert!(extension.holds_world_entry());
    extension
        .session
        .choose(Choice::Once, &mut Settings::default(), 0)
        .unwrap();
    assert!(extension.downloading().is_some() && extension.holds_world_entry());
    extension.session.downloaded(0).unwrap();
    assert!(matches!(extension.session.state, State::Awaiting(_)));
    // Dragonfly reads the hello only after the client initializes, so the handshake must not wait.
    assert!(!extension.holds_world_entry());
}

#[test]
fn stopped_client_part_clears_visuals_before_the_camera_samples_them() {
    use crate::environment::ClientPartEnvironment;
    let mut app = join_app(State::Disabled);
    configure_client_frame_schedule(&mut app);
    app.world_mut()
        .resource_mut::<ClientPartEnvironment>()
        .hidden_visuals
        .nausea = true;
    app.add_systems(
        Update,
        (|environment: Res<ClientPartEnvironment>| assert!(!environment.hidden_visuals.nausea))
            .in_set(ClientFrameSet::Camera),
    );
    app.update();
}

#[test]
fn controller_follows_committed_drain_before_semantic_input() {
    let mut app = App::new();
    app.insert_resource(MenuRuntime::new(false, 2, "Test".into()));
    configure_client_frame_schedule(&mut app);
    configure_client_production_frame_systems(&mut app);
    app.add_plugins(client_extensions::ClientExtensionsPlugin);
    configure(&mut app);
    let schedules = app.world().resource::<Schedules>();
    let graph = schedules.get(Update).unwrap().graph();
    let drain = NodeId::Set(
        graph
            .system_sets
            .get_key(
                drain_committed_ui_before_authority
                    .into_system_set()
                    .intern(),
            )
            .unwrap(),
    );
    assert!(
        graph
            .dependency()
            .graph()
            .contains_edge(drain, system_node(graph, drive))
    );
    let semantic = NodeId::Set(
        graph
            .system_sets
            .get_key(ClientFrameSet::SemanticSample.intern())
            .unwrap(),
    );
    assert!(
        graph
            .dependency()
            .graph()
            .contains_edge(system_node(graph, drive), semantic)
    );

    let mut schedules = app.world_mut().remove_resource::<Schedules>().unwrap();
    let result = schedules
        .get_mut(Update)
        .unwrap()
        .initialize(app.world_mut());
    app.world_mut().insert_resource(schedules);
    assert!(result.is_ok(), "experience schedule: {:?}", result.err());
}

#[test]
fn committed_dimension_transition_revokes_live_runtime_in_the_same_frame() {
    let player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 42,
        local_player_unique_id: 1,
        player_position: [0.0, 70.0, 0.0],
        world_spawn_position: [0, 70, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let old_epoch = stream.form_dimension_epoch();
    stream
        .submit(
            1,
            protocol::WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                dimension: 1,
                position: [0.0, 70.0, 0.0],
                ..Default::default()
            }),
        )
        .unwrap();
    stream.poll([0.0, 70.0, 0.0], 0);
    let new_epoch = stream.form_dimension_epoch();
    assert_ne!(old_epoch, new_epoch);
    let grant = Grant {
        offer: offer(),
        session: "session".into(),
        connection: "connection".into(),
        subclient: 0,
        wire: server_experience::negotiation::Wire::v1(),
    };
    let mut runtime = UiRuntime::new(1);
    runtime.session.experiences.epoch = old_epoch;
    runtime.session.experiences.active = true;
    runtime.session.experiences.session.state = State::Granted(grant.clone());
    let mut app = App::new();
    app.insert_resource(MenuRuntime::new(false, 2, "Test".into()))
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .insert_resource(NetworkHandle::<PackApplication>::disconnected())
        .insert_resource(ClientWorld::with_stream(stream))
        .init_resource::<session_world::FatalError>()
        .init_resource::<client_presentation::environment::WorldClock>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<bevy::input::mouse::MouseWheel>()
        .add_message::<bevy::input::keyboard::KeyboardInput>()
        .add_message::<bevy::input::mouse::MouseButtonInput>()
        .add_systems(Update, drain_committed_ui_before_authority);
    configure_client_frame_schedule(&mut app);
    app.add_plugins(client_extensions::ClientExtensionsPlugin);
    configure(&mut app);
    let mut service = app.world_mut().resource_mut::<ExperienceService>();
    service.generation = 1;
    service.live = Some(
        super::super::live::Live::start(
            grant,
            Vec::new(),
            &mod_host::presentation::Context {
                connection: 1,
                epoch: old_epoch,
                ..Default::default()
            },
            0,
            PathBuf::new().as_path(),
            PathBuf::new().as_path(),
        )
        .unwrap(),
    );
    app.update();
    let extension = &app
        .world()
        .resource::<UiRuntimeResource>()
        .session
        .experiences;
    assert_eq!(extension.epoch, new_epoch);
    assert!(matches!(extension.session.state, State::Disabled));
    assert!(!extension.active);
    assert!(app.world().resource::<ExperienceService>().live.is_none());
}

#[test]
fn unadvertised_experience_preserves_input_and_rendered_menu() {
    let player_runtime = client_state::PlayerRuntime(player_state::PlayerState::new(1));

    use bevy::input::{keyboard::KeyboardInput, mouse::MouseButtonInput};
    use client_ui::test_support::pack_harness;
    use client_ui::ui_runtime::presentation::forms::snapshot;
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping unadvertised_experience_preserves_input_and_rendered_menu: fixture unavailable; requires installed local carriers (make assets)"
        );
        return;
    };
    let runtime = UiRuntime::new(1);
    let menu = MenuRuntime::new(true, 2, "Test".into());
    presentation.set_menu_view(Some(menu.view()));
    let before = presentation
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    snapshot::write(&before, "experience-unadvertised-before");
    let mut app = App::new();
    app.insert_resource(menu)
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(player_runtime.clone())
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(NetworkHandle::<PackApplication>::disconnected())
        .init_resource::<ClientWorld>()
        .init_resource::<session_world::FatalError>()
        .init_resource::<Time<Real>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .add_message::<bevy::input::mouse::MouseWheel>();
    app.add_plugins(client_extensions::ClientExtensionsPlugin);
    configure(&mut app);
    app.world_mut()
        .resource_mut::<ButtonInput<KeyCode>>()
        .press(KeyCode::Escape);
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    app.update();
    assert!(!app.world().resource::<client_state::ConsentInput>().0);
    assert!(
        app.world()
            .resource::<ButtonInput<KeyCode>>()
            .just_pressed(KeyCode::Escape)
    );
    assert!(
        app.world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left)
    );
    let service = app.world().resource::<ExperienceService>();
    assert!(service.settings.is_none());
    assert!(service.download.is_none());
    assert!(service.live.is_none());
    let runtime = app.world().resource::<UiRuntimeResource>().clone();
    let after = app
        .world_mut()
        .resource_mut::<UiPresentationResource>()
        .build(
            &player_runtime,
            &runtime,
            0,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    snapshot::write(&after, "experience-unadvertised-after");
    assert_eq!(snapshot::rasterize(&before), snapshot::rasterize(&after));
}

#[test]
fn consent_answer_retains_capture_return_through_its_owned_frame() {
    use bevy::window::{CursorGrabMode, CursorOptions};
    use client_state::CursorFocus;
    for key in [KeyCode::Escape, KeyCode::F8, KeyCode::F6] {
        let mut app = join_app(State::Offered(offer()));
        app.init_resource::<CursorFocus>()
            .init_resource::<client_state::ScreenFocus>()
            .insert_resource(client_presentation::camera::AutoFly::new(false))
            .init_resource::<bevy::input::mouse::AccumulatedMouseMotion>()
            .add_systems(
                Update,
                (
                    client_shell::menu::screen_focus::publish_screen_focus,
                    crate::camera::update_cursor_capture,
                )
                    .chain()
                    .after(client_state::ExperienceInputSet),
            );
        let window = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>()
            .single(app.world())
            .unwrap();
        app.world_mut().entity_mut(window).insert(CursorOptions {
            grab_mode: CursorGrabMode::Locked,
            visible: false,
            ..default()
        });
        app.update();
        present(&mut app);
        app.world_mut().get_mut::<Window>(window).unwrap().focused = false;
        app.world_mut()
            .resource_mut::<CursorFocus>()
            .begin_frame(false);
        app.update();
        app.world_mut().get_mut::<Window>(window).unwrap().focused = true;
        app.world_mut()
            .resource_mut::<CursorFocus>()
            .begin_frame(true);
        app.update();
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(key);
        app.world_mut()
            .resource_mut::<CursorFocus>()
            .record_activation(true);
        app.update();
        assert!(consent_owned(&app));
        assert!(!matches!(
            app.world()
                .resource::<UiRuntimeResource>()
                .session
                .experiences
                .session
                .state,
            State::Offered(_)
        ));
        assert_eq!(
            app.world().get::<CursorOptions>(window).unwrap().grab_mode,
            CursorGrabMode::None
        );
        app.world_mut()
            .resource_mut::<CursorFocus>()
            .begin_frame(true);
        app.update();
        assert!(!consent_owned(&app));
        assert_eq!(
            app.world().get::<CursorOptions>(window).unwrap().grab_mode,
            CursorGrabMode::Locked,
            "{key:?}"
        );
        let path = app
            .world()
            .resource::<ExperienceService>()
            .settings_path
            .clone();
        let _ = std::fs::remove_file(path);
    }
}

/// A hotbar key over a main-inventory slot of the focused modal sends the swap with no inventory
/// window open, as the modal shows the player's cells over gameplay.
#[test]
fn a_modal_hotbar_key_over_an_inventory_slot_sends_its_swap() {
    use protocol::{ContainerIdentity, InventoryContentEvent, InventoryEvent};
    use ui_screens::container_actions::InventoryCellHit;
    let mut app = join_app(State::Disabled);
    {
        let mut player = app
            .world_mut()
            .resource_mut::<client_state::PlayerRuntime>();
        let ledger = player.inventory.ledger_mut();
        ledger.apply(&InventoryEvent::Authority(
            protocol::InventoryAuthority::Server,
        ));
        let mut slots = vec![protocol::NetworkItemStack::empty(); 36];
        let mut diamonds = protocol::NetworkItemStack::empty();
        diamonds.network_id = 6;
        diamonds.count = 32;
        diamonds.stack_network_id = 9;
        slots[9] = diamonds;
        ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(0),
            slots: slots.into(),
            storage_item: protocol::NetworkItemStack::empty(),
        }));
    }
    app.world_mut().resource_mut::<ExperienceService>().hotbar =
        Some((InventoryCellHit::Player(9), vec![KeyCode::Digit3]));
    app.world_mut().run_system_cached(modal_hotbar).unwrap();
    let mut player = app
        .world_mut()
        .resource_mut::<client_state::PlayerRuntime>();
    let ledger = player.inventory.ledger_mut();
    assert!(ledger.displayed_stack(9).is_none());
    assert_eq!(ledger.displayed_stack(2).unwrap().count, 32);
    assert!(ledger.pending_batch().unwrap().is_some());
}

#[test]
fn a_new_offers_download_drops_the_previous_runtime() {
    let mut app = join_app(State::Downloading(offer()));
    let cache = tempfile::tempdir().unwrap();
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .epoch = 1;
    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .session
        .experiences
        .downloaded = 9;
    let mut service = app.world_mut().resource_mut::<ExperienceService>();
    service.cache_root = cache.path().into();
    service.bundles = Some(Vec::new());
    service.live = Some(
        super::super::live::Live::start(
            Grant {
                offer: offer(),
                session: "session".into(),
                connection: "connection".into(),
                subclient: 0,
                wire: server_experience::negotiation::Wire::v1(),
            },
            Vec::new(),
            &mod_host::presentation::Context {
                connection: 1,
                epoch: 1,
                ..Default::default()
            },
            0,
            PathBuf::new().as_path(),
            PathBuf::new().as_path(),
        )
        .unwrap(),
    );
    app.update();
    let service = app.world().resource::<ExperienceService>();
    assert!(service.download.is_some());
    assert!(service.live.is_none() && service.bundles.is_none());
    let extension = &app
        .world()
        .resource::<UiRuntimeResource>()
        .session
        .experiences;
    assert_eq!(extension.downloading(), Some((0, 0)), "the bar starts over");
}

/// Guest code must stop with its session, not when the release thread frees the ended value.
#[test]
fn the_next_session_stops_the_runtime_in_place_and_keeps_only_settings() {
    let grant = Grant {
        offer: offer(),
        session: "session".into(),
        connection: "connection".into(),
        subclient: 0,
        wire: server_experience::negotiation::Wire::v1(),
    };
    let cache = tempfile::tempdir().unwrap();
    let mut service = ExperienceService::new("trust.json".into(), cache.path().into());
    service.settings = Some(Settings::default());
    service.generation = 7;
    service.bundles = Some(Vec::new());
    service.download =
        Some(server_experience::download::Download::start(offer(), cache.path().into()).unwrap());
    service.live = Some(
        super::super::live::Live::start(
            grant,
            Vec::new(),
            &mod_host::presentation::Context {
                connection: 1,
                epoch: 1,
                ..Default::default()
            },
            0,
            PathBuf::new().as_path(),
            PathBuf::new().as_path(),
        )
        .unwrap(),
    );
    service.hotbar = Some((
        ui_screens::container_actions::InventoryCellHit::Player(9),
        vec![KeyCode::Digit3],
    ));

    let next = service.next_session();
    assert!(service.live.is_none() && service.download.is_none() && service.bundles.is_none());
    assert!(next.live.is_none() && next.download.is_none());
    assert_eq!(next.settings_path, PathBuf::from("trust.json"));
    assert_eq!(next.cache_root, cache.path());
    assert!(next.settings.is_some());
    assert_eq!(
        next.generation, 7,
        "drive must still see the session change"
    );
    assert!(next.bundles.is_none());
    assert!(next.hotbar.is_none());
}

/// The prompt lives in a resource the restart cannot reach, so `drive` must take it down.
#[test]
fn a_session_end_takes_down_the_ended_offers_prompt() {
    let mut app = join_app(State::Offered(offer()));
    app.update();
    let surfaces = |app: &App| {
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .has_experience_surfaces()
    };
    assert!(surfaces(&app) && consent_owned(&app));

    app.world_mut()
        .resource_mut::<UiRuntimeResource>()
        .begin_session(2);
    drop(session_scope::end_session(app.world_mut()));
    assert_eq!(app.world().resource::<ExperienceService>().generation, 1);
    app.update();
    assert_eq!(app.world().resource::<ExperienceService>().generation, 2);
    assert!(!surfaces(&app) && !consent_owned(&app));
}

/// A client without a way to run the mod must not hold the join behind a question about it.
#[test]
fn an_offer_this_client_cannot_run_is_never_asked_about() {
    let client = std::env::current_exe().unwrap();
    assert!(
        mod_host::helper::server_runtime_missing(&client).is_some(),
        "no helper is installed beside the test"
    );
    let mut app = join_app(State::Inert);
    let mut runtime = app.world_mut().resource_mut::<UiRuntimeResource>();
    let extension = &mut runtime.session.experiences;
    extension.select_destination("127.0.0.1:19132");
    let marker = include_bytes!("../../../../tools/localserver/cinnabarext/testdata/marker.json");
    assert!(
        VerifiedOffer::read(marker, "127.0.0.1:19132").is_ok(),
        "the offer itself is one a client would take"
    );
    extension.marker = Some(std::sync::Arc::from(&marker[..]));
    app.update();

    let extension = &app
        .world()
        .resource::<UiRuntimeResource>()
        .session
        .experiences;
    assert!(extension.handled_marker);
    assert!(matches!(extension.session.state, State::Disabled));
    assert!(extension.session.notice.is_none());
    assert!(!consent_owned(&app));
}

/// The server answers only after the client is in the world, so a slow join can't use up the time
/// that the handshake allows.
#[test]
fn a_slow_join_does_not_time_out_the_handshake() {
    let mut app = join_app(State::Downloading(offer()));
    app.insert_resource(ClientWorld::with_stream(chunk_pipeline::WorldStream::new(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
    )));
    let mut runtime = app.world_mut().resource_mut::<UiRuntimeResource>();
    let session = &mut runtime.session.experiences.session;
    session.downloaded(0).unwrap();
    session.take_outbound().unwrap();
    // The clock's first update only sets its start.
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .update_with_duration(std::time::Duration::ZERO);
    let mut after = |seconds: u64, joining: bool| {
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .session_mut()
            .joining = joining;
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .update_with_duration(std::time::Duration::from_secs(seconds));
        app.update();
        let runtime = app.world().resource::<UiRuntimeResource>();
        matches!(
            runtime.session.experiences.session.state,
            State::Awaiting(_)
        )
    };
    assert!(after(40, true), "still joining");
    assert!(after(14, false), "the server has 15 seconds from here");
    assert!(!after(2, false));
}

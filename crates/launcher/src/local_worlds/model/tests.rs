use super::super::world::{
    Difficulty, Generator, Prefs, Setup, SetupState, UnavailableReason, World, WorldStatus,
    WorldUpdate,
};
use bridge::{Backend, GameMode, WorldState};

use super::super::progress::Stage;
use super::super::prompt::{DOCKER_URL, Prompt, PromptButton, PromptFor, PromptKind};
use super::super::tab::Tab;
use super::*;

fn world(id: &str, name: &str) -> World {
    World {
        options: Default::default(),
        id: id.to_owned(),
        name: name.to_owned(),
        game_mode: GameMode::Survival,
        generator: Generator::Flat,
        difficulty: Difficulty::Normal,
        backend: Backend::LegacyDragonfly,
        seed: 1,
        created_unix: 0,
        last_played_unix: 0,
        options_unavailable: false,
        size_bytes: 0,
    }
}

fn status(state: WorldState, id: &str) -> WorldStatus {
    WorldStatus {
        state,
        world_id: Some(id.to_owned()),
        backend: None,
        paused: false,
        pause_supported: true,
        error: None,
        setup: None,
        backend_unavailable_reason: None,
        max_players: None,
    }
}

fn setup(state: SetupState) -> Setup {
    Setup {
        state,
        version: None,
        bytes_done: 0,
        bytes_total: 0,
        layers_done: 0,
        layers_total: 0,
        eula_accepted: true,
        error: None,
        runtime: "container".to_owned(),
        reason: None,
    }
}

fn loaded(names: &[&str]) -> WorldsMenu {
    let mut menu = WorldsMenu::default();
    assert_eq!(menu.update(Input::Refresh), vec![Effect::List]);
    menu.apply(Event::Listed(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| world(&format!("id{i}"), n))
            .collect(),
    ));
    menu
}

#[test]
fn refresh_selects_first_world_and_keeps_selection_by_id() {
    let mut menu = loaded(&["a", "b", "c"]);
    assert_eq!(menu.selected().map(|w| w.name.as_str()), Some("a"));
    menu.update(Input::Select(2));
    menu.update(Input::Refresh);
    menu.apply(Event::Listed(vec![world("new", "n"), world("id2", "c")]));
    assert_eq!(menu.selected().map(|w| w.id.as_str()), Some("id2"));
}

#[test]
fn empty_list_has_no_selection_and_ignores_actions() {
    let mut menu = loaded(&[]);
    assert!(menu.selected().is_none());
    assert!(menu.update(Input::Play).is_empty());
    assert!(menu.update(Input::BeginEdit(0)).is_empty());
    assert_eq!(menu.screen(), Screen::List);
}

/// The whole mock-core path: create, the list gains the world, and it opens, polls and hands off.
#[test]
fn create_lists_the_world_then_launches_it_through_every_stage() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    assert_eq!(menu.screen(), Screen::Create);
    menu.update(Input::SetName("  ".to_owned()));
    assert!(menu.update(Input::SubmitCreate).is_empty());
    assert!(menu.form_error().is_some());
    menu.update(Input::SetName("Fresh".to_owned()));
    menu.update(Input::SetSeed("0".to_owned()));
    menu.update(Input::SetGameMode(GameMode::Creative));
    let effects = menu.update(Input::SubmitCreate);
    let [Effect::Create(new_world)] = effects.as_slice() else {
        panic!("expected one create effect, got {effects:?}");
    };
    assert_eq!(
        (new_world.name.as_str(), new_world.seed, new_world.game_mode),
        ("Fresh", Some(0), GameMode::Creative)
    );
    assert!(
        menu.update(Input::SubmitCreate).is_empty(),
        "busy blocks double submit"
    );

    let mut created = world("fresh", "Fresh");
    created.backend = Backend::Bds;
    assert_eq!(
        menu.apply(Event::Created(created)),
        vec![Effect::Open("fresh".to_owned())],
        "a new world is entered at once"
    );
    assert_eq!(menu.worlds().len(), 2);
    assert_eq!(menu.worlds()[0].id, "fresh");
    assert_eq!(menu.screen(), Screen::Opening);

    let mut stages = vec![menu.progress().expect("progress").stage];
    for state in [
        SetupState::CheckingRuntime,
        SetupState::PullingImage,
        SetupState::Downloading,
        SetupState::Unpacking,
        SetupState::Ready,
    ] {
        let mut starting = status(WorldState::Starting, "fresh");
        starting.backend = Some(Backend::Bds);
        starting.setup = Some(setup(state));
        assert_eq!(
            menu.apply(Event::Status(starting)),
            vec![Effect::PollStatus]
        );
        stages.push(menu.progress().expect("progress").stage);
    }
    assert_eq!(
        stages,
        [
            Stage::StartingServer,
            Stage::CheckingDocker,
            Stage::PullingImage,
            Stage::DownloadingServer,
            Stage::InstallingServer,
            Stage::StartingServer,
        ]
    );
    assert!(menu.take_ready().is_none());
    assert!(
        menu.apply(Event::Status(status(WorldState::Running, "fresh")))
            .is_empty()
    );
    assert!(menu.view().busy);
    assert!(menu.update(Input::Play).is_empty());
    assert_eq!(menu.take_ready().as_deref(), Some("fresh"));
    assert!(!menu.busy());
    assert!(menu.take_ready().is_none());
    assert_eq!((menu.screen(), menu.progress()), (Screen::List, None));
}

#[test]
fn delete_lives_behind_edit_and_needs_confirmation() {
    let mut menu = loaded(&["a", "b"]);
    assert!(menu.update(Input::RequestDelete).is_empty());
    assert!(
        menu.update(Input::ConfirmDelete).is_empty(),
        "no delete without the confirm screen"
    );
    menu.update(Input::BeginEdit(1));
    assert_eq!(menu.screen(), Screen::Edit);
    menu.update(Input::RequestDelete);
    assert_eq!(menu.screen(), Screen::ConfirmDelete);
    menu.update(Input::Back);
    assert_eq!(
        (menu.screen(), menu.worlds().len()),
        (Screen::Edit, 2),
        "cancel returns to the settings"
    );
    menu.update(Input::RequestDelete);
    assert_eq!(
        menu.update(Input::ConfirmDelete),
        vec![Effect::Delete("id1".to_owned())]
    );
    menu.apply(Event::Deleted("id1".to_owned()));
    assert_eq!(menu.worlds().len(), 1);
    assert_eq!(menu.selected().map(|w| w.id.as_str()), Some("id0"));
    assert_eq!(menu.screen(), Screen::List);
}

#[test]
fn back_keeps_submitted_deletion_busy_until_its_reply() {
    for reply in [
        Event::Deleted("id1".to_owned()),
        Event::Failed("delete failed".to_owned()),
    ] {
        let mut menu = loaded(&["a", "b"]);
        menu.update(Input::BeginEdit(1));
        menu.update(Input::RequestDelete);
        assert_eq!(
            menu.update(Input::ConfirmDelete),
            vec![Effect::Delete("id1".to_owned())]
        );
        assert!(menu.update(Input::Back).is_empty());
        assert_eq!((menu.screen(), menu.busy()), (Screen::Edit, true));
        for input in [
            Input::PlayFromEdit,
            Input::RequestDelete,
            Input::ConfirmDelete,
            Input::SubmitEdit,
            Input::Back,
        ] {
            assert!(
                menu.update(input).is_empty(),
                "a submitted delete owns the pending mutation"
            );
            assert!(menu.busy());
        }
        let succeeded = matches!(reply, Event::Deleted(_));
        assert!(menu.apply(reply).is_empty());
        assert!(!menu.busy());
        if succeeded {
            assert_eq!(menu.screen(), Screen::List);
            assert_eq!(menu.worlds().len(), 1);
        } else {
            assert_eq!(menu.screen(), Screen::Error);
            assert_eq!(menu.worlds().len(), 2);
            assert!(menu.update(Input::Back).is_empty());
            assert_eq!(menu.screen(), Screen::Edit);
            assert_eq!(
                menu.update(Input::PlayFromEdit),
                vec![Effect::Open("id1".to_owned())]
            );
        }
    }
}

#[test]
fn edit_prefills_validates_and_sends_only_changes() {
    let mut menu = loaded(&["Old"]);
    menu.update(Input::BeginEdit(0));
    assert_eq!(menu.edit_form().map(|e| e.name.as_str()), Some("Old"));
    menu.update(Input::SetEditName(String::new()));
    assert!(menu.update(Input::SubmitEdit).is_empty());
    assert!(menu.form_error().is_some());
    menu.update(Input::SetEditName(" New ".to_owned()));
    menu.update(Input::SetDifficulty(Difficulty::Hard));
    assert_eq!(
        menu.update(Input::SubmitEdit),
        vec![Effect::Update {
            id: "id0".to_owned(),
            update: WorldUpdate {
                options: None,
                name: Some("New".to_owned()),
                game_mode: None,
                difficulty: Some(Difficulty::Hard),
            },
        }]
    );
    let mut saved = world("id0", "New");
    saved.difficulty = Difficulty::Hard;
    menu.apply(Event::Updated(saved));
    assert_eq!(menu.selected().map(|w| w.name.as_str()), Some("New"));
    assert_eq!(menu.screen(), Screen::List);

    menu.update(Input::BeginEdit(0));
    assert!(
        menu.update(Input::SubmitEdit).is_empty(),
        "unchanged settings send nothing"
    );
    assert_eq!(menu.screen(), Screen::List);
}

#[test]
fn templates_show_the_empty_state_and_back_returns() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::OpenTemplates);
    assert_eq!(menu.screen(), Screen::Templates);
    menu.update(Input::Back);
    assert_eq!(menu.screen(), Screen::List);
}

#[test]
fn opening_failure_shows_error_and_clears_core_failure() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Play);
    let mut failed = status(WorldState::Failed, "id0");
    failed.error = Some("server exited".to_owned());
    assert_eq!(menu.apply(Event::Status(failed)), vec![Effect::Close]);
    assert_eq!(
        (menu.screen(), menu.error()),
        (Screen::Error, Some("server exited"))
    );
    assert!(menu.take_ready().is_none());
    menu.update(Input::Back);
    assert_eq!((menu.screen(), menu.error()), (Screen::List, None));
}

#[test]
fn back_while_opening_closes_and_ignores_late_status() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Play);
    assert_eq!(menu.update(Input::Back), vec![Effect::Close]);
    assert_eq!(menu.screen(), Screen::List);
    assert!(
        menu.apply(Event::Status(status(WorldState::Running, "id0")))
            .is_empty()
    );
    assert!(
        menu.take_ready().is_none(),
        "a cancelled open must not hand off"
    );
}

#[test]
fn cancelled_open_ignores_a_late_eula_request() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Play);
    assert_eq!(menu.update(Input::Back), vec![Effect::Close]);
    assert!(menu.apply(Event::EulaRequired("id0".into())).is_empty());
    assert_eq!(menu.screen(), Screen::List);
    assert!(menu.update(Input::AcceptEula).is_empty());
}

#[test]
fn cancelled_open_cannot_prompt_for_another_world() {
    let mut menu = loaded(&["a", "b"]);
    menu.update(Input::Play);
    menu.update(Input::Back);
    menu.update(Input::Select(1));
    menu.update(Input::Play);
    menu.apply(Event::EulaRequired("id0".into()));
    assert_eq!(menu.screen(), Screen::Opening);
    menu.apply(Event::Status(status(WorldState::Running, "id1")));
    assert_eq!(menu.take_ready().as_deref(), Some("id1"));
}

#[test]
fn status_for_another_world_is_ignored() {
    let mut menu = loaded(&["a", "b"]);
    menu.update(Input::Play);
    assert!(
        menu.apply(Event::Status(status(WorldState::Running, "id1")))
            .is_empty()
    );
    assert!(menu.take_ready().is_none());
    assert_eq!(menu.screen(), Screen::Opening);
}

#[test]
fn request_failure_surfaces_message_and_unblocks() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Refresh);
    assert!(menu.busy());
    assert!(
        menu.apply(Event::Failed(
            "Local world service is unavailable".to_owned()
        ))
        .is_empty()
    );
    assert_eq!(menu.screen(), Screen::Error);
    assert!(!menu.busy());
}

fn with_reason(reason: UnavailableReason) -> BdsStatus {
    BdsStatus {
        setup: Some(setup(SetupState::Unsupported)),
        unavailable: Some(reason),
    }
}

fn docker_menu(reason: UnavailableReason, names: &[&str]) -> WorldsMenu {
    let mut menu = loaded(names);
    menu.apply(Event::Prefs(Prefs::default(), with_reason(reason)));
    menu
}

fn prompt(kind: PromptKind, blocking: PromptFor) -> Option<Prompt> {
    Some(Prompt { kind, blocking })
}

/// The core probes Docker after startup, so the menu keeps reading prefs until a verdict arrives.
#[test]
fn prefs_are_polled_until_docker_detection_settles() {
    let mut menu = loaded(&["a"]);
    let checking = BdsStatus {
        setup: Some(setup(SetupState::CheckingRuntime)),
        ..Default::default()
    };
    assert_eq!(
        menu.apply(Event::Prefs(Prefs::default(), checking)),
        vec![Effect::PollPrefs]
    );
    assert!(
        menu.apply(Event::Prefs(
            Prefs::default(),
            with_reason(UnavailableReason::DockerNotRunning)
        ))
        .is_empty()
    );
    assert!(menu.update(Input::BeginCreate).is_empty());
    assert_eq!(menu.screen(), Screen::Create);
}

#[test]
fn no_backend_reason_never_shows_the_docker_modal() {
    let mut menu = loaded(&["a"]);
    menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default()));
    menu.update(Input::BeginCreate);
    assert_eq!(menu.screen(), Screen::Create);
    assert_eq!(menu.create_form().generator, Generator::Normal);
}

const REDETECT: Effect = Effect::SetPrefs {
    dismiss_docker_prompt: false,
    redetect: true,
};

/// Submits the create form against a stale verdict and answers the fresh probe with `reason`.
fn submit_against(menu: &mut WorldsMenu, reason: UnavailableReason) {
    assert_eq!(menu.update(Input::SubmitCreate), vec![REDETECT]);
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::Checking, PromptFor::CreateBds)
    );
    assert!(
        menu.apply(Event::Prefs(Prefs::default(), with_reason(reason)))
            .is_empty()
    );
}

#[test]
fn missing_docker_prompt_links_retries_and_preserves_the_form() {
    for generator in [Generator::Normal, Generator::Flat] {
        let mut menu = docker_menu(UnavailableReason::DockerMissing, &[]);
        menu.update(Input::BeginCreate);
        menu.update(Input::SetName("My saved form".into()));
        menu.update(Input::SetSeed("-7".into()));
        menu.update(Input::SetFlat(generator == Generator::Flat));
        submit_against(&mut menu, UnavailableReason::DockerMissing);
        assert_eq!(
            menu.prompt(),
            prompt(PromptKind::DockerMissing, PromptFor::CreateBds)
        );
        assert_eq!(
            menu.update(Input::Prompt(PromptButton::GetDocker)),
            vec![Effect::OpenUrl(DOCKER_URL)]
        );
        menu.update(Input::Back);
        assert_eq!(menu.screen(), Screen::Create);
        submit_against(&mut menu, UnavailableReason::DockerMissing);
        assert_eq!(
            menu.update(Input::Prompt(PromptButton::Retry)),
            vec![REDETECT]
        );
        let effects = menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default()));
        let [Effect::Create(spec)] = effects.as_slice() else {
            panic!("an installed Docker must continue the create: {effects:?}");
        };
        assert_eq!(spec.backend, Some(Backend::Bds));
        assert_eq!(spec.generator, generator);
        assert_eq!(spec.name, "My saved form");
        assert_eq!(spec.seed, Some(-7));
    }
}

/// Docker installed or started after the startup probe must not be reported missing.
#[test]
fn a_stale_docker_verdict_is_probed_again_before_the_modal() {
    let mut menu = docker_menu(UnavailableReason::DockerMissing, &[]);
    menu.update(Input::BeginCreate);
    assert_eq!(menu.update(Input::SubmitCreate), vec![REDETECT]);
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::Checking, PromptFor::CreateBds)
    );
    let effects = menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default()));
    assert!(
        matches!(effects.as_slice(), [Effect::Create(_)]),
        "{effects:?}"
    );
    assert_eq!(menu.prompt(), None);
}

/// The probe runs behind a modal whose Cancel ends the action, so a late verdict never resumes it.
#[test]
fn cancelling_the_docker_probe_drops_the_action() {
    let mut menu = docker_menu(UnavailableReason::DockerMissing, &[]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SubmitCreate);
    assert!(menu.update(Input::Prompt(PromptButton::Retry)).is_empty());
    menu.update(Input::Prompt(PromptButton::Cancel));
    assert_eq!(menu.screen(), Screen::Create);
    let idle = BdsStatus::default();
    assert!(
        menu.apply(Event::Prefs(Prefs::default(), idle.clone()))
            .is_empty()
    );
    assert_eq!(menu.screen(), Screen::Create);

    let mut bds = world("id0", "a");
    bds.backend = Backend::Bds;
    let mut menu = docker_menu(UnavailableReason::DockerMissing, &[]);
    menu.apply(Event::Listed(vec![bds]));
    assert_eq!(menu.update(Input::Play), vec![REDETECT]);
    assert_eq!(menu.screen(), Screen::BackendPrompt);
    assert_eq!(menu.prompt(), prompt(PromptKind::Checking, PromptFor::Play));
    menu.update(Input::Back);
    assert!(menu.apply(Event::Prefs(Prefs::default(), idle)).is_empty());
    assert_eq!(menu.screen(), Screen::List);
}

#[test]
fn retry_redetects_and_continues_once_docker_is_up() {
    let mut menu = docker_menu(UnavailableReason::DockerNotRunning, &[]);
    menu.update(Input::BeginCreate);
    submit_against(&mut menu, UnavailableReason::DockerNotRunning);
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::DockerNotRunning, PromptFor::CreateBds)
    );
    assert_eq!(
        menu.update(Input::Prompt(PromptButton::Retry)),
        vec![REDETECT]
    );
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::Checking, PromptFor::CreateBds)
    );
    menu.apply(Event::Prefs(
        Prefs::default(),
        with_reason(UnavailableReason::DockerNotRunning),
    ));
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::DockerNotRunning, PromptFor::CreateBds)
    );
    menu.update(Input::Prompt(PromptButton::Retry));
    menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default()));
    assert_eq!(menu.screen(), Screen::Create);
    assert!(menu.busy());
}

#[test]
fn server_choice_is_per_world_even_without_docker() {
    let mut menu = docker_menu(UnavailableReason::DockerNotRunning, &["BDS"]);
    menu.worlds[0].backend = Backend::Bds;
    assert!(!menu.bds_can_run());
    menu.update(Input::BeginCreate);
    assert_eq!(menu.screen(), Screen::Create);
    menu.update(Input::SetBackend(Backend::LegacyDragonfly));
    assert_eq!(menu.create_form().backend, Backend::Bds);
    submit_against(&mut menu, UnavailableReason::DockerNotRunning);
    menu.update(Input::Back);
    menu.update(Input::SetBackend(Backend::Unastar));
    assert!(!menu.bds_can_run());
    let effects = menu.update(Input::SubmitCreate);
    let [Effect::Create(spec)] = effects.as_slice() else {
        panic!("expected create, got {effects:?}");
    };
    assert_eq!(spec.backend, Some(Backend::Unastar));
    let mut created = world("rust", &spec.name);
    created.backend = spec.backend.unwrap();
    let open = vec![Effect::Open(created.id.clone())];
    assert_eq!(menu.apply(Event::Created(created)), open);
    let mut failed = status(WorldState::Failed, "rust");
    failed.backend = Some(Backend::Unastar);
    failed.error = Some("Missing server".into());
    assert_eq!(menu.apply(Event::Status(failed)), vec![Effect::Close]);
    assert_eq!(menu.screen(), Screen::Error);
    assert_eq!(menu.error(), Some("Missing server"));
    menu.update(Input::Back);
    assert_eq!(menu.update(Input::Play), open);
    menu.update(Input::Back);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetBackend(Backend::Bds));
    assert!(!menu.view().export_available());
    assert!(menu.update(Input::Export).is_empty());
    assert_eq!(menu.update(Input::PlayFromEdit), open);
    menu.update(Input::Back);
    menu.update(Input::BeginCreate);
    assert_eq!(menu.create_form().backend, Backend::Bds);
    menu.update(Input::Back);
    menu.update(Input::Select(1));
    assert_eq!(menu.update(Input::Play), vec![REDETECT]);
}

#[test]
fn playing_a_dragonfly_world_skips_the_modal_but_a_bds_world_needs_docker() {
    let mut menu = docker_menu(UnavailableReason::DockerNotRunning, &["a"]);
    assert_eq!(
        menu.update(Input::Play),
        vec![Effect::Open("id0".to_owned())]
    );
    menu.update(Input::Back);
    let mut bds = world("id0", "a");
    bds.backend = Backend::Bds;
    menu.apply(Event::Listed(vec![bds]));
    assert_eq!(menu.update(Input::Play), vec![REDETECT]);
    menu.apply(Event::Prefs(
        Prefs::default(),
        with_reason(UnavailableReason::DockerNotRunning),
    ));
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::DockerNotRunning, PromptFor::Play)
    );
    menu.update(Input::Prompt(PromptButton::Retry));
    assert_eq!(
        menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default())),
        vec![Effect::Open("id0".to_owned())]
    );
}

#[test]
fn docker_stopping_mid_open_offers_retry() {
    let mut menu = loaded(&["a"]);
    let mut bds = world("id0", "a");
    bds.backend = Backend::Bds;
    menu.apply(Event::Listed(vec![bds]));
    menu.update(Input::Play);
    let mut failed = status(WorldState::Failed, "id0");
    failed.setup = Some(setup(SetupState::Unsupported));
    failed.backend_unavailable_reason = Some(UnavailableReason::DockerNotRunning);
    failed.error = Some("Docker is not running".to_owned());
    assert_eq!(menu.apply(Event::Status(failed)), vec![Effect::Close]);
    assert_eq!(
        menu.prompt(),
        prompt(PromptKind::DockerNotRunning, PromptFor::Play)
    );
}

#[test]
fn eula_required_prompts_then_reopens_the_same_world_after_acceptance() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Play);
    assert!(menu.apply(Event::EulaRequired("id0".into())).is_empty());
    assert_eq!(menu.screen(), Screen::Eula);
    assert!(menu.update(Input::Back).is_empty());
    assert_eq!(menu.screen(), Screen::List);

    menu.update(Input::Play);
    menu.apply(Event::EulaRequired("id0".into()));
    assert_eq!(
        menu.update(Input::OpenEulaLink),
        vec![Effect::OpenUrl(EULA_URL)]
    );
    assert_eq!(menu.update(Input::AcceptEula), vec![Effect::AcceptEula]);
    assert!(menu.busy());
    assert_eq!(
        menu.apply(Event::EulaAccepted),
        vec![Effect::Open("id0".to_owned())]
    );
    assert_eq!(menu.screen(), Screen::Opening);
}

#[test]
fn accept_eula_outside_the_eula_screen_does_nothing() {
    let mut menu = loaded(&["a"]);
    assert!(menu.update(Input::AcceptEula).is_empty());
    assert!(!menu.busy());
}

#[test]
fn create_defaults_to_bds_and_normal_independent_of_bds_availability() {
    for state in [SetupState::Ready, SetupState::Unsupported] {
        let mut menu = loaded(&[]);
        let idle = BdsStatus {
            setup: Some(setup(state)),
            ..Default::default()
        };
        menu.apply(Event::Prefs(Prefs::default(), idle));
        menu.update(Input::BeginCreate);
        assert_eq!(menu.create_form().generator, Generator::Normal);
    }
}

/// New worlds offer Survival and Creative only; Adventure is an edit-screen choice.
#[test]
fn adventure_is_offered_only_when_editing() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SetGameMode(GameMode::Adventure));
    assert_eq!(menu.create_form().game_mode, GameMode::Survival);
    menu.update(Input::Back);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetGameMode(GameMode::Adventure));
    assert_eq!(
        menu.edit_form().map(|e| e.game_mode),
        Some(GameMode::Adventure)
    );
}

#[test]
fn leaving_edit_saves_changes_before_returning_to_the_list() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    assert!(menu.update(Input::Back).is_empty());
    assert_eq!(menu.screen(), Screen::List, "no edits leave at once");
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetEditName("b".to_owned()));
    assert_eq!(
        menu.update(Input::Back),
        vec![Effect::Update {
            id: "id0".to_owned(),
            update: WorldUpdate {
                name: Some("b".to_owned()),
                ..WorldUpdate::default()
            },
        }]
    );
    assert_eq!(menu.screen(), Screen::Edit, "wait for the write");
    assert!(menu.busy());
    assert!(menu.update(Input::Back).is_empty(), "save only once");
    assert!(menu.apply(Event::Updated(world("id0", "b"))).is_empty());
    assert_eq!(
        (menu.screen(), menu.worlds()[0].name.as_str()),
        (Screen::List, "b")
    );
    menu.update(Input::BeginEdit(0));
    assert_eq!(menu.edit_form().map(|edit| edit.name.as_str()), Some("b"));
}

#[test]
fn play_from_edit_saves_then_opens() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    assert_eq!(
        menu.update(Input::PlayFromEdit),
        vec![Effect::Open("id0".to_owned())],
        "nothing to save"
    );
    menu.update(Input::Back);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetDifficulty(Difficulty::Peaceful));
    assert!(matches!(
        menu.update(Input::PlayFromEdit).as_slice(),
        [Effect::Update { .. }]
    ));
    let mut saved = world("id0", "a");
    saved.difficulty = Difficulty::Peaceful;
    assert_eq!(
        menu.apply(Event::Updated(saved)),
        vec![Effect::Open("id0".to_owned())]
    );
}

#[test]
fn back_during_an_edit_save_cancels_play_without_losing_the_save() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetGameMode(GameMode::Creative));
    assert!(matches!(
        menu.update(Input::PlayFromEdit).as_slice(),
        [Effect::Update { .. }]
    ));
    assert!(menu.update(Input::Back).is_empty());
    let mut saved = world("id0", "a");
    saved.game_mode = GameMode::Creative;
    assert!(menu.apply(Event::Updated(saved)).is_empty());
    assert_eq!(menu.screen(), Screen::List);
    assert_eq!(menu.worlds()[0].game_mode, GameMode::Creative);
}

#[test]
fn invalid_edit_stays_open_on_play_and_back() {
    for exit in [Input::PlayFromEdit, Input::Back] {
        let mut menu = loaded(&["a"]);
        menu.update(Input::BeginEdit(0));
        menu.update(Input::SetEditName(String::new()));
        assert!(menu.update(exit).is_empty());
        assert_eq!(menu.screen(), Screen::Edit);
        assert!(menu.form_error().is_some());
        assert_eq!(menu.worlds()[0].name, "a");
    }
}

#[test]
fn failed_edit_save_keeps_the_form_for_retry() {
    for exit in [Input::PlayFromEdit, Input::Back] {
        let mut menu = loaded(&["a"]);
        menu.update(Input::BeginEdit(0));
        menu.update(Input::SetGameMode(GameMode::Creative));
        assert!(matches!(
            menu.update(exit).as_slice(),
            [Effect::Update { .. }]
        ));
        assert!(menu.apply(Event::Failed("write failed".into())).is_empty());
        assert_eq!(menu.screen(), Screen::Error);
        assert!(menu.update(Input::Back).is_empty());
        assert_eq!(menu.screen(), Screen::Edit);
        assert_eq!(menu.edit_form().unwrap().game_mode, GameMode::Creative);
        assert_eq!(menu.worlds()[0].game_mode, GameMode::Survival);
        assert!(matches!(
            menu.update(Input::Back).as_slice(),
            [Effect::Update { .. }]
        ));
        let mut saved = world("id0", "a");
        saved.game_mode = GameMode::Creative;
        assert!(
            menu.apply(Event::Updated(saved)).is_empty(),
            "retry by Back never launches"
        );
    }
}

#[test]
fn review_preferences_reply_cannot_unlock_a_pending_creation() {
    let mut menu = loaded(&[]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SetFlat(true));
    assert!(matches!(
        menu.update(Input::SubmitCreate).as_slice(),
        [Effect::Create(_)]
    ));
    menu.apply(Event::Prefs(Prefs::default(), BdsStatus::default()));
    assert!(menu.busy());
    assert!(menu.update(Input::SubmitCreate).is_empty());
}

#[test]
fn review_cancelled_creation_updates_the_list_without_opening_it() {
    let mut menu = loaded(&[]);
    menu.update(Input::BeginCreate);
    menu.update(Input::SetFlat(true));
    menu.update(Input::SubmitCreate);
    menu.update(Input::Back);
    assert!(menu.apply(Event::Created(world("fresh", "new"))).is_empty());
    assert_eq!(menu.screen(), Screen::List);
    assert_eq!(menu.worlds()[0].id, "fresh");
}

#[test]
fn template_create_action_opens_the_create_form() {
    let mut menu = loaded(&[]);
    menu.update(Input::OpenTemplates);
    assert_eq!(menu.screen(), Screen::Templates);
    assert!(menu.update(Input::BeginCreate).is_empty());
    assert_eq!(menu.screen(), Screen::Create);
}

#[test]
fn new_world_backend_defaults_to_bds_and_requires_docker() {
    let mut menu = docker_menu(UnavailableReason::DockerMissing, &[]);
    menu.update(Input::BeginCreate);
    assert_eq!(menu.screen(), Screen::Create);
    assert_eq!(menu.create_form().generator, Generator::Normal);
    menu.update(Input::SubmitCreate);
    assert_eq!(menu.screen(), Screen::BackendPrompt);
}

/// An import holds the list behind its modal until the worker reports, then lists the world first.
#[test]
fn an_import_lists_the_new_world_first_and_selects_it() {
    let mut menu = loaded(&["a"]);
    assert_eq!(menu.update(Input::Import), vec![Effect::Import(None)]);
    assert_eq!(menu.screen(), Screen::Importing);
    assert!(menu.update(Input::BeginCreate).is_empty(), "busy");
    assert!(menu.update(Input::Back).is_empty());
    assert_eq!(
        menu.screen(),
        Screen::Importing,
        "the copy is not interrupted"
    );
    menu.apply(Event::Imported {
        worlds: vec![world("imported", "Castle")],
        errors: Vec::new(),
    });
    assert_eq!((menu.screen(), menu.busy()), (Screen::List, false));
    assert_eq!(menu.selected().map(|w| w.id.as_str()), Some("imported"));
    assert_eq!(menu.worlds().len(), 2);
}

/// A refused file shows why on the error screen, which returns to the list.
#[test]
fn a_refused_import_shows_its_reason() {
    let mut menu = loaded(&["a"]);
    let files = vec![PathBuf::from("/w/bad.mcworld")];
    assert_eq!(
        menu.update(Input::ImportFiles(files.clone())),
        vec![Effect::Import(Some(files))]
    );
    menu.apply(Event::Imported {
        worlds: Vec::new(),
        errors: vec!["bad.mcworld: the world file has no level.dat".to_owned()],
    });
    assert_eq!(menu.screen(), Screen::Error);
    assert!(
        menu.error()
            .is_some_and(|error| error.contains("no level.dat"))
    );
    menu.update(Input::Back);
    assert_eq!((menu.screen(), menu.worlds().len()), (Screen::List, 1));
}

/// A cancelled picker returns to the list unchanged.
#[test]
fn a_cancelled_import_returns_to_the_list() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::Import);
    menu.apply(Event::Imported {
        worlds: Vec::new(),
        errors: Vec::new(),
    });
    assert_eq!((menu.screen(), menu.busy()), (Screen::List, false));
    assert_eq!(menu.worlds().len(), 1);
}

/// Drops import only from the list, never over a form.
#[test]
fn dropped_files_import_only_from_the_list() {
    let mut menu = loaded(&["a"]);
    assert!(menu.update(Input::ImportFiles(Vec::new())).is_empty());
    menu.update(Input::BeginCreate);
    let files = vec![PathBuf::from("/w/a.mcworld")];
    assert!(menu.update(Input::ImportFiles(files)).is_empty());
    assert_eq!(menu.screen(), Screen::Create);
}

/// An export request sends Effect::Export with the selected world's id.
#[test]
fn export_sends_effect_and_shows_success_modal() {
    let mut menu = loaded(&["a", "b"]);
    menu.update(Input::BeginEdit(0));
    assert_eq!(menu.screen(), Screen::Edit);
    assert_eq!(
        menu.update(Input::Export),
        vec![Effect::Export("id0".to_owned())]
    );
    let dest = PathBuf::from("/exports/a.mcworld");
    menu.apply(Event::Exported(Some(dest.clone())));
    assert_eq!(menu.screen(), Screen::ExportSucceeded);
    assert_eq!(menu.view().exported, Some(dest));

    menu.update(Input::Back);
    assert_eq!(menu.screen(), Screen::Edit);
    assert_eq!(menu.view().exported, None);
}

/// The form is held while the save dialog is up, so no other request can overtake the export.
#[test]
fn a_cancelled_export_releases_the_held_form() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::Export);
    assert!(menu.busy());
    assert!(menu.update(Input::PlayFromEdit).is_empty());
    assert!(menu.update(Input::Back).is_empty());
    menu.apply(Event::Exported(None));
    assert!(!menu.busy());
    assert_eq!(menu.screen(), Screen::Edit);
}

/// The archive holds what the form showed, so unsaved edits are written before it is asked for.
#[test]
fn an_export_saves_unsaved_edits_first() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = WorldsMenu::default();
    let mut saved = world("id0", "Old");
    saved.backend = Backend::Bds;
    menu.apply(Event::Listed(vec![saved.clone()]));
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetEditName(" New ".to_owned()));
    menu.update(Input::SetOption(O::ShowCoordinates, 1));
    let effects = menu.update(Input::Export);
    let [Effect::Update { id, update }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!((id.as_str(), update.name.as_deref()), ("id0", Some("New")));
    assert!(menu.update(Input::Back).is_empty(), "the export is pending");
    saved.name = "New".to_owned();
    saved.options.set(O::ShowCoordinates, 1);
    assert_eq!(
        menu.apply(Event::Updated(saved)),
        vec![Effect::Export("id0".to_owned())]
    );
    assert!(menu.busy() && menu.exporting());
    menu.apply(Event::Exported(None));
    assert_eq!((menu.screen(), menu.exporting()), (Screen::Edit, false));
    menu.update(Input::SetOption(O::ShowCoordinates, 0));
    let effects = menu.update(Input::Back);
    let [Effect::Update { update, .. }] = effects.as_slice() else {
        panic!("undoing an edit after its export must save: {effects:?}");
    };
    let options = update.options.as_ref().expect("the undone option");
    assert_eq!(options.get(O::ShowCoordinates), Some(0));
}

/// Edits that cannot be saved are never left out of an export that reports success.
#[test]
fn an_export_is_refused_while_its_edits_cannot_be_saved() {
    let mut menu = loaded(&["a"]);
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetEditName(String::new()));
    assert!(menu.update(Input::Export).is_empty());
    assert!(menu.form_error().is_some());
    assert!(!menu.busy() && !menu.exporting());
    menu.update(Input::SetEditName("b".to_owned()));
    menu.update(Input::Export);
    menu.apply(Event::Failed("write failed".into()));
    assert!(!menu.exporting());
    menu.update(Input::Back);
    assert_eq!(menu.edit_form().map(|edit| edit.name.as_str()), Some("b"));
}

/// Imports keep names longer than the form accepts; such a world still exports unrenamed.
#[test]
fn a_long_imported_name_does_not_block_an_export() {
    let mut menu = loaded(&["x".repeat(40).as_str()]);
    menu.update(Input::BeginEdit(0));
    assert_eq!(
        menu.update(Input::Export),
        vec![Effect::Export("id0".to_owned())]
    );
}

/// An export cannot be triggered outside of the edit screen.
#[test]
fn export_ignores_requests_outside_edit_screen() {
    let mut menu = loaded(&["a"]);
    assert_eq!(menu.screen(), Screen::List);
    assert!(menu.update(Input::Export).is_empty());
}

#[test]
fn world_options_flow_through_create_and_edit_with_cheat_activation() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(Vec::new()));
    menu.update(Input::BeginCreate);
    menu.update(Input::SetOption(O::KeepInventory, 1));
    assert!(menu.create_form().options.enabled(O::ActivateCheats));
    let effects = menu.update(Input::SubmitCreate);
    let Effect::Create(spec) = &effects[0] else {
        panic!("expected creation");
    };
    assert!(spec.options.enabled(O::KeepInventory));
    let mut saved = world("fixture", "Options");
    saved.backend = Backend::Bds;
    saved.options = spec.options.clone();
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![saved]));
    menu.update(Input::BeginEdit(0));
    assert!(menu.edit_form().unwrap().options.enabled(O::KeepInventory));
    menu.update(Input::SelectTab(Tab::Cheats));
    menu.update(Input::SetOption(O::ActivateCheats, 0));
    let effects = menu.update(Input::SubmitEdit);
    let Effect::Update { update, .. } = &effects[0] else {
        panic!("expected update");
    };
    assert_eq!(
        update.options.as_ref().unwrap().get(O::KeepInventory),
        Some(0)
    );
}

#[test]
fn world_options_reject_controls_for_existing_dragonfly_worlds() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = loaded(&["Legacy"]);
    menu.update(Input::BeginEdit(0));
    assert!(!menu.view().options_available());
    menu.update(Input::SelectTab(Tab::Cheats));
    assert_eq!(menu.view().tab, Tab::General);
    menu.update(Input::SetOption(O::KeepInventory, 1));
    assert!(!menu.edit_form().unwrap().options.enabled(O::KeepInventory));
}

#[test]
fn world_options_edits_keep_the_form_baseline_when_the_list_refreshes() {
    use crate::local_worlds::options::WorldOption as O;
    let mut original = world("fixture", "Options");
    original.backend = Backend::Bds;
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![original.clone()]));
    menu.update(Input::BeginEdit(0));
    menu.update(Input::SetOption(O::ShowCoordinates, 1));
    original.options.set(O::RandomTickSpeed, 42);
    menu.apply(Event::Listed(vec![original]));
    let effects = menu.update(Input::SubmitEdit);
    let Effect::Update { update, .. } = &effects[0] else {
        panic!("option update");
    };
    let changes = update.options.as_ref().unwrap();
    assert_eq!(changes.get(O::ShowCoordinates), Some(1));
    assert_eq!(changes.get(O::RandomTickSpeed), None);
}

/// Options of a BDS world whose level data is unreadable stay hidden and unchangeable.
#[test]
fn world_options_are_unavailable_when_level_data_cannot_be_read() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![World {
        backend: Backend::Bds,
        options_unavailable: true,
        ..world("id0", "Oversized")
    }]));
    menu.update(Input::BeginEdit(0));
    assert!(!menu.view().options_available());
    menu.update(Input::SelectTab(Tab::Advanced));
    assert_eq!(menu.view().tab, Tab::General);
    menu.update(Input::SetOption(O::ShowCoordinates, 1));
    assert!(
        !menu
            .edit_form()
            .unwrap()
            .options
            .enabled(O::ShowCoordinates)
    );
}

fn bds_edit_menu() -> WorldsMenu {
    let mut menu = WorldsMenu::default();
    menu.apply(Event::Listed(vec![World {
        backend: Backend::Bds,
        ..world("id0", "Saved")
    }]));
    menu.update(Input::BeginEdit(0));
    menu
}

/// Typed text survives the delete modal, so a later Back cannot save the last valid prefix.
#[test]
fn world_options_invalid_text_survives_cancelling_delete() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = bds_edit_menu();
    menu.update(Input::SetOptionText(O::SleepPercentage, "35".to_owned()));
    menu.update(Input::SetOptionText(O::SleepPercentage, "355".to_owned()));
    menu.update(Input::RequestDelete);
    assert_eq!(menu.screen(), Screen::ConfirmDelete);
    menu.update(Input::Back);
    assert_eq!(menu.screen(), Screen::Edit);
    assert_eq!(menu.view().numeric_text(O::SleepPercentage), "355");
    assert!(menu.update(Input::Back).is_empty());
    assert!(menu.update(Input::PlayFromEdit).is_empty());
    assert_eq!(menu.screen(), Screen::Edit);
    assert!(menu.form_error().is_some());
}

/// A disabled field's text never blocks submitting; configuration writes its sentinel instead.
#[test]
fn world_options_disabled_fields_skip_text_validation() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = bds_edit_menu();
    menu.update(Input::SetOptionText(O::SleepPercentage, "355".to_owned()));
    menu.update(Input::SetOption(O::SleepSkipNight, 0));
    let effects = menu.update(Input::Back);
    assert!(
        matches!(effects.as_slice(), [Effect::Update { .. }]),
        "{effects:?}"
    );
    assert!(menu.form_error().is_none());
}

/// A toggle that resets a numeric option also drops its typed text, so display matches the save.
#[test]
fn world_options_reset_by_a_toggle_drop_their_typed_text() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = bds_edit_menu();
    menu.update(Input::SetOptionText(O::RandomTickSpeed, "42".to_owned()));
    assert!(menu.edit_form().unwrap().options.enabled(O::ActivateCheats));
    menu.update(Input::SetOption(O::ActivateCheats, 0));
    assert_eq!(menu.view().numeric_text(O::RandomTickSpeed), "1");
    assert_eq!(menu.edit_form().unwrap().options.get(O::RandomTickSpeed), 1);
    // Nothing differs from the saved world any more, so Back saves nothing.
    assert!(menu.update(Input::Back).is_empty());
    assert_eq!(menu.screen(), Screen::List);
    assert_eq!(menu.worlds()[0].options.get(O::RandomTickSpeed), 1);
}

/// Turning cheats off drops invalid typing in the fields it gates, even at their default value.
#[test]
fn world_options_toggles_drop_invalid_text_in_gated_fields() {
    use crate::local_worlds::options::WorldOption as O;
    let mut menu = bds_edit_menu();
    menu.update(Input::SetOption(O::ActivateCheats, 1));
    menu.update(Input::SetOptionText(O::RandomTickSpeed, "5000".to_owned()));
    assert_eq!(menu.edit_form().unwrap().options.get(O::RandomTickSpeed), 1);
    menu.update(Input::SetOption(O::ActivateCheats, 0));
    assert_eq!(menu.view().numeric_text(O::RandomTickSpeed), "1");
    assert!(menu.update(Input::Back).is_empty());
    assert!(menu.form_error().is_none());
    assert_eq!(menu.screen(), Screen::List);
}

mod packs;
mod refresh;
mod unastar;

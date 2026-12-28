use super::*;
use resource_pack::{GlobalPackLibrary, LayeredPackView};

use super::super::pack_reload_tests::{player_stack, stack, stack_as};

#[test]
fn saved_globals_reopen_the_selected_revision_in_the_launcher_layout() {
    use launcher::install_layout::{InstallEnvironment, InstallLayout, Platform};

    let platform = if cfg!(target_os = "windows") {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Linux
    };
    for isolated in [false, true] {
        let fixture = tempfile::tempdir().unwrap();
        let environment = InstallEnvironment {
            executable: fixture.path().join("target/debug/cinnabar"),
            user_root: isolated.then(|| fixture.path().join("profile")),
            home: None,
            local_app_data: None,
            xdg_config_home: None,
            xdg_data_home: None,
            xdg_runtime_dir: None,
        };
        let layout = InstallLayout::resolve(platform, &environment).unwrap();
        let root = layout.global_resource_packs_dir();
        assert_eq!(
            root,
            fixture
                .path()
                .join(if isolated { "profile/data" } else { ".local" })
                .join("resource-packs/global")
        );
        let mut library = GlobalPackLibrary::open(&root, [1, 0, 0]).unwrap();
        let source = fixture.path().join("fixture.mcpack");
        let mut selections = Vec::new();
        for payload in [b"global=old".as_slice(), b"global=new"] {
            let pack = stack(&[("texts/en_US.lang", payload)]);
            std::fs::write(&source, pack.packs()[0].archive_bytes().as_ref()).unwrap();
            let id = library.import(&source).unwrap().imported[0].id;
            library.activate(id).unwrap();
            library.apply().unwrap();
            selections.push(library.active().to_vec());
            if selections.len() == 1 {
                library.retain_for_restore(&selections[0]).unwrap();
            }
        }
        assert_ne!(selections[0], selections[1]);
        for (selection, payload) in selections.iter().zip([b"global=old", b"global=new"]) {
            library.stage_selection(selection).unwrap();
            library.apply().unwrap();
            let mut reopened = GlobalPackLibrary::open(&root, [1, 0, 0]).unwrap();
            let view = LayeredPackView::new(reopened.preview().unwrap());
            assert_eq!(view.read("texts/en_US.lang").unwrap().as_ref(), payload);
        }
    }
}

#[test]
fn joined_server_packs_allow_global_replacement_and_removal() {
    let server = stack(&[("texts/en_US.lang", b"shared=server\nserver=kept")]);
    let joined = resource_packs::prepare_validated_application(server, Arc::default());
    let mut reload = PackReload::default();
    reload.begin_session(1, &joined);
    for (files, expected) in [
        (
            vec![("texts/en_US.lang", b"shared=old\nglobal=old".as_slice())],
            Some("old"),
        ),
        (
            vec![("texts/en_US.lang", b"shared=new\nglobal=new".as_slice())],
            Some("new"),
        ),
        (Vec::new(), None),
    ] {
        reload.request_globals(player_stack(&files));
        reload.start(
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            None,
            None,
            None,
        );
        let prepared = reload.finish_compile();
        let language = prepared.application.server_lang.as_ref().unwrap();
        assert_eq!(language.lookup("global"), expected);
        assert_eq!(language.lookup("shared"), Some("server"));
        assert_eq!(language.lookup("server"), Some("kept"));
        reload.previous = Some(prepared.application);
    }
}

/// Joins a server offering a pack at 1.1.31 while a pack of the same UUID at `version` is active,
/// then reloads the player's packs with and without it. Returns the shared text at each step.
fn text_over_an_offered_pack(version: [u32; 3], required: bool) -> [String; 3] {
    use client_packs::resource_packs::join::{JoinBases, prepare_join};
    use server_experience::policy::MARKER_PATH;

    let _cache = client_packs::test_support::overlay_cache();
    let id = "916180a7-0b43-5c08-b3c8-000000000001";
    let server = stack_as(
        id,
        [1, 1, 31],
        &[
            ("texts/en_US.lang", b"shared=server"),
            (MARKER_PATH, b"server marker"),
        ],
    );
    let player = stack_as(
        id,
        version,
        &[
            ("texts/en_US.lang", b"shared=player"),
            (MARKER_PATH, b"player marker"),
        ],
    );
    let offered = &server.packs()[0];
    let handoff = protocol::ResourcePackHandoff::from_archives(vec![
        protocol::ResourcePackArchive::unencrypted(
            offered.pack_id(),
            offered.version().into(),
            String::new(),
            offered.archive_bytes().to_vec(),
        ),
    ])
    .with_required(required);
    let game_data = protocol::GameData::default();
    let joined = prepare_join(
        &pack_runtime::prepare_session_packs(handoff, &game_data, u64::MAX),
        &game_data,
        &CompileContext::default(),
        &|| false,
        JoinBases {
            globals: Some(&player),
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        joined.extension_marker.as_deref(),
        Some(b"server marker".as_slice()),
        "a copy never offers an experience for the server"
    );
    let shared = |application: &PackApplication| {
        let lang = application.server_lang.as_ref().unwrap();
        lang.lookup("shared").unwrap().to_owned()
    };
    let mut reload = PackReload::default();
    reload.begin_session(1, &joined);
    let mut reloaded = |globals| {
        reload.request_globals(globals);
        let base = Arc::new(assets::RuntimeAssets::diagnostic());
        reload.start(base, None, None, None, None);
        shared(&reload.finish_compile().application)
    };
    [shared(&joined), reloaded(stack(&[])), reloaded(player)]
}

#[test]
fn an_active_copy_of_an_optional_server_pack_applies_in_its_place() {
    assert_eq!(
        text_over_an_offered_pack([1, 1, 31], false),
        ["player", "server", "player"]
    );
}

#[test]
fn another_version_of_a_server_pack_stays_below_it() {
    for version in [[1, 1, 30], [1, 1, 32]] {
        assert_eq!(text_over_an_offered_pack(version, false), ["server"; 3]);
    }
}

#[test]
fn required_stacks_suppress_globals_at_join_and_reload() {
    assert_eq!(text_over_an_offered_pack([1, 1, 31], true), ["server"; 3]);
}

use super::*;
use crate::shader_pack::ShaderPackDirs;
use launcher::menu::{MenuAction, MenuScreen, settings_sections::SettingSection};
use std::path::Path;

#[test]
fn an_unused_import_host_allocates_no_result_queue() {
    let pick: Pick = Arc::new(|_| Ok(Vec::new()));
    let (host, allocations) = test_alloc::measure(|| ShaderPackImports::new(pick));
    std::hint::black_box(host);
    assert_eq!(allocations, test_alloc::Allocations::default());
}

/// The render-mode config with its pack folder at `packs`.
fn config(packs: &Path) -> RenderModeConfig {
    RenderModeConfig {
        cli: None,
        attributable: false,
        path: None,
        cli_shader_pack: None,
        shader_packs: Some(ShaderPackDirs {
            packs: packs.to_path_buf(),
            cache: packs.join("cache"),
            discovered: Vec::new(),
            releases_unread: false,
        }),
        shader_pack_revision: 0,
    }
}

fn app(packs: &Path, section: SettingSection) -> App {
    app_picking(packs, section, Arc::new(|_: &Filter| Ok(Vec::new())))
}

/// [`app`] with a file picker that answers with `pick`.
fn app_picking(packs: &Path, section: SettingSection, pick: Pick) -> App {
    let mut menu = MenuRuntime::new(true, 2, "Steve".into());
    menu.activate(MenuAction::Navigate(MenuScreen::Settings));
    menu.activate(MenuAction::SettingsSection(section.definition().index));
    let mut app = App::new();
    app.add_message::<FileDragAndDrop>()
        .init_resource::<Time<Real>>()
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
        .insert_resource(config(packs))
        .insert_resource(menu);
    app.configure_sets(
        Update,
        super::super::ShaderPackUiSystems.run_if(super::super::work_pending),
    );
    configure_with(&mut app, pick);
    app
}

/// Whether the menu still waits on a picked import.
fn importing(app: &App) -> bool {
    app.world()
        .resource::<MenuRuntime>()
        .view()
        .shader_pack_importing
}

/// Presses the Shaders tab's import target.
fn press_import(app: &mut App) {
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::ImportShaderPacks);
}

fn drop_file(app: &mut App, path: PathBuf) {
    app.world_mut().write_message(FileDragAndDrop::DroppedFile {
        window: Entity::PLACEHOLDER,
        path_buf: path,
    });
}

fn listed(app: &App) -> Vec<String> {
    app.world()
        .resource::<MenuRuntime>()
        .view()
        .shader_packs
        .to_vec()
}

/// A dropped pack folder named `name` holding `shaders/`.
fn pack_folder(root: &Path, name: &str) -> PathBuf {
    let pack = root.join("downloads").join(name);
    std::fs::create_dir_all(pack.join("shaders")).unwrap();
    pack
}

#[test]
fn a_pack_dropped_on_shader_settings_is_copied_in_and_listed() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let mut app = app(&packs, SettingSection::Shaders);
    drop_file(&mut app, pack_folder(root.path(), "Dusk"));
    test_time::eventually("the dropped pack to be listed", || {
        app.update();
        listed(&app) == ["Dusk"]
    });
    assert!(packs.join("Dusk/shaders").is_dir());
}

/// Writes a minimal pack archive to `path`.
fn write_archive(path: &Path) {
    use std::io::Write as _;

    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    zip.start_file(
        "shaders/final.fsh",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    zip.write_all(b"void main() {}").unwrap();
    zip.finish().unwrap();
}

#[test]
fn a_picked_zip_is_copied_in_listed_and_toasted_with_a_bounded_picker() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let picked = root.path().join("Dusk.zip");
    write_archive(&picked);
    let expected = std::fs::read(&picked).unwrap();
    let mut app = app_picking(
        &packs,
        SettingSection::Shaders,
        Arc::new(move |filter: &Filter| {
            assert_eq!(filter.extensions, shaderpack::PACK_ARCHIVE_EXTENSIONS);
            assert_eq!(filter.max_bytes, Some(shaderpack::MAX_ARCHIVE_BYTES as u64));
            Ok(vec![picked.clone().into()])
        }),
    );
    press_import(&mut app);
    test_time::eventually("the picked pack to be listed", || {
        app.update();
        listed(&app) == ["Dusk.zip"] && !importing(&app)
    });
    assert_eq!(std::fs::read(packs.join("Dusk.zip")).unwrap(), expected);
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .hud()
            .toasts()
            .back()
            .unwrap()
            .message
            .as_ref(),
        "Added Shader Pack \"Dusk.zip\""
    );
}

#[test]
fn a_failed_pick_toasts_the_error_without_installing_a_pack() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let error = "Selected file exceeds the import limit";
    let mut app = app_picking(
        &packs,
        SettingSection::Shaders,
        Arc::new(move |_| Err(error.to_owned())),
    );
    press_import(&mut app);
    test_time::eventually("the picker error to finish", || {
        app.update();
        !importing(&app)
    });
    assert!(!packs.exists());
    assert!(listed(&app).is_empty());
    assert_eq!(
        app.world()
            .resource::<UiRuntimeResource>()
            .hud()
            .toasts()
            .back()
            .unwrap()
            .message
            .as_ref(),
        error
    );
}

#[test]
fn a_cancelled_or_failed_pick_accepts_the_next_press() {
    for answer in [Ok(()), Err("no picker".to_owned())] {
        let root = tempfile::tempdir().unwrap();
        let packs = root.path().join("shaderpacks");
        let mut app = app_picking(
            &packs,
            SettingSection::Shaders,
            Arc::new(move |_: &Filter| answer.clone().map(|()| Vec::new())),
        );
        press_import(&mut app);
        assert!(importing(&app));
        test_time::eventually("the pick to finish", || {
            app.update();
            !importing(&app)
        });
        assert!(listed(&app).is_empty());
        press_import(&mut app);
        assert!(importing(&app));
    }
}

#[test]
fn drops_elsewhere_are_left_to_other_importers() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let mut app = app(&packs, SettingSection::GlobalTexturePack);
    drop_file(&mut app, pack_folder(root.path(), "Dusk"));
    app.update();
    // Leaving for the Shaders tab does not replay a drop made elsewhere.
    app.world_mut()
        .resource_mut::<MenuRuntime>()
        .activate(MenuAction::SettingsSection(
            SettingSection::Shaders.definition().index,
        ));
    app.update();
    app.update();
    assert!(!packs.exists());
    assert!(listed(&app).is_empty());
}

/// The worker lists the folder: once it has, the frame that finishes the import needs no disk.
#[test]
fn finishing_an_import_does_not_read_the_pack_folder() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    std::fs::create_dir_all(packs.join("Dusk/shaders")).unwrap();
    let mut app = app(&packs, SettingSection::Shaders);
    let world = app.world();
    let config = world.resource::<RenderModeConfig>();
    world
        .resource::<ShaderPackImports>()
        .run("test", config.shader_packs.as_ref().unwrap(), |_| {
            Work::Dropped(DropOutcome::Added(vec!["Dusk".into()]))
        })
        .unwrap();
    test_time::eventually("the worker's outcome", || work_pending(app.world()));
    std::fs::remove_dir_all(&packs).unwrap();
    app.update();
    assert_eq!(listed(&app), ["Dusk"]);
}

#[test]
fn a_worker_checks_for_releases_after_the_frame_lists_packs() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    std::fs::create_dir_all(packs.join("Dusk/shaders")).unwrap();
    let mut app = app(&packs, SettingSection::Shaders);
    app.world_mut()
        .resource_mut::<RenderModeConfig>()
        .shader_packs
        .as_mut()
        .unwrap()
        .releases_unread = true;
    test_time::eventually("the worker's reading", || {
        app.update();
        listed(&app) == ["Dusk"]
    });
    let config = app.world().resource::<RenderModeConfig>();
    assert!(!config.shader_packs.as_ref().unwrap().releases_unread);
}

/// Another pack under the release's name is neither replaced nor in the way.
#[test]
fn a_release_installs_beside_a_pack_with_its_name() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let cache = root.path().join("cache");
    std::fs::create_dir_all(&packs).unwrap();
    std::fs::write(packs.join("Dusk-1.zip"), b"edited").unwrap();
    for expected in ["Dusk-1 (2).zip", "Dusk-1 (3).zip"] {
        let added = install_release(PackId::Makeup, "Dusk-1.zip", &packs, &cache, |archive| {
            write_archive(archive);
            Ok(())
        });
        assert_eq!(added.unwrap(), DropOutcome::Added(vec![expected.into()]));
    }
    assert_eq!(std::fs::read(packs.join("Dusk-1.zip")).unwrap(), b"edited");
}

#[test]
fn a_failed_download_leaves_nothing_behind() {
    let root = tempfile::tempdir().unwrap();
    let packs = root.path().join("shaderpacks");
    let cache = root.path().join("cache");
    let result = install_release(PackId::Makeup, "Dusk-1.zip", &packs, &cache, |archive| {
        write_archive(archive);
        anyhow::bail!("the archive did not match")
    });
    assert!(result.is_err());
    assert!(!packs.exists());
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
}

#[test]
fn notices_use_iris_wording() {
    let cases = [
        (
            DropOutcome::Added(vec!["Dusk.zip".into()]),
            "Added Shader Pack \"Dusk.zip\"",
        ),
        (
            DropOutcome::Added(vec!["Dusk.zip".into(), "Lumen".into()]),
            "Added 2 Shader Packs",
        ),
        (
            DropOutcome::NoPacks(Some("notes.txt".into())),
            "\"notes.txt\" is not a valid Shader Pack",
        ),
        (
            DropOutcome::NoPacks(None),
            "Files were not valid Shader Packs",
        ),
        (
            DropOutcome::AlreadyExists("Dusk.zip".into()),
            "\"Dusk.zip\" is already in your Shader Packs folder!",
        ),
        (
            DropOutcome::CopyFailed {
                name: "Dusk.zip".into(),
                error: "disk full".into(),
            },
            "Could not add Shader Pack \"Dusk.zip\"",
        ),
    ];
    for (outcome, expected) in cases {
        assert_eq!(notice(&outcome), expected);
    }
}

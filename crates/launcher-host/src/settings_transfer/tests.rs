use super::*;
use launcher::menu::settings_options::{SETTINGS_SCHEMA, SettingId};
use serde_json::json;
use std::sync::Mutex;

/// Folders a test's desktop was asked to open.
type Opened = Arc<Mutex<Vec<PathBuf>>>;

/// A transfer whose picker returns `picked` and whose opened folders are recorded.
fn transfer(
    picked: impl Fn() -> Result<Option<PickedFile>, String> + Send + Sync + 'static,
) -> (Transfer, Opened) {
    let opened = Opened::default();
    let record = Arc::clone(&opened);
    let desktop = Desktop {
        pick: Arc::new(picked),
        open_folder: Arc::new(move |path| record.lock().unwrap().push(path)),
    };
    (Transfer::new(desktop), opened)
}

fn no_picker() -> Result<Option<PickedFile>, String> {
    panic!("an export opened the picker")
}

/// Collects the running operation's outcome.
fn finish(transfer: &mut Transfer) -> Outcome {
    let mut outcome = None;
    test_time::eventually("settings transfer", || {
        outcome = transfer.poll();
        outcome.is_some()
    });
    assert!(!transfer.busy());
    outcome.unwrap()
}

fn exported(
    transfer: &mut Transfer,
    directory: &Path,
    profile: &Profile,
) -> Result<String, String> {
    transfer
        .export(
            directory.to_owned(),
            profile.clone(),
            Some(ui::DesktopGuiScale::for_window([1920, 1080])),
        )
        .unwrap();
    match finish(transfer) {
        Outcome::Exported(result) => result,
        outcome => panic!("{outcome:?}"),
    }
}

fn imported(transfer: &mut Transfer) -> Result<Option<Checked>, String> {
    transfer.import().unwrap();
    match finish(transfer) {
        Outcome::Checked(result) => result,
        outcome => panic!("{outcome:?}"),
    }
}

fn profile() -> Profile {
    let mut settings = SettingsOptions::default();
    settings.set(SettingId::Gamma.index(), 70);
    Profile {
        settings,
        video: SavedVideoSettings {
            fullscreen: true,
            gui_scale: ui::GuiScaleModifier::Percent(ui::GuiScalePercent::new(75).unwrap()),
        },
    }
}

/// A valid file's contents for one test to damage.
fn document() -> Value {
    json!({
        "format": FORMAT,
        "version": VERSION,
        "settings": profile().settings.encode_transfer().unwrap(),
        "video": profile().video,
    })
}

/// The message for a file holding `document`.
fn rejection(document: &Value) -> String {
    decode(&serde_json::to_vec(document).unwrap()).unwrap_err()
}

#[test]
fn an_exported_file_keeps_only_portable_settings() {
    let directory = launcher::test_support::scratch("transfer-round-trip").settings_exports_dir();
    let path = directory.join(file_name(1));
    let (mut transfer, opened) = transfer(move || Ok(Some(path.clone().into())));
    let mut source = profile();
    source.video.gui_scale = ui::GuiScaleModifier::LegacyOffset(-1);
    source.settings.set_macro_command(0, "/login private");
    source.settings.toggle_catalog_pin("play.example.test");
    assert_eq!(
        exported(&mut transfer, &directory, &source),
        Ok(file_name(1))
    );
    let contents = fs::read_to_string(directory.join(file_name(1))).unwrap();
    assert!(!contents.contains("private"));
    assert!(!contents.contains("play.example.test"));
    assert_eq!(*opened.lock().unwrap(), std::slice::from_ref(&directory));
    let checked = imported(&mut transfer).unwrap().unwrap();
    assert_eq!(checked.file_name, file_name(1));
    assert_eq!(checked.profile, profile());
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn exports_never_replace_an_earlier_file() {
    let directory = launcher::test_support::scratch("transfer-names").settings_exports_dir();
    let (mut transfer, _) = transfer(no_picker);
    let mut profile = profile();
    exported(&mut transfer, &directory, &profile).unwrap();
    let first = fs::read(directory.join(file_name(1))).unwrap();
    profile.video.fullscreen = false;
    let names = [(); 2].map(|()| exported(&mut transfer, &directory, &profile).unwrap());
    assert_eq!(
        names,
        ["cinnabar-settings-2.json", "cinnabar-settings-3.json"]
    );
    assert_eq!(fs::read(directory.join(file_name(1))).unwrap(), first);
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 3);
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_failed_export_leaves_nothing_and_opens_nothing() {
    let root = tempfile::tempdir().unwrap();
    let blocked = root.path().join("exports");
    fs::write(&blocked, b"file").unwrap();
    let (mut transfer, opened) = transfer(no_picker);
    let error = exported(&mut transfer, &blocked, &profile()).unwrap_err();
    assert!(error.starts_with("Could not export settings"), "{error}");
    assert_eq!(fs::read(&blocked).unwrap(), b"file");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    assert!(opened.lock().unwrap().is_empty());
}

#[test]
fn cancelling_and_picker_errors_are_distinct() {
    let (mut cancelled, _) = transfer(|| Ok(None));
    assert_eq!(imported(&mut cancelled), Ok(None));
    let (mut failed, _) = transfer(|| Err("no picker".to_owned()));
    assert_eq!(imported(&mut failed), Err("no picker".to_owned()));
}

#[test]
fn a_missing_file_is_a_readable_error() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("gone.json");
    let (mut transfer, _) = transfer(move || Ok(Some(path.clone().into())));
    let error = imported(&mut transfer).unwrap_err();
    assert!(error.starts_with("Could not read this file"), "{error}");
}

#[test]
fn presses_while_busy_start_nothing() {
    let directory = launcher::test_support::scratch("transfer-busy").settings_exports_dir();
    let (release, blocked) = bounded::<()>(0);
    let picks = Arc::new(Mutex::new(0));
    let count = Arc::clone(&picks);
    let (mut transfer, _) = transfer(move || {
        *count.lock().unwrap() += 1;
        let _ = blocked.recv();
        Ok(None)
    });
    transfer.import().unwrap();
    assert!(transfer.busy());
    assert!(transfer.poll().is_none());
    transfer.import().unwrap();
    transfer.export(directory.clone(), profile(), None).unwrap();
    drop(release);
    assert!(matches!(finish(&mut transfer), Outcome::Checked(Ok(None))));
    assert!(transfer.poll().is_none());
    assert_eq!(*picks.lock().unwrap(), 1);
    assert!(!directory.exists());
}

#[test]
fn a_worker_that_stops_early_reports_a_failure() {
    let (mut transfer, _) = transfer(|| panic!("expected by this test"));
    assert!(!imported(&mut transfer).unwrap_err().is_empty());
}

#[test]
fn oversized_files_are_rejected_at_the_limit() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("large.json");
    let mut bytes = serde_json::to_vec(&document()).unwrap();
    bytes.resize(MAX_FILE_BYTES as usize, b' ');
    fs::write(&path, &bytes).unwrap();
    assert_eq!(check(&path.clone().into()).unwrap().profile, profile());
    bytes.push(b' ');
    fs::write(&path, &bytes).unwrap();
    let error = check(&path.into()).unwrap_err();
    assert!(error.contains("too large"), "{error}");
}

#[test]
fn a_byte_order_mark_from_a_text_editor_is_accepted() {
    let mut bytes = BYTE_ORDER_MARK.to_vec();
    bytes.extend(serde_json::to_vec(&document()).unwrap());
    assert_eq!(decode(&bytes), Ok(profile()));
}

#[test]
fn text_that_is_not_json_names_the_place_to_fix() {
    let error = decode(b"{\n  \"format\" 1\n}").unwrap_err();
    assert!(error.contains("line 2"), "{error}");
}

#[test]
fn other_json_files_are_not_settings_files() {
    let mut other = document();
    other["format"] = json!("other");
    for document in [json!([]), json!({ "version": VERSION }), other] {
        let error = rejection(&document);
        assert!(error.contains("isn't a"), "{error}");
    }
}

#[test]
fn versions_must_be_known() {
    for version in [json!(null), json!("1"), json!(0), json!(-1), json!(1.5)] {
        let mut document = document();
        document["version"] = version;
        let error = rejection(&document);
        assert!(error.contains("no valid version"), "{error}");
    }
    let mut newer = document();
    newer["version"] = json!(VERSION + 1);
    // A newer layout is reported before fields this version would misread.
    newer["settings"] = json!(null);
    let error = rejection(&newer);
    assert!(error.contains("newer version"), "{error}");
}

#[test]
fn missing_and_unusable_settings_are_rejected() {
    let mut missing = document();
    missing.as_object_mut().unwrap().remove("settings");
    assert!(rejection(&missing).contains("no settings"));
    let mut damaged = document();
    damaged["settings"] = json!({});
    assert!(rejection(&damaged).contains("damaged"));
    let mut newer = document();
    newer["settings"]["schema"] = json!(SETTINGS_SCHEMA + 1);
    assert!(rejection(&newer).contains("newer version"));
}

#[test]
fn video_settings_need_every_field_with_its_type() {
    for video in [
        json!(null),
        json!([true, 0]),
        json!({}),
        json!({ "fullscreen": true }),
        json!({ "gui_scale_offset": 1 }),
        json!({ "fullscreen": 1, "gui_scale_offset": 1 }),
        json!({ "fullscreen": true, "gui_scale_percent": null, "gui_scale_offset": -1 }),
        json!({ "fullscreen": true, "gui_scale_percent": 100, "gui_scale_offset": null }),
        json!({ "fullscreen": true, "gui_scale_offset": 900 }),
    ] {
        let mut document = document();
        document["video"] = video;
        let error = rejection(&document);
        assert!(error.contains("video settings"), "{error}");
    }
}

#[test]
fn version_one_imports_both_gui_scale_formats() {
    use ui::{GuiScaleModifier, GuiScalePercent};

    let mut file = document();
    for value in 1..=200 {
        file["video"] =
            json!({"fullscreen": true, "gui_scale_percent": value, "gui_scale_offset": -1});
        let video = decode(&serde_json::to_vec(&file).unwrap()).unwrap().video;
        assert_eq!(
            video.gui_scale,
            GuiScaleModifier::Percent(GuiScalePercent::new(value).unwrap())
        );
        assert_eq!(
            serde_json::to_value(video).unwrap(),
            json!({"fullscreen": true, "gui_scale_percent": value})
        );
    }
    for offset in [0, -1] {
        file["video"] = json!({"fullscreen": true, "gui_scale_offset": offset});
        let video = decode(&serde_json::to_vec(&file).unwrap()).unwrap().video;
        assert_eq!(video.gui_scale, GuiScaleModifier::LegacyOffset(offset));
        assert_eq!(serde_json::to_value(video).unwrap(), file["video"]);
    }
    for invalid in [
        json!(0),
        json!(201),
        json!(100.5),
        json!("100"),
        json!(null),
    ] {
        file["video"] = json!({"fullscreen": true, "gui_scale_percent": invalid});
        assert!(rejection(&file).contains("video settings"));
    }
    file["video"] = json!({"fullscreen": true, "gui_scale_percent": 201, "gui_scale_offset": 0});
    assert!(rejection(&file).contains("video settings"));
    file["video"] = json!({"gui_scale_percent": 100});
    assert!(rejection(&file).contains("video settings"));
}

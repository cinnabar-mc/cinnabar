use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};

use launcher::install_layout::{InstallEnvironment, Platform};
use test_support::Dir;
use {super::*, launcher::install_layout::InstallLayout};

struct Fake {
    accept: bool,
    asked: Cell<u32>,
}

impl Prompter for Fake {
    fn confirm(&self, _: &str, _: &str) -> Consent {
        self.asked.set(self.asked.get() + 1);
        if self.accept {
            Consent::Accepted
        } else {
            Consent::Declined
        }
    }
    fn info(&self, _: &str, _: &str) {}
    fn alert(&self, _: &str, _: &str) {}
}

pub(super) fn installed_layout(data: &Dir, executable: &str) -> InstallLayout {
    let mut layout = InstallLayout::resolve(
        Platform::Linux,
        &InstallEnvironment {
            executable: PathBuf::from(executable),
            user_root: None,
            home: Some(PathBuf::from("/home/dev")),
            local_app_data: None,
            xdg_config_home: Some(data.path().join("cfg")),
            xdg_data_home: Some(data.path().join("data")),
            xdg_runtime_dir: None,
        },
    )
    .unwrap();
    // Linux layout fixtures also run on Windows, where native scratch paths are not XDG
    // absolute paths. Keep their filesystem writes out of the shared Linux home fallback.
    layout.user_config_root = data.path().join("cfg/cinnabar");
    layout.user_data_root = data.path().join("data/cinnabar");
    layout.with_prepared_assets()
}

#[test]
fn development_layout_needs_no_preparation() {
    let data = Dir::new("dev");
    let layout = installed_layout(&data, "/work/cinnabar/target/release/cinnabar");
    let fake = Fake {
        accept: false,
        asked: Cell::new(0),
    };
    assert_eq!(
        ensure_with(&layout, &fake, false).unwrap(),
        Outcome::NotNeeded
    );
    assert_eq!(fake.asked.get(), 0);
}

/// A setup window process that crashes, as a faulting graphics driver does while the window
/// opens, hands setup to native dialogs instead of failing the launch.
#[test]
fn crashed_setup_window_falls_back_to_native_dialogs() {
    let data = Dir::new("crashed-window");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let fake = Fake {
        accept: false,
        asked: Cell::new(0),
    };
    // A Windows access violation, a Rust panic, and a Unix signal with no exit code.
    let crashes = [
        window::ChildOutcome::Crashed(Some(0xC000_0005_u32 as i32)),
        window::ChildOutcome::Crashed(Some(101)),
        window::ChildOutcome::Crashed(None),
    ];
    for crash in crashes {
        assert_eq!(
            after_window(
                &layout,
                crash,
                &fake,
                false,
                window::Plan {
                    verify: false,
                    prepare: true
                }
            )
            .unwrap(),
            Outcome::Quit
        );
    }
    assert_eq!(fake.asked.get(), 3);
}

#[test]
fn declined_consent_quits_without_running_anything() {
    let data = Dir::new("decline");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let fake = Fake {
        accept: false,
        asked: Cell::new(0),
    };
    assert_eq!(ensure_with(&layout, &fake, false).unwrap(), Outcome::Quit);
    assert!(!consent_marker(&layout).exists());
}

/// Headless setup asks once and quits on a decline without recording consent.
#[test]
fn headless_setup_quits_when_consent_is_declined() {
    let data = Dir::new("headless-decline");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let asked = Cell::new(0);
    let outcome = prepare_headless(
        &layout,
        &AtomicBool::new(false),
        |_, _| {
            asked.set(asked.get() + 1);
            false
        },
        |_| {},
    )
    .unwrap();
    assert_eq!((outcome, asked.get()), (Outcome::Quit, 1));
    assert!(!consent_marker(&layout).exists());
}

#[test]
fn recorded_consent_to_the_same_terms_is_not_asked_again() {
    let data = Dir::new("consent");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let fake = Fake {
        accept: false,
        asked: Cell::new(0),
    };
    record_consent(&layout).unwrap();
    let _ = ensure_with(&layout, &fake, false);
    assert_eq!(fake.asked.get(), 0);
    // Consent recorded for other terms (or by an older build) asks again.
    fs::write(consent_marker(&layout), b"accepted\n").unwrap();
    assert_eq!(ensure_with(&layout, &fake, false).unwrap(), Outcome::Quit);
    assert_eq!(fake.asked.get(), 1);
}

#[test]
fn missing_kit_is_reported_after_consent_and_recorded() {
    let data = Dir::new("nokit");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let fake = Fake {
        accept: true,
        asked: Cell::new(0),
    };
    let error = ensure_with(&layout, &fake, false).unwrap_err();
    assert!(format!("{error:#}").contains("preparation kit"));
    let status = fs::read_to_string(layout.log_dir().join("first-run-status.json")).unwrap();
    assert!(status.contains("\"failed\"") && status.contains("preparation kit"));
    // Consent is remembered, so the retry does not prompt again.
    let _ = ensure_with(&layout, &fake, false);
    assert_eq!(fake.asked.get(), 1);
}

/// Records whether the progress report said "awaiting the user" at each prompt.
struct Observer {
    progress: PathBuf,
    during_confirm: RefCell<Vec<bool>>,
    after_consent: RefCell<Vec<bool>>,
}

impl Observer {
    fn awaiting(&self) -> bool {
        fs::read(&self.progress).is_ok_and(|report| awaiting_user(&report))
    }
}

impl Prompter for Observer {
    fn confirm(&self, _: &str, _: &str) -> Consent {
        self.during_confirm.borrow_mut().push(self.awaiting());
        Consent::Accepted
    }
    // Called once consent is resolved, before any preparation work.
    fn info(&self, _: &str, _: &str) {
        self.after_consent.borrow_mut().push(self.awaiting());
    }
    fn alert(&self, _: &str, _: &str) {}
}

#[test]
fn only_an_open_consent_prompt_reports_awaiting_the_user() {
    let data = Dir::new("awaiting-consent");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let observer = Observer {
        progress: progress_file(&layout),
        during_confirm: RefCell::default(),
        after_consent: RefCell::default(),
    };
    let _ = ensure_with(&layout, &observer, false);
    assert_eq!(observer.during_confirm.borrow().as_slice(), [true]);
    assert_eq!(observer.after_consent.borrow().first(), Some(&false));
    // Already-recorded consent never reports a user wait.
    let _ = fs::remove_file(progress_file(&layout));
    observer.after_consent.borrow_mut().clear();
    let _ = ensure_with(&layout, &observer, false);
    assert_eq!(observer.during_confirm.borrow().len(), 1);
    assert_eq!(observer.after_consent.borrow().first(), Some(&false));
}

#[derive(Default)]
struct Recorder {
    no_prompt: bool,
    alerts: RefCell<Vec<String>>,
}

impl Prompter for Recorder {
    fn confirm(&self, _: &str, _: &str) -> Consent {
        if self.no_prompt {
            Consent::Unavailable
        } else {
            Consent::Accepted
        }
    }
    fn info(&self, _: &str, _: &str) {}
    fn alert(&self, _: &str, message: &str) {
        self.alerts.borrow_mut().push(message.to_owned());
    }
}

#[test]
fn no_consent_surface_fails_visibly_instead_of_quitting() {
    let data = Dir::new("no-prompt");
    let layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    let prompter = Recorder {
        no_prompt: true,
        ..Recorder::default()
    };
    let error = format!("{:#}", ensure_with(&layout, &prompter, false).unwrap_err());
    assert!(error.contains(CONSENT_ENV), "{error}");
    assert_eq!(prompter.alerts.borrow().as_slice(), [error.as_str()]);
    let status = fs::read_to_string(layout.log_dir().join("first-run-status.json")).unwrap();
    assert!(status.contains("\"failed\"") && status.contains(CONSENT_ENV));
    assert!(!consent_marker(&layout).exists());
}

/// The bundled compiler stands in as a script whose check reports a stale pack carrier.
#[cfg(unix)]
#[test]
fn a_failing_step_shows_its_underlying_error_in_the_dialog() {
    use std::{io::Write, os::unix::fs::PermissionsExt};
    use test_support::write_vanilla_manifest;

    let data = Dir::new("failing-step");
    let mut layout = installed_layout(&data, "/nonexistent/opt/cinnabar/bin/cinnabar");
    layout.resource_root = data.path().join("resources");
    let kit = layout.prep_kit();
    let compiler = assets::carriers::kit_compiler(&kit);
    fs::create_dir_all(compiler.parent().unwrap()).unwrap();
    fs::write(
        &compiler,
        "#!/bin/sh\necho '{\"current\":false,\"stale\":[\"world\"],\"needs_pack\":true}'\n",
    )
    .unwrap();
    fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("../escape.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"x").unwrap();
    let archive = zip.finish().unwrap().into_inner();
    let sha = format!("{:x}", Sha256::digest(&archive));
    write_vanilla_manifest(&kit, "https://example.invalid/pack.zip", &sha, "pack.zip");
    // A verified download is reused, so the run reaches the unpack step offline.
    let downloads = layout
        .prepare_workspace()
        .join(assets::vanilla_pack::DOWNLOAD_DIR);
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("pack.zip"), &archive).unwrap();

    let prompter = Recorder::default();
    ensure_with(&layout, &prompter, true).unwrap_err();
    let alerts = prompter.alerts.borrow();
    let [alert] = alerts.as_slice() else {
        panic!("expected one alert, got {alerts:?}");
    };
    assert!(
        alert.contains(
            "Unpacking the Minecraft sample resource pack: unsafe ZIP entry \
             '../escape.txt': traversal components are not allowed"
        ),
        "{alert}"
    );
    assert!(alert.contains("first-run.log"), "{alert}");
}

/// Current carriers and kept textures permit play without a prepared local-world server.
#[cfg(unix)]
#[test]
fn android_game_gate_requires_current_assets_only() {
    use std::os::unix::fs::PermissionsExt;
    use test_support::write_vanilla_manifest;

    let data = Dir::new("android-gate");
    let layout = InstallLayout::android(
        data.path(),
        data.path().join("native/core.so"),
        data.path().join("native/worker.so"),
    )
    .with_prepared_assets();
    let kit = layout.prep_kit();
    let url = "https://example.invalid/pack.zip";
    let stamp = format!("{:x}", Sha256::digest(b"original archive"));
    write_vanilla_manifest(&kit, url, &stamp, "pack.zip");
    let compiler = assets::carriers::kit_compiler(&kit);
    fs::create_dir_all(compiler.parent().unwrap()).unwrap();
    let pack = layout.vanilla_pack_dir();
    let textures = pack.join("textures");
    let stamp_file = pack.join(download::PACK_STAMP);
    for (stale, kept, stamped, gated) in [
        ("[\"world\"]", true, true, true),
        ("[]", true, false, true),
        ("[]", false, true, true),
        ("[]", true, true, false),
    ] {
        if kept {
            fs::create_dir_all(&textures).unwrap();
        } else {
            fs::remove_dir_all(&textures).unwrap();
        }
        if stamped {
            fs::write(&stamp_file, &stamp).unwrap();
        } else {
            fs::remove_file(&stamp_file).unwrap();
        }
        fs::write(
            &compiler,
            format!("#!/bin/sh\necho '{{\"stale\":{stale},\"needs_pack\":false}}'\n"),
        )
        .unwrap();
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            needs_preparation(&layout),
            gated,
            "stale carriers: {stale}, kept textures: {kept}, stamped: {stamped}"
        );
    }

    let archive = test_support::pack_archive(b"replacement texture");
    let repin = format!("{:x}", Sha256::digest(&archive));
    write_vanilla_manifest(&kit, url, &repin, "pack.zip");
    let image = textures.join("block.png");
    fs::write(&image, b"old texture").unwrap();
    assert!(needs_preparation(&layout), "the archive changed in place");

    let partial = pack.with_extension("partial");
    fs::create_dir_all(partial.join("textures")).unwrap();
    fs::write(partial.join(download::PACK_STAMP), repin).unwrap();
    assert!(needs_preparation(&layout), "the copy was never published");

    let prepared = layout.prepared_assets_dir();
    fs::create_dir_all(&prepared).unwrap();
    for carrier in assets::carriers::required() {
        fs::write(prepared.join(carrier.output), b"current").unwrap();
    }
    let downloads = layout
        .prepare_workspace()
        .join(assets::vanilla_pack::DOWNLOAD_DIR);
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("pack.zip"), archive).unwrap();
    assert_eq!(
        ensure_with(&layout, &Recorder::default(), true).unwrap(),
        Outcome::Prepared
    );
    assert_eq!(fs::read(&image).unwrap(), b"replacement texture");
    assert!(!needs_preparation(&layout));
}

#[test]
fn native_setup_title_uses_embedding_identity_with_default_fallback() {
    assert_eq!(
        super::setup_title(Some("Zeno Client")),
        "Zeno Client first-time setup"
    );
    for title in [None, Some(""), Some("  ")] {
        assert_eq!(
            super::setup_title(title),
            format!("{} first-time setup", launcher::PRODUCT_NAME)
        );
    }
}

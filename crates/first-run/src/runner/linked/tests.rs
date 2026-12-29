use std::{fs, path::PathBuf, time::Duration};

use assets::carriers::{ACTOR, STAMP_FILE, WORLD};
use launcher::install_layout::{InstallLayout, vanilla_pack_relative};
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    GateHost, Progress, Prompt, consent_marker, needs_preparation, prefer_supplied,
    prepare_with_host, reclaim_abandoned_extractions,
    test_support::{Dir, pack_archive, write_vanilla_manifest},
};

const CONSENT: &str = "First-time setup";
const FAILED: &str = "Setup failed";
/// Kit generations whose build fails, or runs until it is cancelled.
const BROKEN: &str = "broken";
const ENDLESS: &str = "endless";

/// A compiler driven by the kit's `generation` file, which it also writes as the stamp.
const FAKE: LinkedCompiler = LinkedCompiler {
    check: |options| {
        let current = fs::read_to_string(options.out.join(STAMP_FILE))
            .is_ok_and(|stamp| generation(options).is_ok_and(|kit| kit == stamp));
        Ok(Selection {
            stale: (!current)
                .then(|| WORLD.name.to_owned())
                .into_iter()
                .collect(),
            needs_pack: !current,
            needs_java_font: false,
        })
    },
    prepare: |options, monitor| {
        let generation = generation(options)?;
        monitor.event(&Event::Start {
            name: WORLD.name.into(),
            label: WORLD.label.into(),
        });
        if generation == BROKEN {
            monitor.event(&Event::Failed {
                name: WORLD.name.into(),
                label: WORLD.label.into(),
                required: true,
                error: "no blocks".into(),
            });
            return Err(format!("{}: no blocks", WORLD.label).into());
        }
        if generation == ENDLESS {
            assert!(test_time::wait_until(Duration::from_secs(30), || {
                monitor.cancelled()
            }));
            return Ok("stopped".into());
        }
        for carrier in carriers::required() {
            fs::write(options.out.join(carrier.output), &generation)?;
        }
        fs::write(options.out.join(STAMP_FILE), &generation)?;
        Ok("built".into())
    },
};

fn generation(options: &Options) -> Result<String, Box<dyn Error>> {
    Ok(fs::read_to_string(options.sources.resolve("generation"))?)
}

/// An iOS app whose kit holds `generation` and pins a pack that is already downloaded.
struct App {
    dir: Dir,
    layout: InstallLayout,
}

impl App {
    fn new(label: &str, generation: &str) -> Self {
        link_compiler(FAKE);
        let dir = Dir::new(label);
        let bundle = dir.path().join("Cinnabar.app");
        let layout = InstallLayout::ios(
            bundle.join("local"),
            &dir.path().join("home"),
            bundle.join("Cinnabar"),
        );
        let archive = pack_archive(b"texture");
        write_vanilla_manifest(
            &layout.prep_kit(),
            "https://127.0.0.1:9/pack.zip",
            &format!("{:x}", Sha256::digest(&archive)),
            "pack.zip",
        );
        let downloads = layout
            .prepare_workspace()
            .join(assets::vanilla_pack::DOWNLOAD_DIR);
        fs::create_dir_all(&downloads).unwrap();
        fs::write(downloads.join("pack.zip"), archive).unwrap();
        let app = Self { dir, layout };
        app.set_generation(generation);
        app
    }

    /// Installs another version of the app's kit.
    fn set_generation(&self, generation: &str) {
        fs::write(self.layout.prep_kit().join("generation"), generation).unwrap();
    }

    /// Leaves what an app killed while unpacking leaves: up to a whole unpacked pack.
    fn abandon_extraction(&self) -> PathBuf {
        let staging = self
            .layout
            .prepare_workspace()
            .join(".local/assets/bedrock-samples/test/full.extracting-1-1");
        fs::create_dir_all(staging.join("resource_pack")).unwrap();
        staging
    }

    fn world(&self) -> String {
        fs::read_to_string(self.layout.compiled_assets.join(WORLD.output)).unwrap()
    }

    /// Runs setup with `answer` deciding whether each prompt's first button is pressed; returns
    /// whether the game could start, the prompts' titles and every progress detail.
    fn set_up(&self, answer: impl FnMut(&Prompt) -> bool) -> (bool, Vec<String>, Vec<String>) {
        let cancel = AtomicBool::new(false);
        let mut player = Player {
            answer,
            cancel: &cancel,
            endless: fs::read_to_string(self.layout.prep_kit().join("generation")).unwrap()
                == ENDLESS,
            titles: Vec::new(),
            details: Vec::new(),
        };
        let started = prepare_with_host(&self.layout, &cancel, &mut player);
        (started, player.titles, player.details)
    }
}

struct Player<'a, F> {
    answer: F,
    cancel: &'a AtomicBool,
    /// The build never ends by itself, so press Cancel once it starts.
    endless: bool,
    titles: Vec<String>,
    details: Vec<String>,
}

impl<F: FnMut(&Prompt) -> bool> GateHost for Player<'_, F> {
    fn progress(&mut self, update: &Progress) {
        if self.endless && update.detail.contains(WORLD.label) {
            assert_eq!(update.cancel.as_deref(), Some("Cancel"));
            self.endless = false;
            self.cancel.store(true, Ordering::Relaxed);
        }
        self.details.push(update.detail.clone());
    }

    fn show(&mut self, _: &Prompt) {
        unreachable!("setup asks no question that answers itself");
    }

    fn choose(&mut self, prompt: &Prompt) -> Option<usize> {
        self.titles.push(prompt.title.clone());
        // Pressing Retry forever would hang a setup that can never succeed.
        assert!(self.titles.len() < 5, "{}: {}", prompt.title, prompt.body);
        (self.answer)(prompt).then_some(0)
    }
}

#[test]
fn setup_frees_abandoned_extractions_even_when_the_pack_is_unpacked() {
    let app = App::new("linked-abandoned-setup", "one");
    let kept = ["one", "two"].map(|generation| {
        app.set_generation(generation);
        let abandoned = app.abandon_extraction();
        assert!(app.set_up(|_| true).0);
        abandoned.exists()
    });
    assert_eq!(kept, [false, false]);
}

#[test]
fn a_launch_that_skips_setup_frees_abandoned_extractions() {
    let app = App::new("linked-abandoned-launch", "one");
    assert!(app.set_up(|_| true).0);
    let abandoned = app.abandon_extraction();
    assert!(!needs_preparation(&app.layout));
    reclaim_abandoned_extractions(&app.layout);
    assert!(test_time::wait_until(Duration::from_secs(10), || {
        !abandoned.exists()
    }));
}

#[test]
fn declining_consent_prepares_nothing() {
    let app = App::new("linked-decline", "one");
    let (started, titles, details) = app.set_up(|prompt| {
        assert_eq!(prompt.body, crate::CONSENT_BODY);
        assert!(
            prompt
                .buttons
                .iter()
                .any(|button| button.open.as_deref() == Some(crate::EULA_URL))
        );
        false
    });
    assert!(!started && details.is_empty());
    assert_eq!(titles, [CONSENT]);
    assert!(!consent_marker(&app.layout).exists());
    assert!(!app.layout.prepared_assets_dir().exists());
}

#[test]
fn setup_runs_once_and_again_only_after_an_update() {
    let app = App::new("linked-once", "one");
    assert!(needs_preparation(&app.layout));
    let (started, titles, _) = app.set_up(|_| true);
    assert!(started);
    assert_eq!((titles, app.world()), (vec![CONSENT.into()], "one".into()));
    assert!(app.layout.vanilla_pack_dir().join("textures").is_dir());

    assert!(!needs_preparation(&app.layout));
    let (started, titles, details) = app.set_up(|_| panic!("asked again"));
    assert!(started && titles.is_empty() && details.is_empty());

    // An update rebuilds from the pack already on the device, without a prompt or a download.
    app.set_generation("two");
    assert!(needs_preparation(&app.layout));
    let (started, _, details) = app.set_up(|_| panic!("asked again"));
    assert!(started && details.iter().all(|detail| !detail.contains("MB")));
    assert_eq!(app.world(), "two");
}

#[test]
fn a_failed_build_publishes_nothing_and_can_be_retried() {
    let app = App::new("linked-failure", BROKEN);
    let mut failures = 0;
    let (started, titles, _) = app.set_up(|prompt| {
        if prompt.title == FAILED {
            assert_eq!(prompt.body, format!("{}: no blocks", WORLD.label));
            assert_eq!(prompt.buttons[0].label, "Retry");
            assert!(!app.layout.prepared_assets_dir().exists());
            assert!(needs_preparation(&app.layout));
            failures += 1;
            if failures == 2 {
                app.set_generation("fixed");
            }
        }
        true
    });
    assert!(started);
    assert_eq!(titles, [CONSENT, FAILED, FAILED]);
    assert_eq!(app.world(), "fixed");
}

#[test]
fn cancelling_returns_to_a_screen_that_starts_setup_again() {
    let app = App::new("linked-cancel", ENDLESS);
    let mut asked = 0;
    let (started, titles, _) = app.set_up(|_| {
        asked += 1;
        if asked == 2 {
            assert!(!app.layout.prepared_assets_dir().exists());
            app.set_generation("one");
        }
        true
    });
    assert!(started);
    assert_eq!(titles, [CONSENT, CONSENT]);
}

/// iOS can end the app at any point of a build or publication.
#[test]
fn an_app_killed_during_setup_recovers_on_the_next_launch() {
    let app = App::new("linked-killed", "one");
    let staged = app.layout.prepare_workspace().join(carriers::COMPILED_DIR);
    fs::create_dir_all(&staged).unwrap();
    fs::write(staged.join(WORLD.output), b"half").unwrap();
    fs::write(staged.join("leftover"), b"half").unwrap();
    assert!(app.set_up(|_| true).0);
    assert_eq!(app.world(), "one");
    let prepared = app.layout.prepared_assets_dir();
    assert!(!prepared.join("leftover").exists());

    // Between the two renames of a publication, only the earlier set exists.
    fs::rename(&prepared, prepared.with_extension("previous")).unwrap();
    assert!(!needs_preparation(&app.layout));
    assert_eq!(app.world(), "one");
}

/// Adds a complete set below `root`, as `add-assets.py` or a copy into Documents does.
fn supply(root: &Path, generation: &str) {
    let compiled = root.join("assets/compiled");
    let pack = root.join(vanilla_pack_relative());
    fs::create_dir_all(&compiled).unwrap();
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("manifest.json"), b"{}").unwrap();
    for carrier in carriers::required().chain([&ACTOR]) {
        fs::write(compiled.join(carrier.output), generation).unwrap();
    }
    fs::write(compiled.join(STAMP_FILE), generation).unwrap();
}

/// Each supplied set counts only when this build made it, so an outdated bundle must neither
/// start the game nor hide a current copy, which works offline.
#[test]
fn the_first_supplied_set_that_this_build_made_skips_setup() {
    let app = App::new("linked-supplied", "one");
    let (bundle, documents) = (
        app.layout.resource_root.clone(),
        app.layout.user_data_root.clone(),
    );
    let chosen = || {
        let layout = prefer_supplied(
            app.layout.clone(),
            InstallLayout::ios_supplied(
                bundle.clone(),
                &app.dir.path().join("home"),
                app.layout.core_executable.clone(),
            ),
        );
        assert_eq!(layout.is_installed(), needs_preparation(&layout));
        layout
    };
    assert_eq!(chosen(), app.layout);

    supply(&bundle, "one");
    assert!(chosen().compiled_assets.starts_with(&bundle));
    supply(&documents, "one");
    assert!(chosen().compiled_assets.starts_with(&bundle));

    supply(&bundle, "old");
    let copied = chosen();
    assert!(!needs_preparation(&copied));
    assert!(copied.compiled_assets.starts_with(&documents));
    assert!(copied.vanilla_pack_dir().starts_with(&documents));

    supply(&documents, "old");
    assert_eq!(chosen(), app.layout);
    fs::remove_file(bundle.join("assets/compiled").join(STAMP_FILE)).unwrap();
    assert_eq!(chosen(), app.layout);
}

/// Desktop and Android kits bring a compiler, which must stay the one that runs.
#[test]
fn a_kit_with_its_own_compiler_is_not_replaced() {
    let app = App::new("linked-precedence", "one");
    let kit = app.layout.prep_kit();
    assert!(instead_of(&kit).is_some());
    let compiler = carriers::kit_compiler(&kit);
    fs::create_dir_all(compiler.parent().unwrap()).unwrap();
    fs::write(compiler, b"").unwrap();
    assert!(instead_of(&kit).is_none());
}

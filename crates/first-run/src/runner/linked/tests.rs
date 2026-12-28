use std::{cell::Cell, fs, path::PathBuf};

use launcher::install_layout::InstallLayout;
use sha2::{Digest, Sha256};

use super::*;
use crate::{
    GateHost, Progress, Prompt, consent_marker, needs_preparation, prepare_with_host,
    supplied_current,
    test_support::{Dir, pack_archive, write_vanilla_manifest},
};

const KIT_LIST: &str = "packaging/common/prep-kit-files.txt";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// An iOS app whose bundle holds the packaged kit, which has no compiler.
fn app(dir: &Dir) -> InstallLayout {
    let bundle = dir.path().join("Cinnabar.app");
    let layout = InstallLayout::ios(
        bundle.join("local"),
        &dir.path().join("home"),
        bundle.join("Cinnabar"),
    );
    let checkout = Sources::Checkout(repository());
    let kit = Sources::Kit(layout.prep_kit());
    let list = fs::read_to_string(repository().join(KIT_LIST)).unwrap();
    for file in list.lines() {
        let target = kit.resolve(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(checkout.resolve(file), target).unwrap();
    }
    layout
}

/// Pins the kit to a tiny pack that is already downloaded and that no required recipe accepts.
fn pin_unusable_pack(layout: &InstallLayout) {
    let archive = pack_archive(b"not an image");
    let sha = format!("{:x}", Sha256::digest(&archive));
    write_vanilla_manifest(
        &layout.prep_kit(),
        "https://127.0.0.1:9/pack.zip",
        &sha,
        "pack.zip",
    );
    let downloads = layout
        .prepare_workspace()
        .join(assets::vanilla_pack::DOWNLOAD_DIR);
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("pack.zip"), archive).unwrap();
}

/// Keeps the optional Java font offline: its pin no longer matches, so nothing is requested.
fn unpin_java_font(layout: &InstallLayout) {
    let kit = Sources::Kit(layout.prep_kit());
    fs::write(kit.resolve(assets::java_font::MANIFEST), b"{}").unwrap();
}

/// Presses the first button of `answers` prompts, then closes.
struct Player<'a> {
    answers: usize,
    /// Presses Cancel as soon as a carrier starts compiling.
    cancel: Option<&'a AtomicBool>,
    prompts: Vec<Prompt>,
    details: Vec<String>,
}

impl Player<'_> {
    fn new(answers: usize) -> Self {
        Self {
            answers,
            cancel: None,
            prompts: Vec::new(),
            details: Vec::new(),
        }
    }

    fn titles(&self) -> Vec<&str> {
        self.prompts
            .iter()
            .map(|prompt| prompt.title.as_str())
            .collect()
    }
}

impl GateHost for Player<'_> {
    fn progress(&mut self, update: &Progress) {
        if update.detail.contains(": Compiling")
            && let Some(cancel) = self.cancel
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.details.push(update.detail.clone());
    }

    fn show(&mut self, _: &Prompt) {
        unreachable!("setup asks no question that answers itself");
    }

    fn choose(&mut self, prompt: &Prompt) -> Option<usize> {
        self.prompts.push(prompt.clone());
        (self.prompts.len() <= self.answers).then_some(0)
    }
}

const CONSENT: &str = "First-time setup";
const FAILED: &str = "Setup failed";

#[test]
fn a_kit_without_a_compiler_is_planned_in_process() {
    let dir = Dir::new("linked-plan");
    let layout = app(&dir);
    let selection = crate::prepare::check(&layout, &layout.prepared_assets_dir()).unwrap();
    assert_eq!(selection.stale.len(), carriers::CARRIERS.len());
    assert!(selection.needs_pack);
    assert!(needs_preparation(&layout));
    // Planning is part of every launch, so it must leave nothing behind.
    assert!(!layout.user_data_root.exists());
}

/// Files with the right names say nothing about which build made them.
#[test]
fn supplied_carriers_without_a_matching_stamp_are_refused() {
    let dir = Dir::new("linked-supplied");
    let layout = app(&dir);
    let supplied = InstallLayout::ios_supplied(
        layout.resource_root.clone(),
        &dir.path().join("home"),
        layout.core_executable.clone(),
    );
    fs::create_dir_all(supplied.vanilla_pack_dir()).unwrap();
    fs::create_dir_all(&supplied.compiled_assets).unwrap();
    for carrier in carriers::CARRIERS {
        fs::write(supplied.compiled_assets.join(carrier.output), b"old").unwrap();
    }
    assert!(carriers::required_present(&supplied.compiled_assets));
    assert!(!supplied_current(&layout, &supplied));
}

#[test]
fn declining_consent_prepares_nothing() {
    let dir = Dir::new("linked-decline");
    let layout = app(&dir);
    let mut player = Player::new(0);
    assert!(!prepare_with_host(
        &layout,
        &AtomicBool::new(false),
        &mut player
    ));
    assert_eq!(player.titles(), [CONSENT]);
    assert_eq!(player.prompts[0].body, crate::CONSENT_BODY);
    let links: Vec<_> = player.prompts[0]
        .buttons
        .iter()
        .filter_map(|button| button.open.as_deref())
        .collect();
    assert_eq!(links, [crate::EULA_URL]);
    assert!(!consent_marker(&layout).exists());
    assert!(!layout.prepared_assets_dir().exists());
}

/// A failed build must name the carrier, publish nothing and leave setup able to run again.
#[test]
fn a_failed_build_offers_a_retry_that_runs_setup_again() {
    let dir = Dir::new("linked-failure");
    let layout = app(&dir);
    pin_unusable_pack(&layout);
    unpin_java_font(&layout);
    let mut player = Player::new(2);
    assert!(!prepare_with_host(
        &layout,
        &AtomicBool::new(false),
        &mut player
    ));
    assert_eq!(player.titles(), [CONSENT, FAILED, FAILED]);
    let message = &player.prompts[1].body;
    assert!(
        carriers::required().any(|carrier| message.starts_with(&format!("{}: ", carrier.label))),
        "{message}"
    );
    assert_eq!(player.prompts[1].buttons[0].label, "Retry");
    assert!(!layout.prepared_assets_dir().exists());
    assert!(needs_preparation(&layout));
    let log = fs::read_to_string(crate::prepare::log_path(&layout)).unwrap();
    assert!(log.contains("first-run preparation failed"), "{log}");
}

#[test]
fn cancelling_a_build_returns_to_the_consent_screen() {
    let dir = Dir::new("linked-cancel");
    let layout = app(&dir);
    pin_unusable_pack(&layout);
    unpin_java_font(&layout);
    let cancel = AtomicBool::new(false);
    let mut player = Player {
        cancel: Some(&cancel),
        ..Player::new(1)
    };
    assert!(!prepare_with_host(&layout, &cancel, &mut player));
    assert_eq!(player.titles(), [CONSENT, CONSENT]);
    assert!(!layout.prepared_assets_dir().exists());
}

/// The whole first launch from the pinned pack, offline, then what later launches decide.
#[test]
fn the_pinned_pack_prepares_an_app_once() {
    let dir = Dir::new("linked-pinned");
    let layout = app(&dir);
    unpin_java_font(&layout);
    let source = assets::vanilla_source();
    let downloads = Path::new(assets::vanilla_pack::DOWNLOAD_DIR);
    let archive = repository().join(downloads).join(&*source.archive);
    if !archive.is_file() {
        #[expect(
            clippy::print_stderr,
            reason = "names the skipped test's missing fixture"
        )]
        {
            eprintln!(
                "missing fixture: sample pack archive at {}; skipping (run `make vanilla-assets`)",
                archive.display()
            );
        }
        return;
    }
    let local = layout.prepare_workspace().join(downloads);
    fs::create_dir_all(&local).unwrap();
    fs::copy(&archive, local.join(&*source.archive)).unwrap();

    let cancel = AtomicBool::new(false);
    let mut player = Player::new(1);
    assert!(prepare_with_host(&layout, &cancel, &mut player));
    assert_eq!(player.titles(), [CONSENT]);
    assert!(carriers::required_present(&layout.compiled_assets));
    assert!(layout.vanilla_pack_dir().join("textures").is_dir());

    // The next launch starts the game without setup.
    assert!(!needs_preparation(&layout));
    let mut player = Player::new(0);
    assert!(prepare_with_host(&layout, &cancel, &mut player));
    assert!(player.prompts.is_empty() && player.details.is_empty());

    // The same carriers inside the app skip setup too, until the kit changes.
    let supplied = InstallLayout::ios_supplied(
        layout.resource_root.clone(),
        &dir.path().join("other-home"),
        layout.core_executable.clone(),
    );
    super::super::copy_tree(&layout.compiled_assets, &supplied.compiled_assets).unwrap();
    fs::create_dir_all(supplied.vanilla_pack_dir()).unwrap();
    assert!(supplied_current(&layout, &supplied));

    // A lost carrier is rebuilt from the kept pack without asking again.
    let lost = layout.compiled_assets.join(carriers::HUD.output);
    fs::remove_file(&lost).unwrap();
    assert!(needs_preparation(&layout));
    let mut player = Player::new(0);
    assert!(prepare_with_host(&layout, &cancel, &mut player));
    assert!(lost.is_file() && player.prompts.is_empty());
    let steps = Cell::new(0);
    for detail in &player.details {
        assert!(!detail.contains("MB"), "{detail}");
        steps.set(steps.get() + usize::from(detail.contains(carriers::HUD.label)));
    }
    assert_ne!(steps.get(), 0);

    fs::write(
        Sources::Kit(layout.prep_kit()).resolve(carriers::FONT_MANIFEST),
        b"changed",
    )
    .unwrap();
    assert!(!supplied_current(&layout, &supplied));
}

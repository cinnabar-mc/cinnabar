//! The iOS app's first launch with the real compiler and the kit the IPA ships.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use assets::carriers::{self, Sources};
use first_run::{GateHost, LinkedCompiler, Progress, Prompt};
use launcher::install_layout::InstallLayout;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// Accepts the EULA once and records what setup shows.
#[derive(Default)]
struct Player {
    prompts: usize,
    details: Vec<String>,
}

impl GateHost for Player {
    fn progress(&mut self, update: &Progress) {
        self.details.push(update.detail.clone());
    }

    fn show(&mut self, prompt: &Prompt) {
        panic!("unexpected question: {}", prompt.title);
    }

    fn choose(&mut self, prompt: &Prompt) -> Option<usize> {
        self.prompts += 1;
        assert_eq!(self.prompts, 1, "{}: {}", prompt.title, prompt.body);
        Some(0)
    }
}

/// Stages the kit as `packaging/common/stage-payload.sh` does for the IPA: inputs, no compiler.
fn stage_kit(layout: &InstallLayout) {
    let (checkout, kit) = (
        Sources::Checkout(repository()),
        Sources::Kit(layout.prep_kit()),
    );
    let list = fs::read_to_string(checkout.resolve("packaging/common/prep-kit-files.txt")).unwrap();
    for file in list.lines() {
        let target = kit.resolve(file);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::copy(checkout.resolve(file), target).unwrap();
    }
    // A changed pin keeps the optional Java font offline.
    fs::write(kit.resolve(assets::java_font::MANIFEST), b"{}").unwrap();
}

#[test]
fn the_pinned_pack_prepares_the_app_once() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = dir.path().join("Cinnabar.app");
    let resources = bundle.join("local");
    let layout = InstallLayout::ios(
        resources.clone(),
        &dir.path().join("home"),
        bundle.join("Cinnabar"),
    );
    stage_kit(&layout);
    first_run::link_compiler(LinkedCompiler {
        check: asset_compiler::prepare::check,
        prepare: asset_compiler::prepare::prepare,
    });
    assert!(first_run::needs_preparation(&layout));

    let archive = &*assets::vanilla_source().archive;
    let downloads = Path::new(assets::vanilla_pack::DOWNLOAD_DIR);
    let pinned = repository().join(downloads).join(archive);
    if !pinned.is_file() {
        #[expect(
            clippy::print_stderr,
            reason = "names the fixture a skipped test misses"
        )]
        {
            eprintln!(
                "missing fixture: sample pack archive at {}; skipping (run `make vanilla-assets`)",
                pinned.display()
            );
        }
        return;
    }
    let local = layout.prepare_workspace().join(downloads);
    fs::create_dir_all(&local).unwrap();
    fs::copy(&pinned, local.join(archive)).unwrap();

    let cancel = AtomicBool::new(false);
    let mut player = Player::default();
    assert!(first_run::prepare_with_host(&layout, &cancel, &mut player));
    assert_eq!(player.prompts, 1);
    assert!(carriers::required_present(&layout.compiled_assets));
    assert!(layout.vanilla_pack_dir().join("textures").is_dir());
    assert!(!first_run::needs_preparation(&layout));

    // The same carriers inside the app skip setup too, until the kit changes.
    let supplied = InstallLayout::ios_supplied(
        resources,
        &dir.path().join("other"),
        bundle.join("Cinnabar"),
    );
    fs::create_dir_all(supplied.compiled_assets.parent().unwrap()).unwrap();
    fs::rename(&layout.compiled_assets, &supplied.compiled_assets).unwrap();
    fs::create_dir_all(supplied.vanilla_pack_dir()).unwrap();
    assert!(first_run::supplied_current(&layout, &supplied));
    let kit = Sources::Kit(layout.prep_kit());
    fs::write(kit.resolve(carriers::OREUI_ICONS_MANIFEST), b"changed").unwrap();
    assert!(!first_run::supplied_current(&layout, &supplied));
}

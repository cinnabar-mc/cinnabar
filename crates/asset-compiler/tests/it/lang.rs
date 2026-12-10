use std::{fs, path::Path};

use pack_compiler::compile_lang_assets;

#[test]
fn pinned_pack_language_compiles_against_the_pinned_identity() {
    let Some(pack) = crate::fixture_input::env_path("PINNED_VANILLA_PACK") else {
        return;
    };
    let manifest =
        fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/vanilla-source.json"))
            .unwrap();
    let compiled =
        compile_lang_assets(&pack, &manifest, Some(assets::VANILLA_EN_US_LANG_SHA256)).unwrap();
    assert!(compiled.report.entries > 0);
}

use resource_pack::{AdmissionError, PackAdmission};

use client_runtime::pack_admission::ResourcePackAdmissionState;

/// Serializes tests that go through the process-wide block overlay cache.
static OVERLAY_CACHE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn unchanged_icon_subscribers_reuse_outputs_without_baking_block_art() {
    let stack = resource_pack::validate_handoff(protocol::ResourcePackHandoff::default());
    let previous =
        std::sync::Arc::new(client_ui::ui_runtime::presentation::SessionIcons::default());
    let baked = std::cell::Cell::new(0);
    let bake = |_: &resource_pack::LayeredPackView| {
        baked.set(baked.get() + 1);
        super::BlockIcons {
            icons: vec![client_ui::ui_runtime::presentation::SessionIcon {
                identifier: "test:cube".into(),
                metadata: 0,
                width: 1,
                height: 1,
                rgba8: vec![255; 4].into(),
            }],
            ..Default::default()
        }
    };
    let (reused, reads) = super::compile_icons(
        &stack,
        &|| false,
        false,
        Some(previous.clone()),
        &[],
        None,
        bake,
    )
    .unwrap();
    assert!(std::sync::Arc::ptr_eq(reused.as_ref().unwrap(), &previous));
    assert!(reads.is_none());
    assert_eq!(baked.get(), 0);
    assert!(
        super::compile_icons(
            &stack,
            &|| true,
            true,
            Some(previous.clone()),
            &[],
            None,
            bake
        )
        .is_none()
    );
    assert_eq!(baked.get(), 0);
    let (fresh, reads) =
        super::compile_icons(&stack, &|| false, true, Some(previous), &[], None, bake).unwrap();
    assert_eq!(baked.get(), 1);
    assert_eq!(fresh.unwrap().icons[0].identifier.as_ref(), "test:cube");
    assert!(reads.is_some());
}

/// Serializes fixtures that share the retained block-overlay cache.
pub(super) fn overlay_cache() -> std::sync::MutexGuard<'static, ()> {
    OVERLAY_CACHE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
fn absent_or_rejected_application_preserves_optional_admission() {
    let _cache = overlay_cache();
    let application = super::prepare_pack_application(
        protocol::ResourcePackHandoff::default(),
        &protocol::CustomBlocks::default(),
        &[],
        &[],
        false,
    );
    assert!(matches!(application.admission, PackAdmission::None));
    assert!(application.server_lang.is_none());
    let pack = protocol::ResourcePackArchive::unencrypted(
        "11111111-2222-3333-4444-555555555555".parse().unwrap(),
        "1.2.3".into(),
        String::new(),
        vec![0; 32],
    );
    let application = super::prepare_pack_application(
        protocol::ResourcePackHandoff::from_archives(vec![pack]),
        &protocol::CustomBlocks::default(),
        &[],
        &[],
        false,
    );
    let overlay = application.server_lang;
    let PackAdmission::Validated(stack) = application.admission else {
        panic!("a dropped pack still yields an admitted stack");
    };
    assert!(stack.packs().is_empty());
    assert_eq!(
        stack.rejections()[0].reason,
        AdmissionError::InvalidZipFooter
    );
    assert!(overlay.is_none());
}

// A required pack that fails validation refuses the join in vanilla's words;
// an optional one is dropped and the join goes on.
#[test]
fn a_rejected_required_pack_refuses_the_join() {
    let _cache = overlay_cache();
    for required in [false, true] {
        let broken = protocol::ResourcePackArchive::unencrypted(
            "11111111-2222-3333-4444-555555555555".parse().unwrap(),
            "1.2.3".into(),
            String::new(),
            vec![0; 32],
        );
        let handoff =
            protocol::ResourcePackHandoff::from_archives(vec![broken]).with_required(required);
        assert_eq!(handoff.required(), required);
        let application = super::prepare_pack_application(
            handoff,
            &protocol::CustomBlocks::default(),
            &[],
            &[],
            false,
        );
        let outcome = super::required_packs_applied(required, &application.admission);
        assert_eq!(outcome.is_err(), required);
        if let Err(error) = outcome {
            let failure = client_session::session_failure_display(&error.to_string(), None);
            assert_eq!(
                launcher::menu::disconnect::describe(&failure).body,
                launcher::menu::disconnect::DisconnectBody::Key("disconnectionScreen.resourcePack")
            );
        }
    }
}

fn lang_pack(id: u128, lang: &[u8]) -> protocol::ResourcePackArchive {
    archive(id, &[("texts/en_US.lang", lang)])
}

fn archive(id: u128, files: &[(&str, &[u8])]) -> protocol::ResourcePackArchive {
    use std::io::Write;
    let id = format!("00000000-0000-0000-0000-{id:012x}");
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in
        std::iter::once(("manifest.json", manifest.as_bytes())).chain(files.iter().copied())
    {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let archive = writer.finish().unwrap().into_inner();
    protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        archive,
    )
}

fn files_pack(files: &[(&str, &[u8])]) -> resource_pack::LayeredPackView {
    use std::io::Write;
    let id = "00000000-0000-0000-0000-00000000000a";
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in
        std::iter::once(("manifest.json", manifest.as_bytes())).chain(files.iter().copied())
    {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let archive = protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        writer.finish().unwrap().into_inner(),
    );
    resource_pack::LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![archive]),
    ))
}

#[test]
fn ui_glint_uses_the_winning_raster_and_restores_the_lower_pack_on_removal() {
    use std::io::Cursor;
    let encode = |width, height, color| {
        let mut encoded = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba(color))
            .write_to(&mut encoded, image::ImageFormat::Png)
            .unwrap();
        encoded.into_inner()
    };
    let path = format!("{}.png", assets::entity::ITEM_GLINT_TEXTURE_IDENTIFIER);
    let low = encode(3, 2, [200, 0, 0, 255]);
    let high = encode(640, 617, [0, 200, 0, 255]);
    // Each one-shot handoff owns a fresh archive of the same lower-priority pixels.
    let lower = || archive(1, &[(&path, &low)]);
    let upper = archive(2, &[(&path, &high)]);
    let read = |archives| {
        let view = resource_pack::LayeredPackView::new(resource_pack::validate_handoff(
            protocol::ResourcePackHandoff::from_archives(archives),
        ));
        super::collect_server_ui(&view).and_then(|pack| pack.item_glint.clone())
    };
    let base = read(vec![lower()]).unwrap();
    // Protocol handoffs list the highest-priority pack first.
    let winner = read(vec![upper, lower()]).unwrap();
    assert_eq!(winner.dimensions(), [640, 617]);
    assert_eq!(&winner.pixels()[..4], &[0, 200, 0, 255]);
    assert_ne!(winner.identity(), base.identity());
    let restored = read(vec![lower()]).unwrap();
    assert_eq!(restored, base);
    assert!(read(Vec::new()).is_none());
    let malformed = read(vec![archive(3, &[(&path, b"invalid image")])]);
    assert!(malformed.is_none());
}

/// Only a pack image without one visible pixel blanks an effect's icon, judged on the file the
/// HUD draws: a `.png` before a `.tga`, at any size it accepts, and never a texture set.
#[test]
fn transparent_effect_icons_are_blank() {
    let encode = |width, alpha, format| {
        let mut encoded = std::io::Cursor::new(Vec::new());
        let mut image = image::RgbaImage::from_pixel(width, 18, image::Rgba([9, 9, 9, 0]));
        image.put_pixel(17, 17, image::Rgba([9, 9, 9, alpha]));
        image.write_to(&mut encoded, format).unwrap();
        encoded.into_inner()
    };
    let [clear, faint] = [0, 1].map(|alpha| encode(18, alpha, image::ImageFormat::Png));
    let [clear_tga, faint_tga] = [0, 1].map(|alpha| encode(18, alpha, image::ImageFormat::Tga));
    let wide = encode(2048, 0, image::ImageFormat::Png);
    let blank = |files: &[(&str, &[u8])]| {
        let pack = super::collect_server_ui(&files_pack(files)).unwrap();
        pack.blank_effect_icons.iter().copied().collect::<Vec<_>>()
    };
    let png = "textures/ui/night_vision_effect.png";
    let tga = "textures/ui/night_vision_effect.tga";
    let set = "textures/ui/night_vision_effect.texture_set.json";
    let clear_set = br#"{"format_version":"1.16.100","minecraft:texture_set":{"color":[0,0,0,0]}}"#;
    assert_eq!(
        blank(&[(png, &clear), ("textures/ui/speed_effect.png", &faint)]),
        [16]
    );
    assert_eq!(blank(&[(tga, &clear_tga)]), [16]);
    assert_eq!(blank(&[(png, &wide)]), [16]);
    assert_eq!(blank(&[(png, &clear), (tga, &faint_tga)]), [16]);
    assert!(blank(&[(png, &faint), (tga, &clear_tga)]).is_empty());
    assert!(blank(&[(tga, &faint_tga), (set, clear_set)]).is_empty());
    assert!(blank(&[(png, b"invalid image"), (tga, &clear_tga)]).is_empty());
    assert!(blank(&[("textures/ui/other.png", &clear)]).is_empty());
    for unindexed in [
        "textures/ui/night_vision_effect.PNG",
        "textures/ui/Night_Vision_Effect.png",
    ] {
        assert!(blank(&[(unindexed, &clear)]).is_empty(), "{unindexed}");
    }
    // A visible image stays the winner when its file is large.
    let mut large = faint.clone();
    large.resize(resource_pack::MAX_PACK_TEXTURE_BYTES as usize + 1, 0);
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            archive(2, &[(png, &large)]),
            archive(1, &[(png, &clear)]),
        ]));
    let view = resource_pack::LayeredPackView::new(stack);
    let pack = super::collect_server_ui(&view).unwrap();
    assert!(pack.blank_effect_icons.is_empty());
}

#[test]
fn ui_index_loads_custom_paths_and_extensions() {
    let path = "custom/inventory.uidx";
    let view = files_pack(&[
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["custom/inventory.uidx"]}"#,
        ),
        (
            path,
            br#"{"namespace":"custom","inventory":{"type":"panel"}}"#,
        ),
        ("custom/unlisted.uidx", b"unlisted data"),
    ]);
    let pack = super::collect_server_ui(&view).unwrap();
    assert!(pack.ui_layers[0].iter().any(|(name, _)| name == path));
    assert!(
        !pack.ui_layers[0]
            .iter()
            .any(|(name, _)| name == "custom/unlisted.uidx")
    );
    let mut catalog = json_ui::Catalog::default();
    catalog.apply_pack(
        pack.ui_layers[0]
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
    );
    assert!(catalog.lookup("custom", "inventory").is_some());
}

/// Indexed definition documents totalling `sizes` MiB of padding, named so they
/// load in order, with each namespace's `card` control.
fn padded_definitions(sizes: &[usize]) -> Vec<(String, String)> {
    sizes
        .iter()
        .enumerate()
        .map(|(i, mib)| {
            (
                format!("ui/doc_{i:02}.json"),
                format!(
                    r##"{{"namespace":"doc{i}","card":{{"type":"panel","property_bag":{{"#padding":"{}"}}}}}}"##,
                    "x".repeat(mib * 1024 * 1024)
                ),
            )
        })
        .collect()
}

/// The namespaces of `docs` whose `card` reaches the catalog.
fn loaded_namespaces(docs: &[(String, String)]) -> Vec<usize> {
    let index = format!(
        r#"{{"ui_defs":{}}}"#,
        serde_json::to_string(&docs.iter().map(|(path, _)| path).collect::<Vec<_>>()).unwrap()
    );
    let mut files = vec![("ui/_ui_defs.json", index.as_bytes())];
    files.extend(
        docs.iter()
            .map(|(path, text)| (path.as_str(), text.as_bytes())),
    );
    let pack = super::collect_server_ui(&files_pack(&files)).unwrap();
    let mut catalog = json_ui::Catalog::default();
    catalog.apply_pack(
        pack.ui_layers[0]
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
    );
    (0..docs.len())
        .filter(|i| catalog.lookup(&format!("doc{i}"), "card").is_some())
        .collect()
}

/// Generated HUD packs ship more than 16 MiB of definitions, and all of it loads.
#[test]
fn ui_definitions_past_sixteen_mib_all_load() {
    let docs = padded_definitions(&[9, 9, 0]);
    assert_eq!(loaded_namespaces(&docs), [0, 1, 2]);
}

/// The stack's definitions stay bounded: a document past the allowance is skipped,
/// and a later one that still fits loads.
#[test]
fn ui_definitions_stop_at_the_stack_allowance() {
    let mib = super::ui::MAX_SERVER_UI_BYTES / (1024 * 1024);
    let docs = padded_definitions(&[mib / 2, mib / 2, 0]);
    assert_eq!(loaded_namespaces(&docs), [0, 2]);
}

#[test]
fn ui_index_in_higher_pack_selects_lower_at_prefixed_document() {
    let path = "@behub/components/label.json";
    let lower = archive(
        1,
        &[(path, br#"{"namespace":"custom","label":{"type":"label"}}"#)],
    );
    let upper = archive(
        2,
        &[(
            json_ui::UI_DEFS_PATH,
            br#"{"ui_defs":["@behub/components/label.json"]}"#,
        )],
    );
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            upper, lower,
        ]));
    let view = resource_pack::LayeredPackView::tracked(stack);
    let pack = super::collect_server_ui(&view).unwrap();
    assert!(pack.ui_layers[0].iter().any(|(name, _)| name == path));
}

#[test]
fn root_splashes_load_without_ui_definitions_and_track_removal() {
    use assets::SPLASH_RESOURCE_PATH;
    use ui_screens::menu_renderers::splashes::select_splash;
    let lower = archive(1, &[(SPLASH_RESOURCE_PATH, br#"{"splashes":["lower"]}"#)]);
    let upper = archive(
        2,
        &[(
            SPLASH_RESOURCE_PATH,
            br#"{"canMerge":true,"splashes":["upper"]}"#,
        )],
    );
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            upper, lower,
        ]));
    let view = resource_pack::LayeredPackView::tracked(stack);
    let pack = super::collect_server_ui(&view).unwrap();
    assert_eq!(select_splash(pack.splashes.iter(), 0), Some("lower"));
    assert_eq!(select_splash(pack.splashes.iter(), 1), Some("upper"));
    assert!(!pack.is_empty());
    let dependencies = [(
        pack_runtime::reload_diff::Subscriber::Ui,
        view.dependencies().unwrap().snapshot(),
    )]
    .into();
    let removed = resource_pack::validate_handoff(protocol::ResourcePackHandoff::default());
    let admission = resource_pack::PackAdmission::Validated(view.shared_stack());
    assert!(
        pack_runtime::reload_diff::Changes::between(&removed, Some((&admission, &dependencies))).ui
    );
    assert!(super::collect_server_ui(&resource_pack::LayeredPackView::new(removed)).is_none());
}

#[test]
fn ui_custom_definition_overrides_across_layers_without_relisting() {
    let path = "custom/inventory.uidx";
    let lower = archive(
        1,
        &[
            (
                "ui/_ui_defs.json",
                br#"{"ui_defs":["custom/inventory.uidx"]}"#,
            ),
            (
                path,
                br#"{"namespace":"custom","inventory":{"type":"panel","size":[10,10]}}"#,
            ),
        ],
    );
    let upper = archive(
        2,
        &[(
            path,
            br#"{"namespace":"custom","inventory":{"size":[20,20]}}"#,
        )],
    );
    let view = resource_pack::LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(vec![upper, lower]),
    ));
    let pack = super::collect_server_ui(&view).unwrap();
    assert!(pack.ui_layers[1].iter().any(|(name, _)| name == path));
    let mut catalog = json_ui::Catalog::default();
    for files in &pack.ui_layers {
        catalog.apply_pack(
            files
                .iter()
                .map(|(name, bytes)| (name.as_str(), bytes.as_slice())),
        );
    }
    assert_eq!(
        catalog.lookup("custom", "inventory").unwrap().props["size"],
        serde_json::json!([20, 20])
    );
}

#[test]
fn ui_reload_tracks_declared_documents_and_external_art() {
    use pack_runtime::reload_diff::{Changes, Subscriber, compile};
    for changed in [
        "custom/inventory.uidx",
        "assets/gui/inventory.png",
        "assets/gui/inventory.json",
    ] {
        let inputs = |value| {
            files_pack(&[
                (
                    "ui/_ui_defs.json",
                    br#"{"ui_defs":["custom/inventory.uidx"]}"#,
                ),
                (
                    "custom/inventory.uidx",
                    if changed == "custom/inventory.uidx" {
                        value
                    } else {
                        b"{}"
                    },
                ),
                (
                    "assets/gui/inventory.png",
                    if changed == "assets/gui/inventory.png" {
                        value
                    } else {
                        b"pixels"
                    },
                ),
                (
                    "assets/gui/inventory.json",
                    if changed == "assets/gui/inventory.json" {
                        value
                    } else {
                        b"{}"
                    },
                ),
            ])
        };
        let before = inputs(b"before");
        let mut dependencies = Default::default();
        compile(
            Subscriber::Ui,
            &before.shared_stack(),
            &mut dependencies,
            super::collect_server_ui,
        );
        let previous = super::PackApplication {
            admission: resource_pack::PackAdmission::Validated(before.shared_stack()),
            dependencies: dependencies.into(),
            ..Default::default()
        };
        assert!(
            Changes::between(
                inputs(b"after").stack(),
                Some((&previous.admission, &previous.dependencies))
            )
            .ui,
            "{changed}"
        );
    }
}

#[test]
fn ui_reload_tracks_new_art_without_reloading_for_unrelated_files() {
    use pack_runtime::reload_diff::{Changes, Subscriber, compile};
    let before = files_pack(&[("assets/gui/inventory.png", b"pixels")]);
    let mut dependencies = Default::default();
    compile(
        Subscriber::Ui,
        &before.shared_stack(),
        &mut dependencies,
        super::collect_server_ui,
    );
    let previous = super::PackApplication {
        admission: resource_pack::PackAdmission::Validated(before.shared_stack()),
        dependencies: dependencies.into(),
        ..Default::default()
    };
    for (added, changed) in [("assets/gui/new.png", true), ("texts/en_US.lang", false)] {
        let after = files_pack(&[("assets/gui/inventory.png", b"pixels"), (added, b"new")]);
        assert_eq!(
            Changes::between(
                after.stack(),
                Some((&previous.admission, &previous.dependencies))
            )
            .ui,
            changed,
            "{added}"
        );
    }
}

// A cancelled session's late preparation must not replace the live session's sounds.
#[test]
fn preparing_packs_leaves_sound_publication_to_bootstrap() {
    let _cache = overlay_cache();
    let _mailbox = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let before = client_audio::audio::server_sounds_generation();
    let sounds = br#"{"sound_definitions":{"custom.beep":{"sounds":["sounds/beep"]}}}"#;
    let application = super::prepare_pack_application(
        protocol::ResourcePackHandoff::from_archives(vec![archive(
            3,
            &[("sounds/sound_definitions.json", sounds)],
        )]),
        &protocol::CustomBlocks::default(),
        &[],
        &[],
        false,
    );
    assert_eq!(client_audio::audio::server_sounds_generation(), before);
    assert!(application.server_sounds.is_some(), "carried to Bootstrap");
}

// A texture set resolves to its sibling color image or a solid color.
#[test]
fn texture_sets_supply_color_layers() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let view = files_pack(&[
        (
            "textures/blocks/a.texture_set.json",
            br#"{"format_version":"1.16.100","minecraft:texture_set":{"color":"a_color"}}"#,
        ),
        ("textures/blocks/a_color.png", &png),
        (
            "textures/blocks/b.texture_set.json",
            br#"{"format_version":"1.16.100","minecraft:texture_set":{"color":[10,20,30,255]}}"#,
        ),
    ]);
    let image = pack_runtime::pack_textures::decode_pack_texture(&view, "textures/blocks/a")
        .expect("sibling");
    assert_eq!(
        (image.width, image.height, image.rgba8[..4].to_vec()),
        (2, 2, vec![1, 2, 3, 255])
    );
    let solid = pack_runtime::pack_textures::decode_pack_texture(&view, "textures/blocks/b")
        .expect("solid");
    assert_eq!(solid.rgba8.to_vec(), vec![10, 20, 30, 255]);
}

// Higher packs override shared keys; keys only a lower pack defines survive.
#[test]
fn language_files_merge_across_the_stack_by_precedence() {
    let _cache = overlay_cache();
    let handoff = protocol::ResourcePackHandoff::from_archives(vec![
        lang_pack(1, b"shared=top\ntop.only=T"),
        lang_pack(2, b"\xef\xbb\xbfshared=bottom\nbottom.only=B"),
    ]);
    let application = super::prepare_pack_application(
        handoff,
        &protocol::CustomBlocks::default(),
        &[],
        &[],
        false,
    );
    let overlay = application.server_lang.expect("merged overlay");
    assert_eq!(overlay.lookup("shared"), Some("top"));
    assert_eq!(overlay.lookup("top.only"), Some("T"));
    assert_eq!(overlay.lookup("bottom.only"), Some("B"));
}

// The same stack and blocks reuse the compiled overlay instead of recompiling.
#[test]
fn overlay_cache_reuses_the_previous_session_compile() {
    let _cache = overlay_cache();
    let blocks = protocol::CustomBlocks {
        blocks: vec![protocol::CustomBlock {
            mining: Default::default(),
            state_physics_complete: false,
            state_physics: Default::default(),
            state_mining: Default::default(),
            player_interact: false,
            sound: None,
            name: "cache:test".into(),
            tags: Default::default(),
            tags_complete: true,
            state_count: 1,
            collides: true,
            collision_boxes: None,
            selection: Default::default(),
            friction: None,
            visual: Default::default(),
        }]
        .into(),
        vanilla_blocks: Default::default(),
        skipped: 0,
    };
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            lang_pack(7, b"a=b"),
        ]));
    let mut compiles = 0;
    let fingerprint = super::stack_fingerprint(&stack);
    let view = resource_pack::LayeredPackView::tracked(stack);
    for _ in 0..2 {
        super::cached_block_overlay(
            &fingerprint,
            &view,
            &blocks,
            false,
            super::overlay_texture_layer_limit(),
            true,
            || {
                compiles += 1;
                None
            },
        );
    }
    assert_eq!(compiles, 1);
    super::cached_block_overlay(
        &fingerprint,
        &view,
        &blocks,
        true,
        super::overlay_texture_layer_limit(),
        true,
        || {
            compiles += 1;
            None
        },
    );
    assert_eq!(compiles, 2);
    super::cached_block_overlay(
        &fingerprint,
        &view,
        &blocks,
        true,
        super::overlay_texture_layer_limit() + 1,
        true,
        || {
            compiles += 1;
            None
        },
    );
    assert_eq!(
        compiles, 3,
        "a different device capacity cannot reuse the old overlay"
    );
}

// Re-applying a pack after another reuses its compiled blocks, identical to a fresh compile.
#[test]
fn reapplied_stack_reuses_blocks_identical_to_a_fresh_compile() {
    use std::sync::Arc;
    let _cache = overlay_cache();
    let keys = assets::material_keys::MaterialKeys::from_entries([(5, "reapply_key")]);
    let blocks = protocol::CustomBlocks::default();
    let limit = super::overlay_texture_layer_limit();
    let stack = |id| {
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            archive(
                id,
                &[
                    (
                        "textures/terrain_texture.json",
                        br#"{"texture_data":{"reapply_key":{"textures":"textures/blocks/reapply"}}}"#,
                    ),
                    ("textures/blocks/reapply.png", &png(16, 16)),
                ],
            ),
        ]))
    };
    let fresh = |stack: &Arc<resource_pack::ValidatedPackStack>| {
        let view = resource_pack::LayeredPackView::tracked(stack.clone());
        super::compile_block_overlay(&view, &blocks, false, Some(&keys), limit, None)
    };
    let mut compiles = 0;
    let mut cached = |stack: &Arc<resource_pack::ValidatedPackStack>| {
        let view = resource_pack::LayeredPackView::tracked(stack.clone());
        super::cached_block_overlay(
            &super::stack_fingerprint(stack),
            &view,
            &blocks,
            false,
            limit,
            true,
            || {
                compiles += 1;
                super::compile_block_overlay(&view, &blocks, false, Some(&keys), limit, None)
                    .map(Arc::new)
            },
        )
    };
    let (first, second) = (stack(41), stack(42));
    let applied = cached(&first).expect("the pack overrides a vanilla key");
    cached(&second);
    let reapplied = cached(&first).expect("the pack overrides a vanilla key");
    assert_eq!(compiles, 2, "switching back does not compile again");
    assert!(Arc::ptr_eq(&applied, &reapplied));
    assert_eq!(
        format!("{:?}", reapplied),
        format!("{:?}", fresh(&first).expect("uncached compile")),
    );
}

#[test]
fn newer_generation_replaces_atomically_and_stale_results_are_ignored() {
    let mut state = ResourcePackAdmissionState::default();
    assert!(state.begin_generation(2));
    assert!(matches!(state.admission(), PackAdmission::None));
    let stack = resource_pack::validate_handoff(protocol::ResourcePackHandoff::default());
    assert!(state.replace_for_generation(2, PackAdmission::Validated(stack)));
    assert!(!state.replace_for_generation(1, PackAdmission::None));
    assert_eq!(state.generation(), 2);
    assert!(matches!(state.admission(), PackAdmission::Validated(_)));
    assert!(state.begin_generation(3));
    assert!(matches!(state.admission(), PackAdmission::None));
    assert!(!state.begin_generation(2));
    state.clear_current();
    assert_eq!(state.generation(), 3);
    assert!(matches!(state.admission(), PackAdmission::None));
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([x as u8, y as u8, (x ^ y) as u8, 255])
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    png.into_inner()
}

/// A stack exercising every subscriber; `id` keeps each copy out of the in-memory caches.
pub(super) fn every_subscriber(id: u128) -> std::sync::Arc<resource_pack::ValidatedPackStack> {
    resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
        every_subscriber_archive(id, b"a=b"),
    ]))
}

/// The archive behind [`every_subscriber`], with `lang` as its language file.
pub(super) fn every_subscriber_archive(id: u128, lang: &[u8]) -> protocol::ResourcePackArchive {
    let (texture, sheet) = (png(1, 1), png(128, 128));
    archive(
        id,
        &[
            ("texts/en_US.lang", lang),
            ("ui/_ui_defs.json", br#"{"ui_defs":["ui/x.json"]}"#),
            ("ui/x.json", br#"{"namespace":"x","c":{"type":"label"}}"#),
            ("sounds/sound_definitions.json", br#"{"sound_definitions":{"x.beep":{"sounds":["sounds/beep"]}}}"#),
            ("textures/item_texture.json", br#"{"texture_data":{"gem":{"textures":"textures/items/gem"}}}"#),
            ("textures/items/gem.png", &texture),
            ("font/glyph_00.png", &sheet),
            ("entity/fixture.json", br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{"identifier":"fixture:actor","geometry":{"default":"geometry.fixture"},"materials":{"default":"entity_alphatest"},"textures":{"default":"textures/entity/fixture"},"render_controllers":["controller.render.fixture"]}}}"#),
            ("models/entity/fixture.json", br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.fixture","texture_width":1,"texture_height":1},"bones":[{"name":"root","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]}]}]}"#),
            ("render_controllers/fixture.json", br#"{"format_version":"1.8.0","render_controllers":{"controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#),
            ("textures/entity/fixture.png", &texture),
        ],
    )
}

/// Creates a fixture supplying inputs to every pack subscriber.
pub(super) fn every_input() -> std::sync::Arc<pack_runtime::PackInputs> {
    std::sync::Arc::new(pack_runtime::PackInputs {
        icons: vec![("x:gem".into(), "gem".into())],
        ..Default::default()
    })
}

/// Everything a subscriber produced, in a deterministic form.
pub(super) fn summary(application: &super::PackApplication) -> String {
    let icons = application.item_icons.as_ref().map(|icons| {
        icons
            .icons
            .iter()
            .map(|icon| (icon.identifier.clone(), icon.metadata, icon.rgba8.clone()))
            .collect::<Vec<_>>()
    });
    let glyphs = application.glyph_sheets.as_ref().map(|glyphs| {
        test_time::eventually("the detached glyph decode", || glyphs.is_ready());
        format!("{glyphs:?}")
    });
    let entities = application
        .entities
        .as_ref()
        .map(|pack| format!("{:?} {:?} {:?}", pack.assets, pack.textures, pack.bindings));
    format!(
        "{:?}\n{:?}\n{icons:?}\n{glyphs:?}\n{entities:?}\n{:?}\n{}",
        application.dependencies,
        application
            .server_lang
            .as_ref()
            .and_then(|lang| lang.lookup("a")),
        application
            .server_ui
            .as_ref()
            .map(|ui| format!("{:?}", ui.ui_layers)),
        application.server_sounds.is_some(),
    )
}

// Subscribers compiled concurrently produce exactly what one thread compiling them in turn does.
#[test]
fn parallel_preparation_matches_a_serial_one() {
    let _cache = overlay_cache();
    let serial = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| super::prepare_validated_application(every_subscriber(21), every_input()));
    let parallel = super::prepare_validated_application(every_subscriber(22), every_input());
    for application in [&serial, &parallel] {
        assert!(application.server_lang.is_some() && application.item_icons.is_some());
        assert!(application.entities.is_some() && application.server_ui.is_some());
    }
    assert_eq!(summary(&serial), summary(&parallel));
}

/// The glyph decode runs beside the join, even when one thread both compiles and waits.
#[test]
fn compiling_returns_while_the_glyph_decode_is_held() {
    let _cache = overlay_cache();
    let stack = every_subscriber(29);
    let held = super::super::glyph_sheets::gate::hold(stack.fingerprint());
    let compile = std::thread::spawn(move || {
        rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap()
            .install(|| super::prepare_validated_application(stack, every_input()))
    });
    test_time::eventually_within(
        std::time::Duration::from_secs(60),
        "the compile to return during the glyph decode",
        || compile.is_finished(),
    );
    let glyphs = compile.join().unwrap().glyph_sheets.expect("glyph sheets");
    assert!(!glyphs.is_ready());
    drop(held);
    test_time::eventually("the released glyph decode", || glyphs.is_ready());
}

// Cancellation that lands while a part compiles stops every later part and yields nothing.
#[test]
fn cancellation_mid_compile_skips_the_remaining_parts() {
    use pack_runtime::reload_diff::Changes;
    let _cache = overlay_cache();
    let polls = std::sync::atomic::AtomicUsize::new(0);
    let cancel_after_first = || polls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) > 0;
    let prepared = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
        .install(|| {
            super::compile_application(
                every_subscriber(23),
                every_input(),
                &Default::default(),
                None,
                Changes::all(),
                &cancel_after_first,
            )
        });
    assert!(prepared.is_none());
    assert!(
        super::compile_application(
            every_subscriber(24),
            every_input(),
            &Default::default(),
            None,
            Changes::all(),
            &|| true
        )
        .is_none()
    );
}

// A later session over the same carrier and compiled blocks shares the extended carrier, so the
// chunk renderer keeps its texture identity instead of rebuilding the atlas.
#[test]
fn the_same_blocks_share_the_extended_carrier_and_its_texture_identity() {
    use std::sync::Arc;
    let base = Arc::new(assets::RuntimeAssets::diagnostic());
    let compiled = || {
        Arc::new(super::CompiledBlockOverlay {
            overlay: Default::default(),
            gaps: Default::default(),
            vanilla_carried: Vec::new(),
        })
    };
    let overlay = compiled();
    let first_id = base.visual_count() as u32;
    let carrier = super::OverlaidCarrier::new();
    let first = carrier.extend(&base, first_id, &overlay).unwrap();
    assert!(!Arc::ptr_eq(&first, &base));
    let mut textures = render_scene::ChunkTextureAssets::with_revision(Arc::clone(&base), 0);
    super::install_chunk_textures(&mut textures, &first);
    let identity = textures.identity();
    let again = carrier.extend(&base, first_id, &overlay).unwrap();
    super::install_chunk_textures(&mut textures, &again);
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(textures.identity(), identity);
    assert!(
        !Arc::ptr_eq(
            &carrier.extend(&base, first_id, &compiled()).unwrap(),
            &first
        ),
        "recompiled blocks extend afresh"
    );
    let released = Arc::downgrade(&first);
    drop((first, again, textures));
    assert!(
        released.upgrade().is_none(),
        "the carrier pins no extension"
    );
}

#[test]
fn block_entity_art_reads_texture_sets_and_tracks_missing_overrides() {
    let name = "textures/entity/chest/normal";
    let placement = assets::BlockEntityPlacement {
        name: name.into(),
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let bytes =
        assets::encode_block_entity_catalog(b"{}", 1, 1, &[10, 20, 30, 255], &[placement]).unwrap();
    let base = assets::RuntimeBlockEntityAssets::decode(&bytes).unwrap();
    let view = files_pack(&[(
        "textures/entity/chest/normal.texture_set.json",
        br#"{"format_version":"1.16.100","minecraft:texture_set":{"color":[200,100,50,255]}}"#,
    )]);
    let view = resource_pack::LayeredPackView::tracked(view.shared_stack());
    let changed = super::super::block_entity_art::prepare_over(
        &view,
        &base,
        &render_model::BlockEntityArtworkPreparer::default(),
    )
    .unwrap();
    assert_eq!(changed.atlas().texel(name, 0, 0), Some([200, 100, 50, 255]));
    let inputs = view.dependencies().unwrap().snapshot();
    assert!(inputs.iter().any(|input| matches!(input,
        resource_pack::PackDependency::File { path, .. }
            if path == "textures/entity/chest/normal.texture_set.json"
    )));
    let empty = files_pack(&[]);
    let restored = super::super::block_entity_art::prepare_over(
        &empty,
        &base,
        &render_model::BlockEntityArtworkPreparer::default(),
    )
    .unwrap();
    assert_eq!(restored.atlas().texel(name, 0, 0), Some([10, 20, 30, 255]));
}

/// Exercises production subscriber output types through a fresh persistent cache.
#[path = "tests/disk.rs"]
mod disk;

// Leaving a server must release its compiled blocks: the cache reuses an overlay only while a
// session or kept stack still owns it.
#[test]
fn the_overlay_cache_does_not_keep_compiled_blocks_alive() {
    use std::sync::Arc;
    let _cache = overlay_cache();
    let keys = assets::material_keys::MaterialKeys::from_entries([(5, "release_key")]);
    let blocks = protocol::CustomBlocks::default();
    let limit = super::overlay_texture_layer_limit();
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
        archive(
            43,
            &[
                (
                    "textures/terrain_texture.json",
                    br#"{"texture_data":{"release_key":{"textures":"textures/blocks/release"}}}"#,
                ),
                ("textures/blocks/release.png", &png(16, 16)),
            ],
        ),
    ]));
    let view = resource_pack::LayeredPackView::tracked(stack.clone());
    let applied = super::cached_block_overlay(
        &super::stack_fingerprint(&stack),
        &view,
        &blocks,
        false,
        limit,
        true,
        || {
            super::compile_block_overlay(&view, &blocks, false, Some(&keys), limit, None)
                .map(Arc::new)
        },
    )
    .expect("the pack overrides a vanilla key");
    let released = Arc::downgrade(&applied);
    drop(applied);
    assert!(released.upgrade().is_none());
}

#[test]
fn collect_server_ui_loads_mixed_case_ui_normalized_uidx_and_gui_sheet() {
    let view = files_pack(&[
        (
            "UI/_ui_defs.json",
            br#"{"ui_defs":["./custom\\pvp.uidx","ui/hud_screen.json"]}"#,
        ),
        (
            "UI/hud_screen.json",
            br#"{"namespace":"hud","hotbar_panel@pvp.bar":{}}"#,
        ),
        (
            "custom/pvp.uidx",
            br#"{"namespace":"pvp","bar":{"type":"panel","size":[182,22]}}"#,
        ),
        ("textures/gui/gui.png", b"png-placeholder"),
    ]);
    let pack = super::collect_server_ui(&view).expect("server ui pack collected");
    assert_eq!(pack.ui_layers.len(), 1);
    assert_eq!(
        pack.ui_layers[0]
            .iter()
            .filter(|(path, _)| path.eq_ignore_ascii_case("ui/hud_screen.json"))
            .count(),
        1,
        "declared and stored paths differing only by case must be read and retained once"
    );
    let mut catalog = json_ui::Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/hud_screen.json"]}"#.as_slice(),
        ),
        (
            "ui/hud_screen.json",
            br#"{"namespace":"hud","hotbar_panel":{"type":"panel"}}"#.as_slice(),
        ),
    ])
    .unwrap();
    for layer in &pack.ui_layers {
        catalog.apply_pack(
            layer
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        );
    }
    assert_eq!(
        catalog
            .lookup("hud", "hotbar_panel")
            .unwrap()
            .base
            .as_deref(),
        Some("pvp.bar")
    );
    assert_eq!(
        catalog.lookup("pvp", "bar").unwrap().props["size"],
        serde_json::json!([182, 22])
    );
    assert!(
        pack.view
            .as_ref()
            .unwrap()
            .read("textures/gui/gui.png")
            .is_some()
    );
}

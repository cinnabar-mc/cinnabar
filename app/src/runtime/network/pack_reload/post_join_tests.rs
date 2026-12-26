use super::*;
use pack_runtime::reload_diff::{Changes, Subscriber};

#[test]
fn first_reload_skips_unused_file_reads() {
    use resource_pack::test_support::file_read_count;
    for enable_globals in [false, true] {
        let server = super::super::pack_reload_tests::stack(&[(
            "extras/unused.bin",
            b"unconsumed server payload",
        )]);
        let globals = super::super::pack_reload_tests::player_stack(&[(
            "extras/unused.bin",
            b"unconsumed global payload",
        )]);
        let joined = resource_packs::prepare_validated_application(server.clone(), Arc::default());
        assert_eq!(
            file_read_count(&server.packs()[0], "extras/unused.bin"),
            Some(0)
        );
        let mut reload = PackReload::default();
        if enable_globals {
            reload.request_globals(globals.clone());
        }
        reload.begin_session(1, &joined);
        reload.start(
            Arc::new(assets::RuntimeAssets::diagnostic()),
            None,
            Some(EnvironmentBase::new(
                Default::default(),
                None,
                Default::default(),
            )),
            None,
            None,
        );
        let prepared = reload.finish_compile();
        for source in [&server, &globals] {
            assert_eq!(
                file_read_count(&source.packs()[0], "extras/unused.bin"),
                Some(0)
            );
        }
        for subscriber in [Subscriber::Atmosphere, Subscriber::Particles] {
            assert!(prepared.application.dependencies.contains_key(&subscriber));
        }
    }
}

#[test]
fn global_packs_only_recompile_subscribers_with_changed_reads() {
    let server = super::super::pack_reload_tests::stack(&[("texts/en_US.lang", b"server=value")]);
    let joined = resource_packs::prepare_validated_application(server, Arc::default());
    let globals = super::super::pack_reload_tests::player_stack(&[
        ("texts/en_US.lang", b"global=value"),
        ("extras/global.txt", b"global-only"),
    ]);
    let mut reload = PackReload::default();
    reload.request_globals(globals.clone());
    reload.begin_session(1, &joined);
    let composed = ValidatedPackStack::compose(&globals, &reload.scope.server()).unwrap();
    let changes = Changes::between(
        &composed,
        reload
            .previous
            .as_ref()
            .map(|old| (&old.admission, old.dependencies.as_ref())),
    );
    let recompiled: Vec<_> = [
        (Subscriber::Blocks, changes.blocks),
        (Subscriber::BlockEntityArt, changes.block_entity_art),
        (Subscriber::Icons, changes.icons),
        (Subscriber::Glyphs, changes.glyphs),
        (Subscriber::Entities, changes.entities),
        (Subscriber::Ui, changes.ui),
        (Subscriber::Sounds, changes.sounds),
        (Subscriber::Language, changes.language),
        (Subscriber::AimAssist, changes.aim_assist),
    ]
    .into_iter()
    .filter_map(|(subscriber, changed)| changed.then_some(subscriber))
    .collect();
    assert_eq!(recompiled, [Subscriber::Language]);
    let composed = Arc::new(composed);
    let reused = resource_packs::prepare_diffed_application(
        reload.kept,
        composed.clone(),
        joined.inputs.clone(),
        &reload.entity_context,
        reload.previous.as_ref().map(|old| (old, changes)),
    );
    let fresh = resource_packs::prepare_validated_application(composed, joined.inputs.clone());
    for key in ["server", "global"] {
        assert_eq!(
            reused
                .server_lang
                .as_ref()
                .and_then(|lang| lang.lookup(key)),
            fresh.server_lang.as_ref().and_then(|lang| lang.lookup(key))
        );
    }
    assert_eq!(reused.terrain_identity, fresh.terrain_identity);
    assert_eq!(reused.dependencies, fresh.dependencies);
}

#[test]
fn waveform_dependencies_ignore_png_changes_and_track_mixed_case_audio() {
    use super::super::pack_reload_tests::stack;
    use pack_runtime::reload_diff::{Dependencies, compile};

    let original = stack(&[("tone.WaV", b"audio"), ("textures/a.png", b"image")]);
    let mut inputs = Dependencies::new();
    let sounds = compile(
        Subscriber::Sounds,
        &original,
        &mut inputs,
        client_audio::audio::ServerSoundPack::from_view,
    );
    assert!(sounds.is_some());
    let previous = PackAdmission::Validated(original);
    let changed = |files: &[(&str, &[u8])]| {
        Changes::between(&stack(files), Some((&previous, &inputs))).sounds
    };
    assert!(!changed(&[
        ("tone.WaV", b"audio"),
        ("tone.WaV.png", b"other")
    ]));
    assert!(changed(&[("tone.WaV", b"replacement")]));
    assert!(changed(&[]));
    for path in ["new.fSb", "new.oGg", "new.WaV"] {
        assert!(changed(&[("tone.WaV", b"audio"), (path, b"new")]), "{path}");
    }
}

#[test]
fn first_reload_still_prepares_biomes_and_environment() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(
        assets::TINT_MAP_SIZE,
        assets::TINT_MAP_SIZE,
        image::Rgb([12, 34, 56]),
    )
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let path = format!(
        "textures/colormap/{}.png",
        assets::TintMapId::Grass.source_name()
    );
    let stack = super::super::pack_reload_tests::stack(&[(&path, png.get_ref())]);
    let joined = resource_packs::prepare_validated_application(stack, Arc::default());
    let diagnostic = assets::RuntimeAssets::diagnostic();
    let carrier = assets::CompiledAssets {
        visuals: vec![assets::BlockVisual::diagnostic(
            assets::BlockFlags::empty(),
            assets::ContributorRole::Primary,
        )]
        .into(),
        light_properties: vec![assets::LightProperties::OPAQUE_DARK].into(),
        hashed: Box::new([]),
        materials: diagnostic.materials().into(),
        model_templates: Box::new([]),
        model_quads: Box::new([]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: vec![diagnostic.texture_pages()[0].clone(); 2].into(),
        biomes: diagnostic.biome_assets().clone(),
        provenance: assets::BlobProvenance {
            source_manifest_sha256: [1; 32],
            block_registry_sha256: [2; 32],
            light_registry_sha256: [3; 32],
            biome_registry_sha256: [4; 32],
        },
    };
    let base =
        Arc::new(assets::RuntimeAssets::decode(&assets::encode_blob(&carrier).unwrap()).unwrap());
    let mut reload = PackReload {
        previous_assets: Some(base.clone()),
        ..Default::default()
    };
    reload.begin_session(1, &joined);
    assert!(
        reload.previous_assets.is_none(),
        "a menu carrier cannot stand in for the join"
    );
    reload.start(
        base,
        None,
        Some(EnvironmentBase::new(
            Default::default(),
            None,
            Default::default(),
        )),
        None,
        None,
    );
    let prepared = reload.finish_compile();
    assert_eq!(
        &prepared.assets.biome_assets().tint_maps_rgb8[..3],
        &[12, 34, 56]
    );
    for subscriber in [Subscriber::Atmosphere, Subscriber::Particles] {
        assert!(prepared.application.dependencies.contains_key(&subscriber));
    }
    assert!(prepared.application.dependencies[&Subscriber::Blocks].iter().any(|dependency| {
        matches!(dependency, resource_pack::PackDependency::File { path: read, .. } if read == &path)
    }));
}

#[test]
fn graphics_mode_reload_preserves_biome_colors_and_dependencies() {
    let diagnostic = assets::RuntimeAssets::diagnostic();
    let biomes = assets::CompiledBiomeAssets {
        rules: vec![assets::BiomeRule {
            id: 0,
            name: "test:biome".into(),
            flags: 0,
            grass: assets::TintSource::map(assets::TintMapId::Grass),
            foliage: assets::TintSource::map(assets::TintMapId::Foliage),
            dry_foliage: assets::TintSource::map(assets::TintMapId::DryFoliage),
            water: assets::TintSource::direct(0xffffff),
            temperature_bits: 0.5_f32.to_bits(),
            downfall_bits: 0.5_f32.to_bits(),
        }]
        .into(),
        ..diagnostic.biome_assets().clone()
    };
    let base = Arc::new(
        diagnostic
            .with_block_overlay(
                diagnostic.visual_count() as u32,
                &assets::BlockOverlay {
                    biomes: Some(biomes),
                    ..Default::default()
                },
            )
            .unwrap(),
    );
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(
        assets::TINT_MAP_SIZE,
        assets::TINT_MAP_SIZE,
        image::Rgb([12, 34, 56]),
    )
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let path = format!(
        "textures/colormap/{}.png",
        assets::TintMapId::Grass.source_name()
    );
    let biome = serde_json::to_vec(&serde_json::json!({"minecraft:client_biome": {
        "description": {"identifier": base.biome_assets().rules[0].name.as_ref()},
        "components": {"minecraft:water_appearance": {"surface_color": "#123456"}}
    }}))
    .unwrap();
    let stack = super::super::pack_reload_tests::stack(&[
        (&path, png.get_ref()),
        ("biomes/test.json", &biome),
    ]);
    let joined = resource_packs::prepare_validated_application(stack, Arc::default());
    let mut reload = PackReload::default();
    reload.begin_session(1, &joined);
    let first = prepare_reload(&mut reload, &base, None);
    assert_eq!(
        &first.assets.biome_assets().tint_maps_rgb8[..3],
        &[12, 34, 56]
    );
    assert_eq!(
        first.assets.biome_assets().rules[0].water,
        assets::TintSource::direct(0x123456)
    );

    for graphics_changed in [false, true] {
        let mut previous = first.application.clone();
        if graphics_changed {
            previous.fancy_graphics = !previous.fancy_graphics;
        }
        reload.previous = Some(previous);
        reload.previous_assets = Some(first.assets.clone());
        reload.request_globals(super::super::pack_reload_tests::player_stack(&[(
            "texts/en_US.lang",
            b"global=value",
        )]));
        let composed =
            ValidatedPackStack::compose(&reload.globals.stack, &reload.scope.server()).unwrap();
        let changes = Changes::between(
            &composed,
            Some((
                &first.application.admission,
                first.application.dependencies.as_ref(),
            )),
        );
        assert!(changes.language);
        assert!(!changes.blocks, "the reload changes only language inputs");

        let next = prepare_reload(&mut reload, &base, None);
        assert_eq!(next.assets.biome_assets(), first.assets.biome_assets());
        assert_eq!(
            next.application.dependencies[&Subscriber::Blocks],
            first.application.dependencies[&Subscriber::Blocks]
        );
        assert_eq!(
            next.application.terrain_identity,
            first.application.terrain_identity
        );
        assert_eq!(
            next.application
                .server_lang
                .as_ref()
                .unwrap()
                .lookup("global"),
            Some("value")
        );
        if !graphics_changed {
            assert!(Arc::ptr_eq(&next.assets, &first.assets));
        }
    }
}

/// Runs one reload worker to completion without publishing its result to a frame.
fn prepare_reload(
    reload: &mut PackReload,
    base: &Arc<assets::RuntimeAssets>,
    catalog: Option<&Arc<json_ui::Catalog>>,
) -> Prepared {
    reload.start(base.clone(), catalog.cloned(), None, None, None);
    reload.finish_compile()
}

/// Reloads resolve entities against the carriers installed on this owner.
#[test]
fn a_reload_compiles_entities_against_its_installed_context() {
    let path = "textures/items/fixture_armor";
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([40, 50, 60, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let mut reload = PackReload::default();
    reload.set_entity_context(CompileContext {
        base_equipment: Some(Arc::new(
            assets::RuntimeEquipmentCatalog::from_parts(
                [1; 32],
                Vec::new(),
                vec![assets::EquipmentTexture {
                    identifier: path.into(),
                    width: 1,
                    height: 1,
                    rgba8: Arc::from([10, 20, 30, 255]),
                }],
            )
            .unwrap(),
        )),
        ..Default::default()
    });
    let file = format!("{path}.png");
    reload.request_globals(super::super::pack_reload_tests::player_stack(&[(
        file.as_str(),
        png.get_ref().as_slice(),
    )]));
    let base = Arc::new(assets::RuntimeAssets::diagnostic());
    let application = prepare_reload(&mut reload, &base, None).application;
    let entities = application.entities.expect("the raster forms a layer");
    let texture = entities
        .equipment
        .as_ref()
        .and_then(|catalog| catalog.texture(path))
        .expect("the installed equipment names the overridden path");
    assert_eq!(&texture.rgba8[..4], &[40, 50, 60, 255]);
}

/// Frame publication keeps dependency evidence shared instead of cloning every recorded read.
#[test]
fn pack_application_clones_do_no_dependency_sized_work() {
    for count in [16, 16_384] {
        let reads = (0..count)
            .map(|index| resource_pack::PackDependency::File {
                path: format!("textures/fixture/{index}.png"),
                limit: 64,
            })
            .collect();
        let application = PackApplication {
            dependencies: pack_runtime::reload_diff::Dependencies::from([(
                Subscriber::Icons,
                reads,
            )])
            .into(),
            ..Default::default()
        };
        let (copy, allocations) = test_alloc::measure(|| application.clone());
        assert_eq!(copy.dependencies, application.dependencies);
        assert!(
            allocations.calls <= 32 && allocations.bytes <= 16 * 1024,
            "frame copied {count} dependency records: {allocations:?}"
        );
    }
}

/// A join already shows the player's packs, so its reload has no UI to swap under titles the
/// server sent in between.
#[test]
fn joining_compiles_the_players_packs_below_the_servers() {
    use client_packs::resource_packs::join::{JoinBases, prepare_join};
    use server_experience::policy::MARKER_PATH;

    let _cache = client_packs::test_support::overlay_cache();
    let catalog = Arc::new(
        json_ui::Catalog::from_files([
            ("ui/_global_variables.json", b"{}".as_slice()),
            ("ui/_ui_defs.json", br#"{"ui_defs":[]}"#.as_slice()),
        ])
        .unwrap(),
    );
    let globals = super::super::pack_reload_tests::player_stack(&[
        ("texts/en_US.lang", b"shared=player\nplayer=kept"),
        ("textures/ui/player.png", b"player art"),
        (MARKER_PATH, b"player marker"),
    ]);
    let server = super::super::pack_reload_tests::stack(&[
        ("texts/en_US.lang", b"shared=server"),
        ("ui/hud_screen.json", br#"{"namespace":"hud"}"#),
        (MARKER_PATH, b"server marker"),
    ]);
    for has_server_packs in [true, false] {
        let archives = server.packs().iter().filter(|_| has_server_packs);
        let handoff = protocol::ResourcePackHandoff::from_archives(
            archives
                .map(|pack| {
                    protocol::ResourcePackArchive::unencrypted(
                        pack.pack_id(),
                        "1.0.0".into(),
                        String::new(),
                        pack.archive_bytes().to_vec(),
                    )
                })
                .collect(),
        );
        let game_data = protocol::GameData::default();
        let joined = prepare_join(
            &pack_runtime::prepare_session_packs(handoff, &game_data, u64::MAX),
            &game_data,
            &CompileContext::default(),
            &|| false,
            JoinBases {
                ui_catalog: Some(&catalog),
                globals: Some(&globals),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        let lang = joined.server_lang.as_ref().expect("the player's text");
        assert_eq!(lang.lookup("player"), Some("kept"));
        assert_eq!(
            lang.lookup("shared"),
            Some(if has_server_packs { "server" } else { "player" })
        );
        assert_eq!(
            joined.extension_marker.as_deref(),
            has_server_packs.then_some(b"server marker".as_slice()),
            "only the server's packs may offer an experience"
        );

        let mut reload = PackReload::default();
        reload.request_globals(globals.clone());
        reload.begin_session(1, &joined);
        assert_eq!(
            reload.scope.server().packs().len(),
            usize::from(has_server_packs)
        );
        let base = Arc::new(assets::RuntimeAssets::diagnostic());
        let reloaded = prepare_reload(&mut reload, &base, Some(&catalog)).application;
        assert!(Arc::ptr_eq(
            joined.server_ui.as_ref().unwrap(),
            reloaded.server_ui.as_ref().unwrap()
        ));
        assert!(Arc::ptr_eq(
            joined.server_lang.as_ref().unwrap(),
            reloaded.server_lang.as_ref().unwrap()
        ));
    }
}

/// The player's working packs never stand in for a required server pack that failed.
#[test]
fn the_players_packs_do_not_satisfy_a_required_server_pack() {
    use client_packs::resource_packs::join::{JoinBases, prepare_join};

    let globals =
        super::super::pack_reload_tests::stack(&[("texts/en_US.lang", b"player=kept".as_slice())]);
    let broken = protocol::ResourcePackArchive::unencrypted(
        globals.packs()[0].pack_id(),
        "1.0.0".into(),
        String::new(),
        vec![0; 32],
    );
    let handoff = protocol::ResourcePackHandoff::from_archives(vec![broken]).with_required(true);
    let game_data = protocol::GameData::default();
    let joined = prepare_join(
        &pack_runtime::prepare_session_packs(handoff, &game_data, u64::MAX),
        &game_data,
        &CompileContext::default(),
        &|| false,
        JoinBases {
            globals: Some(&globals),
            ..Default::default()
        },
    )
    .expect("an uncancelled join completes");
    assert!(joined.is_err());
}

const LANG: &str = "texts/en_US.lang";

/// Hands `stack`'s archives over again, as a server or the pack folder would.
fn handoff(stack: &ValidatedPackStack) -> protocol::ResourcePackHandoff {
    let archives = stack.packs().iter().map(|pack| {
        protocol::ResourcePackArchive::unencrypted(
            pack.pack_id(),
            "1.0.0".into(),
            String::new(),
            pack.archive_bytes().to_vec(),
        )
    });
    protocol::ResourcePackHandoff::from_archives(archives.collect())
}

/// Runs the preparation a session worker does for one join.
fn run_join(
    handoff: protocol::ResourcePackHandoff,
    globals: Option<Arc<ValidatedPackStack>>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<Result<PackApplication, String>> {
    let joined = crate::runtime::network::session::Preparation {
        registry_base: client_packs::test_support::registry_base(),
        session_generation: Default::default(),
        actor_artwork: None,
        ui_catalog: None,
        globals: globals.map(JoinLayers::new),
        entity_context: CompileContext::default(),
        physical_memory_bytes: u64::MAX,
    }
    .run(handoff, &protocol::GameData::default(), cancelled)?;
    Some(joined.map(|session| session.packs))
}

/// How many times [`LANG`] was inflated from the stack's first pack.
fn lang_reads(stack: &ValidatedPackStack) -> usize {
    resource_pack::test_support::file_read_count(&stack.packs()[0], LANG).unwrap()
}

/// Asserts that `work` read [`LANG`] but left no copy in memory, and that it still reads alike.
fn assert_lang_freed(stack: &ValidatedPackStack, contents: &[u8], work: &str) {
    let compiled = lang_reads(stack);
    assert!(compiled > 0, "the {work} compiles the file");
    assert_eq!(
        stack.packs()[0].read_file(LANG).unwrap().as_deref(),
        Some(contents),
        "a later read inflates the file again"
    );
    assert_eq!(
        lang_reads(stack),
        compiled + 1,
        "the {work} left the file in memory"
    );
}

/// Nothing keeps the packs' inflated files once a join or reload has compiled them, and a later
/// read still gets the same bytes.
#[test]
fn joins_and_reloads_free_the_pack_files_they_read() {
    let _cache = client_packs::test_support::overlay_cache();
    let globals = super::super::pack_reload_tests::player_stack(&[(LANG, b"player=kept")]);
    let server = super::super::pack_reload_tests::stack(&[(LANG, b"server=kept")]);
    let joined = run_join(handoff(&server), Some(globals.clone()), &|| false)
        .expect("an uncancelled join completes")
        .expect("optional packs never refuse the join");
    let server = joined.server.stack().expect("the server's packs");
    let assert_freed = |work: &str| {
        assert_lang_freed(&globals, b"player=kept", work);
        assert_lang_freed(server, b"server=kept", work);
    };
    assert_freed("join");

    let mut reload = PackReload::default();
    reload.request_globals(globals.clone());
    reload.begin_session(1, &joined);
    let base = Arc::new(assets::RuntimeAssets::diagnostic());
    prepare_reload(&mut reload, &base, None);
    assert_freed("reload");
}

/// The join reads the server's marker from its own pack even where the player's copy replaces it.
#[test]
fn a_join_frees_the_server_pack_an_installed_copy_replaces() {
    use server_experience::policy::MARKER_PATH;

    let _cache = client_packs::test_support::overlay_cache();
    let copy = super::super::pack_reload_tests::stack(&[(LANG, b"player=kept")]);
    let server = super::super::pack_reload_tests::stack(&[(MARKER_PATH, b"server marker")]);
    let joined = run_join(handoff(&server), Some(copy), &|| false)
        .expect("an uncancelled join completes")
        .expect("optional packs never refuse the join");
    let pack = &joined.server.stack().expect("the server's packs").packs()[0];
    let reads = || resource_pack::test_support::file_read_count(pack, MARKER_PATH).unwrap();
    let joining = reads();
    assert!(joining > 0, "the join reads the server's marker");
    assert_eq!(
        pack.read_file(MARKER_PATH).unwrap().as_deref(),
        Some(b"server marker".as_slice())
    );
    assert_eq!(reads(), joining + 1, "the join left the marker in memory");
}

/// In the menu, a reload of the packs the last session kept compiles the kept archives.
#[test]
fn a_menu_reload_frees_the_kept_pack_files_it_read() {
    let packs = super::super::pack_reload_tests::stack(&[(LANG, b"player=kept")]);
    let kept: &'static _ = Box::leak(Box::new(resource_packs::reuse::CompiledStacks::from(
        packs.clone(),
    )));
    kept.keep_for_rejoin();
    let mut reload = PackReload::with_kept_stacks(kept);
    reload.request_globals(resource_pack::validate_handoff(handoff(&packs)));
    let base = Arc::new(assets::RuntimeAssets::diagnostic());
    prepare_reload(&mut reload, &base, None);
    assert_lang_freed(&packs, b"player=kept", "reload");
}

/// A rejoin compiles the kept archives, so they must not hold its files when it is refused or
/// cancelled either.
#[test]
fn abandoned_rejoins_free_the_kept_pack_files_they_read() {
    let _cache = client_packs::test_support::overlay_cache();
    let server = super::super::pack_reload_tests::stack(&[(LANG, b"server=kept")]);
    let with_broken_pack = || {
        let mut archives = handoff(&server).into_archives();
        archives.push(protocol::ResourcePackArchive::unencrypted(
            "00000000-0000-0000-0000-00000000000b".parse().unwrap(),
            "1.0.0".into(),
            String::new(),
            vec![0; 32],
        ));
        protocol::ResourcePackHandoff::from_archives(archives)
    };
    for cancel in [false, true] {
        let joined = run_join(with_broken_pack(), None, &|| false)
            .expect("an uncancelled join completes")
            .expect("optional packs never refuse the join");
        let kept = joined.server.stack().expect("the server's packs");
        resource_packs::compiled_stacks().keep_for_rejoin();
        let before = lang_reads(kept);
        let rejoined = run_join(with_broken_pack().with_required(!cancel), None, &|| {
            cancel && lang_reads(kept) > before
        });
        assert_eq!(rejoined.is_none(), cancel);
        assert!(rejoined.is_none_or(|joined| joined.is_err()));
        assert!(lang_reads(kept) > before, "the rejoin reads the kept packs");
        assert_lang_freed(kept, b"server=kept", "rejoin");
    }
}

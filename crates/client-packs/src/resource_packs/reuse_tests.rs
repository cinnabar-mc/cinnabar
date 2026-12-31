use std::sync::Arc;

use protocol::{ResourcePackArchive, ResourcePackHandoff};
use resource_pack::{PackAdmission, ValidatedPackStack};

use super::{CompileEnvironment, CompiledStacks, compile_reusing};
use crate::{
    resource_packs::{
        PackApplication,
        join::{JoinBases, prepare_join_with},
        tests::{every_input, files_pack, summary},
    },
    test_support::{every_subscriber_archive, overlay_cache},
};
use pack_runtime::{PackInputs, entity_pack::CompileContext};

/// A copy of `archive`, as a later join receives its own bytes for the same pack.
fn copy(archive: &ResourcePackArchive) -> ResourcePackArchive {
    ResourcePackArchive::unencrypted(
        archive.pack_id,
        archive.version.clone(),
        archive.sub_pack_name.clone(),
        archive.archive.clone(),
    )
}

/// A fresh admission of a copy of `archive`.
fn admitted(archive: &ResourcePackArchive) -> Arc<ValidatedPackStack> {
    resource_pack::validate_handoff(ResourcePackHandoff::from_archives(vec![copy(archive)]))
}

/// An otherwise empty StartGame.
fn game_data() -> protocol::GameData {
    protocol::GameData::default()
}

/// A join's pack facts for a copy of `archive` under `game_data`.
fn preparation(
    archive: &ResourcePackArchive,
    game_data: &protocol::GameData,
) -> pack_runtime::PackPreparation {
    pack_runtime::prepare_session_packs(
        ResourcePackHandoff::from_archives(vec![copy(archive)]),
        game_data,
        u64::MAX,
    )
}

/// A join's preparation of `archive` under an otherwise empty StartGame.
fn join(kept: &CompiledStacks, archive: &ResourcePackArchive) -> PackApplication {
    join_over(kept, archive, JoinBases::default())
}

/// [`join`] over `bases`.
fn join_over(
    kept: &CompiledStacks,
    archive: &ResourcePackArchive,
    bases: JoinBases<'_>,
) -> PackApplication {
    let game_data = game_data();
    prepare_join_with(
        kept,
        &preparation(archive, &game_data),
        &game_data,
        &CompileContext::default(),
        &|| false,
        bases,
    )
    .expect("an uncancelled join completes")
    .expect("optional packs never refuse the join")
}

/// Returns the validated archives retained by this compiled fixture.
fn stack(application: &PackApplication) -> &Arc<ValidatedPackStack> {
    match &application.admission {
        PackAdmission::Validated(stack) => stack,
        PackAdmission::None => panic!("the fixture admits a stack"),
    }
}

/// Whether both hold the very same compiled output.
fn same<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    matches!((left, right), (Some(left), Some(right)) if Arc::ptr_eq(left, right))
}

/// Both hold the same allocation, or neither holds one.
fn same_or_absent<T>(left: &Option<Arc<T>>, right: &Option<Arc<T>>) -> bool {
    left.is_none() && right.is_none() || same(left, right)
}

/// The subscriber outputs reading only the stack that `right` compiled again rather than
/// sharing with `left`. Outputs neither compiled, such as uninstalled carrier artwork, count as
/// shared.
fn recompiled(left: &PackApplication, right: &PackApplication) -> Vec<&'static str> {
    [
        ("language", same(&left.server_lang, &right.server_lang)),
        ("glyphs", same(&left.glyph_sheets, &right.glyph_sheets)),
        ("ui", same(&left.server_ui, &right.server_ui)),
        ("sounds", same(&left.server_sounds, &right.server_sounds)),
        ("entities", same(&left.entities, &right.entities)),
        (
            "artwork",
            same_or_absent(&left.entity_artwork, &right.entity_artwork),
        ),
        (
            "block entity art",
            same_or_absent(&left.block_entity_art, &right.block_entity_art),
        ),
        (
            "aim assist",
            left.aim_assist_textures
                .iter()
                .zip(&right.aim_assist_textures)
                .all(|(left, right)| same_or_absent(left, right)),
        ),
    ]
    .into_iter()
    .filter_map(|(output, shared)| (!shared).then_some(output))
    .collect()
}

/// Asserts that every subscriber output reading only the stack is the very same allocation in
/// both. The fixture compiles each of them except carrier artwork, which tests do not install.
fn assert_shares_stack_outputs(left: &PackApplication, right: &PackApplication) {
    let unshared = recompiled(left, right);
    assert!(unshared.is_empty(), "compiled again: {unshared:?}");
}

/// Hashes compiled payloads without read ledgers or empty UI source layers.
fn payload_fingerprint(application: &PackApplication) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut payload = application.clone();
    payload.dependencies = Arc::default();
    if let Some(ui) = &mut payload.server_ui {
        Arc::make_mut(ui)
            .ui_layers
            .retain(|layer| !layer.is_empty());
    }
    Sha256::digest(summary(&payload).as_bytes()).into()
}

// A transfer to a server offering the same packs reuses everything the last join compiled, so
// downstream atlases see the same outputs and one copy of the archives stays alive.
#[test]
fn a_join_with_the_same_packs_reuses_the_previous_compile() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(41, b"a=b");
    let first = join(&kept, &archive);
    let second = join(&kept, &archive);
    assert_shares_stack_outputs(&first, &second);
    assert!(Arc::ptr_eq(stack(&first), stack(&second)));
    assert_eq!(summary(&first), summary(&second));
    assert_server_reads_kept_archives(&second);
    let PackAdmission::Validated(server) = &second.server else {
        panic!("the fixture admits server packs");
    };
    assert!(
        Arc::ptr_eq(server, stack(&second)),
        "without player packs the server stack is shared"
    );
}

#[test]
fn packless_rejoin_recompiles_custom_blocks_without_admitting_server_packs() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let globals = resource_pack::validate_handoff(Default::default());
    for count in [1, 2] {
        let data = protocol::GameData {
            custom_blocks: protocol::CustomBlocks::from_definitions(
                ["test:first", "test:second"][..count]
                    .iter()
                    .map(|&name| (name, [10, 0, 0].as_slice())),
            ),
            ..Default::default()
        };
        let prepared = pack_runtime::prepare_session_packs(Default::default(), &data, u64::MAX);
        let packs = prepare_join_with(
            &kept,
            &prepared,
            &data,
            &CompileContext::default(),
            &|| false,
            JoinBases {
                globals: Some(&globals),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
        assert!(matches!(packs.server, PackAdmission::None));
        assert_eq!(packs.block_overlay.unwrap().overlay.visuals.len(), count);
        assert!(
            packs
                .dependencies
                .contains_key(&pack_runtime::reload_diff::Subscriber::Icons)
        );
    }
}

/// Reusing compiled archives must never reuse the previous server's negotiation.
#[test]
fn reused_archives_take_the_current_joins_pack_metadata() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(41, b"a=b");
    let data = protocol::GameData {
        pack_metadata: Some(Arc::new(bridge::PackMetadata {
            has_scripts: true,
            experiments_previously_toggled: true,
            ..Default::default()
        })),
        ..Default::default()
    };
    let first = prepare_join_with(
        &kept,
        &preparation(&archive, &data),
        &data,
        &CompileContext::default(),
        &|| false,
        JoinBases::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(first.inputs.pack_metadata, data.pack_metadata);
    let second = join(&kept, &archive);
    assert!(Arc::ptr_eq(stack(&first), stack(&second)));
    assert!(second.inputs.pack_metadata.is_none());
}

/// A rejoin with the player's packs keeps only the first join's copy of the server's archives.
#[test]
fn a_rejoin_over_the_players_packs_keeps_one_copy_of_the_server_archives() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let globals = admitted(&every_subscriber_archive(45, b"a=player"));
    let archive = every_subscriber_archive(46, b"a=server");
    let bases = JoinBases {
        globals: Some(&globals),
        ..Default::default()
    };
    let first = join_over(&kept, &archive, bases);
    let second = join_over(&kept, &archive, bases);
    assert!(Arc::ptr_eq(stack(&first), stack(&second)));
    assert_server_reads_kept_archives(&second);
}

/// The server layers of `application` read the archives its compiled stack holds.
fn assert_server_reads_kept_archives(application: &PackApplication) {
    let PackAdmission::Validated(server) = &application.server else {
        panic!("the fixture admits server packs");
    };
    let compiled = stack(application).packs();
    let top = &compiled[compiled.len() - server.packs().len()..];
    assert!(!top.is_empty());
    for (server, compiled) in server.packs().iter().zip(top) {
        assert!(Arc::ptr_eq(
            &server.archive_bytes(),
            &compiled.archive_bytes()
        ));
    }
}

// Different packs compile from scratch; going back to the first server reuses its compile.
#[test]
fn a_join_with_different_packs_compiles_them_and_keeps_both() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let lobby = every_subscriber_archive(42, b"a=lobby");
    let game = every_subscriber_archive(42, b"a=game");
    let first = join(&kept, &lobby);
    let second = join(&kept, &game);
    let lookup = |application: &PackApplication| {
        application
            .server_lang
            .as_ref()
            .unwrap()
            .lookup("a")
            .map(str::to_owned)
    };
    assert_eq!(lookup(&second).as_deref(), Some("game"));
    assert!(!same(&first.server_lang, &second.server_lang));
    assert!(!same(&first.glyph_sheets, &second.glyph_sheets));
    assert!(!Arc::ptr_eq(stack(&first), stack(&second)));
    assert_eq!(kept.len(), 2);
    let back = join(&kept, &lobby);
    assert_eq!(lookup(&back).as_deref(), Some("lobby"));
    assert_shares_stack_outputs(&first, &back);
}

// Only icons read the item registry: the same icon keys reuse them, other keys compile icons
// alone again.
#[test]
fn different_start_game_items_recompile_only_icons() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let environment = CompileEnvironment::current(&CompileContext::default());
    let archive = every_subscriber_archive(43, b"a=b");
    let first = compile_reusing(
        &kept,
        admitted(&archive),
        every_input(),
        &environment,
        &|| false,
    )
    .unwrap();
    kept.remember(
        environment.clone(),
        &first,
        first.server_ui.clone(),
        &|| false,
    );
    let same_items = compile_reusing(
        &kept,
        admitted(&archive),
        every_input(),
        &environment,
        &|| false,
    )
    .unwrap();
    assert_shares_stack_outputs(&first, &same_items);
    assert!(same(&first.item_icons, &same_items.item_icons));
    let renamed = Arc::new(PackInputs {
        icons: vec![("x:renamed".into(), "gem".into())],
        ..Default::default()
    });
    let second =
        compile_reusing(&kept, admitted(&archive), renamed, &environment, &|| false).unwrap();
    assert_shares_stack_outputs(&first, &second);
    assert!(!same(&first.item_icons, &second.item_icons));
    let identifiers = |application: &PackApplication| {
        application
            .item_icons
            .as_ref()
            .unwrap()
            .icons
            .iter()
            .map(|icon| icon.identifier.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(identifiers(&second), ["x:renamed"]);
    assert_eq!(identifiers(&first), ["x:gem"]);
}

// Only blocks and icons read the custom block definitions: another block set recompiles those
// two alone, as a transfer to a server adding a block does.
#[test]
fn different_custom_blocks_recompile_only_blocks_and_icons() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let environment = CompileEnvironment::current(&CompileContext::default());
    let archive = every_subscriber_archive(50, b"a=b");
    let first = compile_reusing(
        &kept,
        admitted(&archive),
        every_input(),
        &environment,
        &|| false,
    )
    .unwrap();
    kept.remember(
        environment.clone(),
        &first,
        first.server_ui.clone(),
        &|| false,
    );
    let with_block = Arc::new(PackInputs {
        blocks: protocol::CustomBlocks {
            blocks: vec![protocol::CustomBlock {
                mining: Default::default(),
                state_physics_complete: false,
                state_physics: Default::default(),
                state_mining: Default::default(),
                player_interact: false,
                sound: None,
                name: "reuse:block".into(),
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
        },
        ..(*every_input()).clone()
    });
    let second = compile_reusing(&kept, admitted(&archive), with_block, &environment, &|| {
        false
    })
    .unwrap();
    assert_shares_stack_outputs(&first, &second);
    assert!(first.block_overlay.is_none());
    let overlay = second
        .block_overlay
        .as_ref()
        .expect("the new block compiles");
    assert_eq!(overlay.overlay.visuals.len(), 1);
    assert!(!same(&first.item_icons, &second.item_icons));
}

// A join that was cancelled, having left, or whose UI language changed while it compiled is not
// kept: it may have read either language.
#[test]
fn only_an_uncancelled_join_under_unchanged_tables_is_kept() {
    let kept = CompiledStacks::new();
    let archive = ResourcePackArchive::unencrypted(
        "00000000-0000-0000-0000-0000000c0ffe".parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        vec![0; 32],
    );
    let application = PackApplication {
        admission: PackAdmission::Validated(admitted(&archive)),
        ..Default::default()
    };
    let now = CompileEnvironment::current(&CompileContext::default());
    kept.keep_join(now.clone(), &now, &application, None, &|| true);
    assert_eq!(kept.len(), 0, "cancelled");
    let before_the_change = CompileEnvironment {
        language: "xx_XX".into(),
        ..now.clone()
    };
    kept.keep_join(before_the_change, &now, &application, None, &|| false);
    assert_eq!(kept.len(), 0, "the language changed mid-compile");
    let before_device = CompileEnvironment {
        max_layers: now.max_layers + 1,
        ..now.clone()
    };
    kept.keep_join(before_device, &now, &application, None, &|| false);
    assert_eq!(kept.len(), 0, "device capacity changed mid-compile");
    let before_graphics = CompileEnvironment {
        fancy_graphics: !now.fancy_graphics,
        ..now.clone()
    };
    kept.keep_join(before_graphics, &now, &application, None, &|| false);
    assert_eq!(kept.len(), 0, "graphics mode changed mid-compile");
    kept.keep_join(now.clone(), &now, &application, None, &|| false);
    assert_eq!(kept.len(), 1);
}

/// Leaving after the first cancellation sample must not let the compile repopulate the cache.
#[test]
fn a_join_cancelled_after_its_first_check_does_not_retain_packs() {
    let archive = ResourcePackArchive::unencrypted(
        "00000000-0000-0000-0000-0000000c0fff".parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        vec![0; 32],
    );
    let application = PackApplication {
        admission: PackAdmission::Validated(admitted(&archive)),
        ..Default::default()
    };
    let kept = CompiledStacks::new();
    let environment = CompileEnvironment::current(&CompileContext::default());
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    let sample = || {
        let was_cancelled = cancelled.swap(true, std::sync::atomic::Ordering::SeqCst);
        if !was_cancelled {
            drop(kept.take());
        }
        was_cancelled
    };
    kept.keep_join(
        environment.clone(),
        &environment,
        &application,
        None,
        &sample,
    );
    assert_eq!(kept.len(), 0, "leaving released the retained packs");
}

// A changed UI language or carrier table means nothing kept may stand in for a compile.
#[test]
fn another_environment_compiles_again() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let environment = CompileEnvironment::current(&CompileContext::default());
    let archive = every_subscriber_archive(44, b"a=b");
    let first = compile_reusing(
        &kept,
        admitted(&archive),
        every_input(),
        &environment,
        &|| false,
    )
    .unwrap();
    kept.remember(
        environment.clone(),
        &first,
        first.server_ui.clone(),
        &|| false,
    );
    let mut tables = environment.carrier_tables;
    tables[0] = !tables[0];
    for other in [
        CompileEnvironment {
            language: "xx_XX".into(),
            ..environment.clone()
        },
        CompileEnvironment {
            carrier_tables: tables,
            ..environment.clone()
        },
        CompileEnvironment {
            fancy_graphics: !environment.fancy_graphics,
            ..environment.clone()
        },
        CompileEnvironment {
            entity_context: CompileContext {
                vanilla_pack_dir: Some("elsewhere".into()),
                ..Default::default()
            },
            ..environment.clone()
        },
    ] {
        assert_ne!(other, environment);
        let again =
            compile_reusing(&kept, admitted(&archive), every_input(), &other, &|| false).unwrap();
        assert!(!same(&first.server_lang, &again.server_lang));
        assert!(!same(&first.glyph_sheets, &again.glyph_sheets));
    }
}

// Joins over one kept stack each resolve against their own startup carriers.
#[test]
fn joins_with_different_entity_contexts_are_isolated() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(147, b"a=b");
    let path = "textures/items/gem";
    let equipped = CompileContext {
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
    };
    let bare = CompileContext::default();
    let game_data = game_data();
    for (context, overridden) in [(&bare, false), (&equipped, true), (&bare, false)] {
        let packs = prepare_join_with(
            &kept,
            &preparation(&archive, &game_data),
            &game_data,
            context,
            &|| false,
            JoinBases::default(),
        )
        .unwrap()
        .unwrap();
        let entities = packs.entities.as_ref().expect("the fixture has an entity");
        assert_eq!(
            entities
                .equipment
                .as_ref()
                .is_some_and(|catalog| catalog.texture(path).is_some()),
            overridden
        );
    }
}

#[test]
fn graphics_mode_changes_rebuild_reload_materials() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(144, b"a=b");
    let first = compile_reusing(
        &kept,
        admitted(&archive),
        every_input(),
        &CompileEnvironment::current(&CompileContext::default()),
        &|| false,
    )
    .unwrap();
    assert!(first.entities.is_some() && first.item_icons.is_some());
    let previous = PackApplication {
        fancy_graphics: !first.fancy_graphics,
        entities: first.entities.as_deref().cloned().map(Arc::new),
        item_icons: Some(Arc::default()),
        block_overlay: Some(Arc::new(super::super::CompiledBlockOverlay {
            overlay: Default::default(),
            gaps: Default::default(),
            vanilla_carried: Vec::new(),
        })),
        ..first.clone()
    };
    let reloaded = super::super::prepare_changed_application(
        &kept,
        Arc::clone(stack(&first)),
        Arc::clone(&first.inputs),
        Some(&previous),
    );
    assert_eq!(reloaded.fancy_graphics, first.fancy_graphics);
    assert!(!same(&previous.entities, &reloaded.entities));
    assert!(!same(&previous.item_icons, &reloaded.item_icons));
    assert!(!same(&previous.block_overlay, &reloaded.block_overlay));
    assert_eq!(
        first.block_overlay.as_deref(),
        reloaded.block_overlay.as_deref()
    );
    assert_eq!(payload_fingerprint(&first), payload_fingerprint(&reloaded));
    assert!(same(&previous.server_lang, &reloaded.server_lang));
}

// The reload that composes global packs under the joined stack reuses the join's outputs when
// there are no global packs, instead of compiling the same stack a second time.
#[test]
fn the_post_join_reload_reuses_the_join() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(45, b"a=b");
    let joined = join(&kept, &archive);
    let globals = resource_pack::validate_handoff(ResourcePackHandoff::default());
    let composed = Arc::new(ValidatedPackStack::compose(&globals, stack(&joined)).unwrap());
    let reloaded = compile_reusing(
        &kept,
        composed,
        Arc::clone(&joined.inputs),
        &CompileEnvironment::current(&CompileContext::default()),
        &|| false,
    )
    .unwrap();
    assert_shares_stack_outputs(&joined, &reloaded);
    assert!(Arc::ptr_eq(stack(&joined), stack(&reloaded)));
}

#[test]
fn reconnect_reuses_icons_when_registry_order_changes() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let archive = every_subscriber_archive(145, b"a=b");
    let mut inputs = (*every_input()).clone();
    inputs.icons.push(("x:other".into(), "gem".into()));
    let environment = CompileEnvironment::current(&CompileContext::default());
    let first = compile_reusing(
        &kept,
        admitted(&archive),
        Arc::new(inputs.clone()),
        &environment,
        &|| false,
    )
    .unwrap();
    kept.remember(
        environment.clone(),
        &first,
        first.server_ui.clone(),
        &|| false,
    );
    inputs.icons.reverse();
    let next = compile_reusing(
        &kept,
        admitted(&archive),
        Arc::new(inputs.clone()),
        &environment,
        &|| false,
    )
    .unwrap();
    let fresh = super::super::prepare_validated_application(admitted(&archive), Arc::new(inputs));
    assert!(same(&first.item_icons, &next.item_icons));
    assert_eq!(summary(&next), summary(&fresh));
}

#[test]
fn composing_globals_preserves_unchanged_compiled_payloads() {
    let _cache = overlay_cache();
    let joined = super::super::prepare_validated_application(
        admitted(&every_subscriber_archive(146, b"a=b")),
        every_input(),
    );
    let globals = files_pack(&[
        ("texts/en_US.lang", b"global=value"),
        ("extras/global.txt", b"global-only"),
    ])
    .shared_stack();
    let composed = Arc::new(ValidatedPackStack::compose(&globals, stack(&joined)).unwrap());
    let reused = super::super::prepare_changed_application(
        &CompiledStacks::new(),
        composed.clone(),
        joined.inputs.clone(),
        Some(&joined),
    );
    let fresh = super::super::prepare_validated_application(composed, joined.inputs.clone());
    assert_eq!(recompiled(&joined, &reused), ["language"]);
    assert!(same(&joined.item_icons, &reused.item_icons));
    assert_eq!(payload_fingerprint(&reused), payload_fingerprint(&fresh));
    for application in [&reused, &fresh] {
        let pack = application
            .entities
            .as_ref()
            .expect("fixture compiles entities");
        assert_eq!(
            pack.encode(&pack.assets.encode().unwrap()).unwrap(),
            joined
                .entities
                .as_ref()
                .unwrap()
                .encode(&joined.entities.as_ref().unwrap().assets.encode().unwrap())
                .unwrap()
        );
    }

    let audio = files_pack(&[("sounds/beep.OgG", b"waveform")]).shared_stack();
    let with_audio = super::super::prepare_changed_application(
        &CompiledStacks::new(),
        Arc::new(ValidatedPackStack::compose(&audio, stack(&joined)).unwrap()),
        joined.inputs.clone(),
        Some(&joined),
    );
    assert_eq!(recompiled(&joined, &with_audio), ["sounds"]);
}

// A join compiles on as many threads as the world workers, which idle until its world exists,
// rather than on the two-thread shared pool gameplay uses.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_join_compiles_on_the_idle_world_cores() {
    let _cache = overlay_cache();
    let widths = std::sync::Mutex::new(Vec::new());
    let probe = || {
        widths.lock().unwrap().push(rayon::current_num_threads());
        false
    };
    let game_data = game_data();
    let preparation = preparation(&every_subscriber_archive(48, b"a=b"), &game_data);
    crate::resource_packs::join::prepare_join(
        &preparation,
        &game_data,
        &CompileContext::default(),
        &probe,
        JoinBases::default(),
    )
    .unwrap()
    .unwrap();
    crate::resource_packs::compiled_stacks().release();
    let cores = chunk_pipeline::logical_cores();
    let widths = widths.into_inner().unwrap();
    assert!(!widths.is_empty());
    assert!(
        widths
            .iter()
            .all(|&width| width == chunk_pipeline::world_worker_threads(cores)),
        "{widths:?}"
    );
}

// Comparing layered contents runs outside the cache lock, so a release from the frame stays free.
#[test]
fn kept_stacks_compare_archives_without_holding_their_lock() {
    let archive = ResourcePackArchive::unencrypted(
        "00000000-0000-0000-0000-00000000c0de".parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        vec![0; 32],
    );
    let stack = admitted(&archive);
    let kept = CompiledStacks::from(Arc::clone(&stack));
    let unlocked = |_: &ValidatedPackStack, _: &ValidatedPackStack| {
        assert!(kept.0.try_lock().is_ok(), "compared under the lock");
        true
    };
    let environment = CompileEnvironment::current(&CompileContext::default());
    assert!(kept.matching_by(&stack, &environment, unlocked).is_some());
    let application = PackApplication {
        admission: PackAdmission::Validated(admitted(&archive)),
        ..Default::default()
    };
    kept.remember_by(environment, &application, None, unlocked, &|| false);
    assert_eq!(kept.len(), 1, "the same contents replace their entry");
}

// Rejoining reuses the archives but rebuilds session outputs after leaving for the menu.
#[test]
fn a_rejoin_from_the_menu_rebuilds_outputs_over_the_same_archives() {
    let _cache = overlay_cache();
    let archive = every_subscriber_archive(47, b"a=b");
    let kept = CompiledStacks::new();
    let first = join(&kept, &archive);
    kept.keep_for_rejoin();
    let rejoined = join(&kept, &archive);
    for output in ["language", "glyphs", "ui", "sounds"] {
        assert!(
            recompiled(&first, &rejoined).contains(&output),
            "{output} survived leaving"
        );
    }
    assert!(Arc::ptr_eq(stack(&first), stack(&rejoined)));
    assert_eq!(summary(&first), summary(&rejoined));
}

// Prepared UI belongs to the session; keeping its small archives must not keep the catalog.
#[test]
fn leaving_releases_the_prepared_ui_catalog() {
    let _cache = overlay_cache();
    let base = Arc::new(
        json_ui::Catalog::from_files([
            ("ui/_global_variables.json", b"{}".as_slice()),
            ("ui/_ui_defs.json", br#"{"ui_defs":[]}"#.as_slice()),
        ])
        .unwrap(),
    );
    let archive = every_subscriber_archive(49, b"a=b");
    let join = |kept: &CompiledStacks| {
        let game_data = game_data();
        prepare_join_with(
            kept,
            &preparation(&archive, &game_data),
            &game_data,
            &CompileContext::default(),
            &|| false,
            JoinBases {
                ui_catalog: Some(&base),
                ..JoinBases::default()
            },
        )
        .unwrap()
        .unwrap()
    };
    let kept = CompiledStacks::new();
    let prepared = Arc::downgrade(join(&kept).server_ui.as_ref().unwrap());
    kept.keep_for_rejoin();
    test_time::eventually("the ended session's prepared UI is released", || {
        prepared.upgrade().is_none()
    });
    let rejoined = join(&kept);
    assert!(rejoined.server_ui.is_some());
}

// Leaving keeps only the newest stack, and only while what it retains fits the rejoin budget.
#[test]
fn leaving_keeps_only_the_newest_stack_within_the_rejoin_budget() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    join(&kept, &every_subscriber_archive(48, b"a=lobby"));
    let game = join(&kept, &every_subscriber_archive(48, b"a=game"));
    assert_eq!(kept.len(), 2);
    kept.keep_for_rejoin();
    assert_eq!(kept.len(), 1);
    let environment = CompileEnvironment::current(&CompileContext::default());
    assert!(kept.matching(stack(&game), &environment).is_some());
    let retained = kept
        .lock()
        .front()
        .expect("the game stack is kept")
        .archive_bytes;
    kept.keep_newest_within(retained);
    assert_eq!(kept.len(), 1, "a stack exactly at the budget stays");
    kept.keep_newest_within(retained - 1);
    assert_eq!(kept.len(), 0);
}

// Taking the kept stacks releases their archives and compiled outputs.
#[test]
fn taking_the_kept_stacks_releases_them() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let application = join(&kept, &every_subscriber_archive(46, b"a=b"));
    let archives = Arc::downgrade(stack(&application));
    drop(application);
    assert!(archives.upgrade().is_some(), "kept for the next join");
    drop(kept.take());
    // The detached glyph decode holds the stack until its current sheet ends.
    test_time::eventually("the kept archives are released", || {
        archives.upgrade().is_none()
    });
    assert_eq!(kept.len(), 0);
}

/// Observes a compiled allocation without retaining it through the leave boundary.
fn released<T: ?Sized + 'static>(value: &Option<Arc<T>>) -> Box<dyn Fn() -> bool> {
    let weak = Arc::downgrade(value.as_ref().expect("the fixture supplies this output"));
    Box::new(move || weak.strong_count() == 0)
}

// Even a tiny archive can produce large rasters. Leaving drops the whole compiled application,
// including newly added fields, rather than trying to enumerate and budget its allocations.
#[test]
fn leaving_releases_all_decoded_outputs_but_keeps_the_archives() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let mut application = super::super::prepare_validated_application(
        admitted(&every_subscriber_archive(52, b"a=b")),
        every_input(),
    );
    let (artwork, _) = render_model::ActorArtworkPages::default().with_equipment_rasters(&[
        render_model::EquipmentRaster {
            width: 2,
            height: 2,
            rgba8: vec![7; 16].into(),
        },
    ]);
    application.entities = Some(Arc::new(assets::SessionEntityPack {
        assets: actor_animation::test_support::counting_random_assets(),
        textures: vec![assets::ActorTexture {
            source: 0,
            width: 2,
            height: 2,
            pixel_sha256: [0; 32],
            rgba8: vec![7; 16].into(),
        }]
        .into(),
        bindings: Arc::from([]),
        equipment: None,
        material_report: None,
    }));
    application.entity_artwork = Some(Arc::new(artwork.clone()));
    application.block_overlay = Some(Arc::new(super::super::CompiledBlockOverlay {
        overlay: Default::default(),
        gaps: Default::default(),
        vanilla_carried: Vec::new(),
    }));
    let width = render_model::block_entity::MIN_DYNAMIC_ATLAS_WIDTH;
    let carrier =
        assets::encode_block_entity_catalog(b"{}", width, 1, &vec![7; width as usize * 4], &[])
            .unwrap();
    application.block_entity_art = Some(Arc::new(
        render_model::BlockEntityArtworkPreparer::default()
            .prepare(&assets::RuntimeBlockEntityAssets::decode(&carrier).unwrap())
            .unwrap(),
    ));
    application.prepare_actor_artwork(Some(&artwork), None);
    application.item_components = Some(Arc::default());
    application.pack_settings = Some(Arc::default());
    application.extension_marker = Some(Arc::from([7u8]));
    application.aim_assist_textures = std::array::from_fn(|_| {
        Some(Arc::new(
            render_scene::AimAssistTexture::new([1, 1], Arc::from([7u8; 4])).unwrap(),
        ))
    });
    // Exhaustive destructuring makes a new application field require an explicit test decision.
    let PackApplication {
        registries: _,
        dependencies: _,
        terrain_identity: _,
        admission: _,
        server: _,
        inputs: _,
        fancy_graphics: _,
        property_defaults: _,
        pack_settings,
        extension_marker,
        server_lang,
        block_overlay,
        item_icons,
        item_components,
        glyph_sheets,
        block_entity_art,
        entities,
        entity_artwork,
        prepared_actor_artwork,
        server_ui,
        server_sounds,
        aim_assist_textures,
    } = &application;
    let outputs = [
        released(extension_marker),
        released(pack_settings),
        released(server_lang),
        released(block_overlay),
        released(item_icons),
        released(item_components),
        released(glyph_sheets),
        released(block_entity_art),
        released(entities),
        released(entity_artwork),
        released(prepared_actor_artwork),
        released(server_ui),
        released(server_sounds),
        released(&aim_assist_textures[0]),
        released(&aim_assist_textures[1]),
    ];
    let archives = Arc::downgrade(stack(&application));
    kept.remember(
        CompileEnvironment::current(&CompileContext::default()),
        &application,
        application.server_ui.clone(),
        &|| false,
    );
    drop(application);
    assert!(outputs.iter().all(|released| !released()));
    kept.keep_for_rejoin();
    assert_eq!(kept.len(), 1);
    assert!(kept.lock().front().unwrap().compiled.is_none());
    test_time::eventually(
        "all of the ended session's decoded outputs are released",
        || outputs.iter().all(|released| released()),
    );
    assert!(
        archives.upgrade().is_some(),
        "compressed archives remain available"
    );
}

#[test]
fn required_stacks_suppress_globals_even_when_empty_or_reused() {
    let _cache = overlay_cache();
    let kept = CompiledStacks::new();
    let globals = admitted(&every_subscriber_archive(45, b"global=player"));
    let data = game_data();
    for has_server in [true, false] {
        for required in [false, true, true, false] {
            let archives = has_server
                .then(|| every_subscriber_archive(46, b"server=kept"))
                .into_iter()
                .collect();
            let handoff = ResourcePackHandoff::from_archives(archives).with_required(required);
            let packs = prepare_join_with(
                &kept,
                &pack_runtime::prepare_session_packs(handoff, &data, u64::MAX),
                &data,
                &CompileContext::default(),
                &|| false,
                JoinBases {
                    globals: Some(&globals),
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
            let lookup = |key| packs.server_lang.as_ref().and_then(|lang| lang.lookup(key));
            assert_eq!(lookup("global"), (!required).then_some("player"));
            assert_eq!(lookup("server"), has_server.then_some("kept"));
        }
    }
}

#[test]
fn pack_settings_follow_the_active_stack_on_join_reload_and_removal() {
    use actor_animation::PackSettingValue;
    use resource_pack::{GlobalPackLibrary, SettingEdit};
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("motion");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("manifest.json"), r#"{
        "format_version":3,
        "header":{"uuid":"11111111-1111-4111-8111-111111111111","name":"Motion","version":"1.0.0"},
        "modules":[{"type":"resources","version":"1.0.0","uuid":"22222222-2222-4222-8222-222222222222"}],
        "settings":[{"type":"label","text":"Movement"},
          {"type":"slider","name":"demo:speed","text":"Speed","min":1,"max":5,"step":0.5,"default":2},
          {"type":"toggle","name":"demo:sway","text":"Sway","default":true}]
    }"#).unwrap();
    let mut library = GlobalPackLibrary::open(root.path(), [9, 0, 0]).unwrap();
    let id = library.import(&folder).unwrap().imported[0].id;
    library.activate(id).unwrap();
    let globals = library.apply().unwrap();
    let kept = CompiledStacks::new();
    let server = crate::test_support::archive(123, &[]);
    let start = join_over(
        &kept,
        &server,
        JoinBases {
            globals: Some(&globals),
            ..Default::default()
        },
    );
    let check = |app: &PackApplication, speed, sway| {
        let values = app.pack_settings.as_ref().unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(values["demo:speed"], PackSettingValue::Slider(speed));
        assert_eq!(values["demo:sway"], PackSettingValue::Toggle(sway));
    };
    check(&start, 2.0, true);
    let settings = globals.packs()[0].settings();
    library.edit_setting(0, &settings[1], SettingEdit::Step(1));
    library.edit_setting(0, &settings[2], SettingEdit::Toggle);
    let edited = library.apply().unwrap();
    let updated = Arc::new(ValidatedPackStack::compose(&edited, &admitted(&server)).unwrap());
    let reload = super::super::prepare_changed_application(
        &kept,
        updated,
        start.inputs.clone(),
        Some(&start),
    );
    check(&reload, 2.5, false);
    check(
        &join_over(
            &kept,
            &server,
            JoinBases {
                globals: Some(&edited),
                ..Default::default()
            },
        ),
        2.5,
        false,
    );
    let removed = super::super::prepare_changed_application(
        &kept,
        admitted(&server),
        start.inputs.clone(),
        Some(&reload),
    );
    assert!(removed.pack_settings.is_none());
}

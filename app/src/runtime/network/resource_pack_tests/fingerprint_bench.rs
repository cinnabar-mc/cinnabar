use block_overlay::compile_block_overlay;
use client_packs::{
    aim_assist::prepare_pack_textures,
    entity_texture_reload,
    glyph_sheets::{compile_session_glyphs, decode_now},
    item_icons::{compile_session_icons, install_vanilla_item_assets},
    property_defaults::pack_property_defaults,
    resource_packs::{
        base_material_keys, base_world_assets, cached_block_overlay, collect_server_ui,
        overlay_texture_layer_limit, reuse,
    },
};
use pack_runtime::{
    compile_cache::set_compile_cache_dir, entity_pack::CompileContext,
    pack_language::merged_server_lang, pack_textures::parse_pack_json, stack_fingerprint,
};
use resource_pack::LayeredPackView;
use std::{io::Cursor, sync::Arc};

/// Admits a stored archive with one inert payload for cache-key fixtures.
fn fixture_stack(payload: &[u8]) -> Arc<resource_pack::ValidatedPackStack> {
    use std::io::Write;
    let id = "00000000-0000-0000-0000-0000000000f1";
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    archive.start_file("manifest.json", options).unwrap();
    archive.write_all(manifest.as_bytes()).unwrap();
    archive.start_file("unused.bin", options).unwrap();
    archive.write_all(payload).unwrap();
    let stack =
        resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
            protocol::ResourcePackArchive::unencrypted(
                id.parse().unwrap(),
                "1.0.0".into(),
                String::new(),
                archive.finish().unwrap().into_inner(),
            ),
        ]));
    assert_eq!(stack.packs().len(), 1);
    stack
}

/// Measures warm compile-cache lookup costs on a stored 32 MiB archive.
#[test]
#[ignore = "offline cache timing fixture"]
fn shared_stack_fingerprint_timing() {
    use std::{hint::black_box, time::Instant};
    let stack = fixture_stack(&vec![17; 32 * 1024 * 1024]);
    let view = LayeredPackView::new(Arc::clone(&stack));
    let blocks = protocol::CustomBlocks::default();
    let mut samples = Vec::new();
    for _ in 0..21 {
        let started = Instant::now();
        let fingerprint = stack_fingerprint(&stack);
        black_box(cached_block_overlay(
            &fingerprint,
            &view,
            &blocks,
            false,
            overlay_texture_layer_limit(),
            true,
            || None,
        ));
        black_box(pack_runtime::entity_pack::compile_session_entities(
            &fingerprint,
            &view,
            &CompileContext::default(),
            &|| false,
        ));
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    samples.remove(0);
    samples.sort_by(f64::total_cmp);
    println!(
        "pack_cache_fingerprint bytes={} median_ms={:.3} p95_ms={:.3}",
        stack.packs()[0].archive_bytes().len(),
        samples[10],
        samples[19]
    );
}

#[test]
fn shared_fingerprint_keeps_content_in_the_cache_identity() {
    let first = stack_fingerprint(&fixture_stack(b"first archive"));
    let second = stack_fingerprint(&fixture_stack(b"second archive"));
    assert_eq!(
        (&first[0].0, &first[0].1, &first[0].2),
        (&second[0].0, &second[0].1, &second[0].2)
    );
    assert_ne!(first[0].3, second[0].3);
}

/// Admits each archive named in `CINNABAR_JOIN_PACKS` (colon-separated, top of the stack first).
pub(super) fn join_stack(paths: &std::ffi::OsStr) -> Arc<resource_pack::ValidatedPackStack> {
    let stack = resource_pack::validate_handoff(join_handoff(paths));
    assert!(stack.rejections().is_empty(), "{:?}", stack.rejections());
    stack
}

/// The unencrypted handoff of each archive named in `paths`, top of the stack first.
pub(super) fn join_handoff(paths: &std::ffi::OsStr) -> protocol::ResourcePackHandoff {
    let archives = std::env::split_paths(paths)
        .map(|path| {
            let bytes = std::fs::read(&path).unwrap();
            let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
            let mut manifest = Vec::new();
            std::io::Read::read_to_end(&mut zip.by_name("manifest.json").unwrap(), &mut manifest)
                .unwrap();
            let manifest: serde_json::Value = pack_json::parse_jsonc(&manifest).unwrap();
            let header = &manifest["header"];
            let version = header["version"]
                .as_array()
                .unwrap()
                .iter()
                .map(|part| part.as_u64().unwrap().to_string())
                .collect::<Vec<_>>()
                .join(".");
            protocol::ResourcePackArchive::unencrypted(
                header["uuid"].as_str().unwrap().parse().unwrap(),
                version,
                String::new(),
                bytes,
            )
        })
        .collect();
    protocol::ResourcePackHandoff::from_archives(archives)
}

/// Icon keys a server registry would send: every item texture the stack names.
pub(super) fn join_icon_keys(view: &LayeredPackView) -> Vec<(Arc<str>, Arc<str>)> {
    let root = view
        .read("textures/item_texture.json")
        .and_then(|bytes| parse_pack_json(&bytes));
    root.as_ref()
        .and_then(|root| root.get("texture_data")?.as_object().cloned())
        .into_iter()
        .flatten()
        .map(|(key, _)| (Arc::from(format!("bench:{key}")), Arc::from(key)))
        .collect()
}

/// Installs the carrier tables a session compile reads, as startup does, from the compiled
/// carriers in `CINNABAR_JOIN_CARRIERS`. Returns those entity compiles resolve against, with the
/// vanilla layer in `CINNABAR_JOIN_VANILLA_PACK`.
pub(super) fn install_join_carriers() -> CompileContext {
    let mut entity_context = CompileContext::default();
    if let Some(compiled) = std::env::var_os("CINNABAR_JOIN_CARRIERS") {
        let path = std::path::Path::new(&compiled).join(
            std::path::Path::new(assets::carriers::startup::DEFAULT_ASSET_PATH)
                .file_name()
                .unwrap(),
        );
        let mut loaded = assets::carriers::startup::load_runtime_assets(
            assets::carriers::startup::AssetSelection {
                path,
                source: assets::carriers::startup::AssetPathSource::CommandLine,
            },
        )
        .unwrap();
        crate::asset_bindings::install_world_sidecars(&mut loaded);
        entity_context.vanilla_refs = loaded.vanilla_entity_refs.take().map(Arc::new);
        let artwork = crate::asset_bindings::actor_artwork(
            &assets::carriers::startup::require_actor_assets(
                &loaded.selected_path,
                &loaded.entities,
            )
            .unwrap(),
            loaded.entities.runtime(),
        );
        let icons = assets::carriers::startup::require_icon_assets(
            &loaded.selected_path,
            assets::carriers::startup::vanilla_source_manifest_json(),
        )
        .unwrap();
        install_vanilla_item_assets(loaded.entities.runtime(), icons.runtime());
        entity_texture_reload::set_base_actor_artwork(
            artwork,
            Arc::clone(loaded.entities.runtime()),
        );
    }
    entity_context.vanilla_pack_dir =
        std::env::var_os("CINNABAR_JOIN_VANILLA_PACK").map(Into::into);
    if let Some(dir) = std::env::var_os("CINNABAR_JOIN_CACHE") {
        set_compile_cache_dir(dir.into());
    }
    entity_context
}

/// The archives `CINNABAR_JOIN_PACKS` names, or `None` after naming the missing fixture.
pub(super) fn join_fixture(test: &str) -> Option<std::ffi::OsString> {
    let paths = std::env::var_os("CINNABAR_JOIN_PACKS");
    if paths.is_none() {
        eprintln!(
            "{test} skipped: missing fixture CINNABAR_JOIN_PACKS (unencrypted server pack archives)"
        );
    }
    paths
}

/// Times a first join and same-pack transfer from CINNABAR_JOIN_PACKS.
/// CINNABAR_JOIN_THREADS selects a pool width; CINNABAR_JOIN_NO_REUSE disables retention.
#[test]
fn join_preparation_timing() {
    use std::time::Instant;
    let Some(paths) = join_fixture("join_preparation_timing") else {
        return;
    };
    let entity_context = install_join_carriers();
    let threads = std::env::var("CINNABAR_JOIN_THREADS")
        .ok()
        .and_then(|threads| threads.parse::<usize>().ok());
    let reuse_kept = std::env::var_os("CINNABAR_JOIN_NO_REUSE").is_none();
    let mut kept = reuse::CompiledStacks::new();
    let environment = reuse::CompileEnvironment::current(&entity_context);
    for round in ["join", "transfer"] {
        if !reuse_kept {
            kept = reuse::CompiledStacks::new();
        }
        let stack = join_stack(&paths);
        let inputs = Arc::new(pack_runtime::PackInputs {
            icons: join_icon_keys(&LayeredPackView::new(Arc::clone(&stack))),
            ..Default::default()
        });
        let started = Instant::now();
        let compile = || reuse::compile_reusing(&kept, stack, inputs, &environment, &|| false);
        let application = match threads {
            Some(threads) => rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(compile),
            None => chunk_pipeline::on_idle_world_cores(compile),
        }
        .unwrap();
        let elapsed = started.elapsed();
        kept.remember(
            environment.clone(),
            &application,
            application.server_ui.clone(),
            &|| false,
        );
        println!(
            "JOIN_PREPARE {round} threads={threads:?} ms={:.1} icons={} glyphs={} entities={} ui={} sounds={}",
            elapsed.as_secs_f64() * 1e3,
            application.item_icons.is_some(),
            application.glyph_sheets.is_some(),
            application.entities.is_some(),
            application.server_ui.is_some(),
            application.server_sounds.is_some(),
        );
    }
}

/// Times each part of a join's compile of `CINNABAR_JOIN_PACKS` alone, on one thread.
#[test]
fn join_part_timing() {
    use std::time::Instant;
    let Some(paths) = join_fixture("join_part_timing") else {
        return;
    };
    let entity_context = install_join_carriers();
    let started = Instant::now();
    let stack = join_stack(&paths);
    println!(
        "JOIN_PART validate ms={:.1}",
        started.elapsed().as_secs_f64() * 1e3
    );
    let icon_keys = join_icon_keys(&LayeredPackView::new(Arc::clone(&stack)));
    let time = |part: &str, compile: &dyn Fn(&LayeredPackView)| {
        let view = LayeredPackView::tracked(Arc::clone(&stack));
        let started = Instant::now();
        compile(&view);
        println!(
            "JOIN_PART {part} ms={:.1}",
            started.elapsed().as_secs_f64() * 1e3
        );
    };
    time("fingerprint", &|_| {
        stack_fingerprint(&stack);
    });
    time("aim_assist", &|view| {
        prepare_pack_textures(view);
    });
    time("blocks", &|view| {
        compile_block_overlay(
            view,
            &Default::default(),
            false,
            base_material_keys().map(|(keys, _)| keys),
            overlay_texture_layer_limit(),
            base_world_assets(),
        );
    });
    time("icons", &|view| {
        compile_session_icons(view, &icon_keys, Default::default());
    });
    time("language", &|view| {
        merged_server_lang(view);
    });
    // Detached from the join; world entry waits for it.
    time("glyph_decode", &|view| {
        decode_now(view);
    });
    time("entities", &|view| {
        pack_runtime::entity_pack::compile_session_entities(
            &stack_fingerprint(&stack),
            view,
            &entity_context,
            &|| false,
        );
    });
    time("artwork", &|view| {
        entity_texture_reload::prepare(view);
    });
    time("ui", &|view| {
        collect_server_ui(view);
    });
    time("sounds", &|view| {
        client_audio::audio::ServerSoundPack::from_view(view);
    });
    time("property_defaults", &|view| {
        pack_property_defaults(view);
    });
    // Last, so the decode thread it starts cannot overlap or warm reads for another part.
    time("glyphs", &|view| {
        compile_session_glyphs(view);
    });
}

fn empty_view() -> resource_pack::LayeredPackView {
    resource_pack::LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(Vec::new()),
    ))
}

fn inputs(vanilla: Option<assets::VanillaEntityRefs>) -> super::EntityInputs {
    super::EntityInputs {
        stack: Vec::new(),
        context: super::super::CompileContext {
            vanilla_refs: vanilla.map(std::sync::Arc::new),
            ..Default::default()
        },
        fancy_graphics: true,
    }
}

fn refs_with_animation() -> assets::VanillaEntityRefs {
    let mut refs = assets::VanillaEntityRefs::new();
    refs.animations
        .insert("animation.test".into(), serde_json::Value::Null);
    refs
}

// The same stack recompiles when the vanilla refs it resolved against change.
#[test]
fn entity_cache_keys_on_vanilla_refs() {
    let (view, cache) = (empty_view(), super::EntityCache::default());
    let compiles = std::cell::Cell::new(0);
    for vanilla in [
        None,
        None,
        Some(assets::VanillaEntityRefs::new()),
        Some(refs_with_animation()),
    ] {
        cache.get_or_compile(
            inputs(vanilla),
            &view,
            None,
            &|| false,
            |_, _, _, _, _, _, _| {
                compiles.set(compiles.get() + 1);
                Some((None, None))
            },
        );
    }
    assert_eq!(compiles.get(), 3);
}

#[test]
fn join_and_global_reload_entities_do_not_evict_each_other() {
    let (view, cache) = (empty_view(), super::EntityCache::default());
    let compiles = std::cell::Cell::new(0);
    for vanilla in [
        None,
        Some(refs_with_animation()),
        None,
        Some(refs_with_animation()),
    ] {
        cache.get_or_compile(
            inputs(vanilla),
            &view,
            None,
            &|| false,
            |_, _, _, _, _, _, _| {
                compiles.set(compiles.get() + 1);
                Some((None, None))
            },
        );
    }
    assert_eq!(compiles.get(), 2);
}

#[test]
fn entity_cache_recompiles_when_the_installed_vanilla_layer_changes() {
    let (view, cache) = (empty_view(), super::EntityCache::default());
    let compiles = std::cell::Cell::new(0);
    for directory in ["first", "first", "second"] {
        let mut input = inputs(None);
        input.context.vanilla_pack_dir = Some(directory.into());
        cache.get_or_compile(input, &view, None, &|| false, |_, _, _, _, _, _, _| {
            compiles.set(compiles.get() + 1);
            Some((None, None))
        });
    }
    assert_eq!(compiles.get(), 2);
}

#[test]
fn entity_cache_compiles_without_holding_its_lock() {
    let (view, cache) = (empty_view(), super::EntityCache::default());
    cache.get_or_compile(
        inputs(None),
        &view,
        None,
        &|| false,
        |_, _, _, _, _, _, _| {
            assert!(cache.last.try_lock().is_ok());
            Some((None, None))
        },
    );
}

const FIXTURE_MATERIAL_PATH: &str = "materials/fixture.material";

#[test]
fn recompiled_entities_share_unchanged_pixels_with_the_live_catalog() {
    use std::sync::Arc;
    let cache = super::EntityCache::default();
    let view = resource_pack::LayeredPackView::tracked(entity_stack());
    let resolve = |input| {
        cache
            .get_or_compile(input, &view, None, &|| false, super::super::compile_encoded)
            .unwrap()
            .unwrap()
    };
    let first = resolve(inputs(None));
    let next = resolve(inputs(Some(refs_with_animation())));
    assert!(
        !Arc::ptr_eq(&first, &next),
        "the changed inputs still recompile"
    );
    assert!(Arc::ptr_eq(
        &first.textures[0].rgba8,
        &next.textures[0].rgba8
    ));
    let pixels = Arc::downgrade(&first.textures[0].rgba8);
    drop(first);
    drop(next);
    drop(cache);
    assert!(pixels.upgrade().is_none());
}

// Leaving a server must release its compiled entities: the cache reuses a pack only while a session
// or kept stack still owns it.
#[test]
fn the_cache_reuses_owned_entities_without_keeping_them_alive() {
    let cache = super::EntityCache::default();
    let view = resource_pack::LayeredPackView::tracked(entity_stack());
    let compiles = std::cell::Cell::new(0);
    let resolve = || {
        cache
            .get_or_compile(
                inputs(None),
                &view,
                None,
                &|| false,
                |view, refs, dir, equipment, fancy, encode, cancelled| {
                    compiles.set(compiles.get() + 1);
                    super::super::compile_encoded(
                        view, refs, dir, equipment, fancy, encode, cancelled,
                    )
                },
            )
            .unwrap()
            .unwrap()
    };
    let owned = resolve();
    assert!(std::sync::Arc::ptr_eq(&owned, &resolve()));
    assert_eq!(compiles.get(), 1);
    let released = std::sync::Arc::downgrade(&owned);
    drop(owned);
    assert!(released.upgrade().is_none());
    drop(resolve());
    assert_eq!(compiles.get(), 2);
}

fn entity_stack() -> std::sync::Arc<resource_pack::ValidatedPackStack> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([37, 59, 83, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    crate::test_support::stack(&[
            ("entity/fixture.json", br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{"identifier":"fixture:actor","geometry":{"default":"geometry.fixture"},"materials":{"default":"fixture_alpha"},"textures":{"default":"textures/entity/fixture"},"render_controllers":["controller.render.fixture"]}}}"#),
            (FIXTURE_MATERIAL_PATH, br#"{"materials":{"version":"1.0.0","fixture_alpha:entity_alphatest":{}}}"#),
            ("models/entity/fixture.json", br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.fixture","texture_width":1,"texture_height":1},"bones":[{"name":"root","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]}]}]}"#),
            ("render_controllers/fixture.json", br#"{"format_version":"1.8.0","render_controllers":{"controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#),
            ("textures/entity/fixture.png", png.get_ref()),
        ])
}

// A relaunch (a fresh in-memory cache) reads the pack and its reads back from disk; a
// damaged entry recompiles.
#[test]
fn a_disk_hit_skips_compilation_and_a_corrupt_entry_recompiles() {
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let compiles = std::cell::Cell::new(0);
    let launch = || {
        let view = resource_pack::LayeredPackView::tracked(stack.clone());
        let pack = super::EntityCache::default().get_or_compile(
            inputs(None),
            &view,
            Some(&disk),
            &|| false,
            |view, vanilla, vanilla_pack_dir, equipment, fancy, encode, cancelled| {
                compiles.set(compiles.get() + 1);
                super::super::compile_encoded(
                    view,
                    vanilla,
                    vanilla_pack_dir,
                    equipment,
                    fancy,
                    encode,
                    cancelled,
                )
            },
        );
        let pack = pack.flatten().expect("the fixture defines an entity");
        let reads = view.dependencies().unwrap().snapshot();
        // Catalog encoding excludes metadata about whether a carrier was decoded.
        (
            pack.assets.encode().expect("the catalog is encodable"),
            pack.textures.clone(),
            pack.bindings.clone(),
            reads,
        )
    };
    let compiled = launch();
    assert!(
        compiled
            .3
            .contains(&resource_pack::PackDependency::Directory(
                "materials/".to_owned()
            ))
    );
    assert!(compiled.3.iter().any(|dependency| matches!(
        dependency,
        resource_pack::PackDependency::File { path, .. } if path == FIXTURE_MATERIAL_PATH
    )));
    assert!(
        launch() == compiled,
        "a disk hit preserves the catalog, artwork and tracked inputs"
    );
    assert_eq!(compiles.get(), 1, "the second launch was a disk hit");
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let path = entry.unwrap().path();
        let mut bytes = std::fs::read(&path).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xff;
        std::fs::write(path, bytes).unwrap();
    }
    assert!(
        launch() == compiled,
        "recompilation preserves the catalog, artwork and tracked inputs"
    );
    assert_eq!(compiles.get(), 2, "a corrupt entry is a miss");
}

// A join gets a fresh compile before its disk entry is encoded and written; the deferred
// write then stores what a later launch reads back without compiling.
#[test]
fn a_fresh_compile_returns_before_its_disk_entry_is_written() {
    type Write = Box<dyn FnOnce() + Send>;
    static DEFERRED: std::sync::Mutex<Vec<Write>> = std::sync::Mutex::new(Vec::new());
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let deferring = super::EntityCache {
        store: |write| DEFERRED.lock().unwrap().push(write),
        ..super::EntityCache::default()
    };
    let compiled = deferring.get_or_compile(
        inputs(None),
        &resource_pack::LayeredPackView::tracked(stack.clone()),
        Some(&disk),
        &|| false,
        super::super::compile_encoded,
    );
    let compiled = compiled.flatten();
    assert!(compiled.is_some());
    assert_eq!(std::fs::read_dir(dir.path()).map_or(0, Iterator::count), 0);
    for write in std::mem::take(&mut *DEFERRED.lock().unwrap()) {
        write();
    }
    let relaunched = super::EntityCache::default().get_or_compile(
        inputs(None),
        &resource_pack::LayeredPackView::tracked(stack),
        Some(&disk),
        &|| false,
        |_, _, _, _, _, _, _| panic!("the deferred write stored the compile"),
    );
    assert_eq!(
        relaunched
            .flatten()
            .map(|pack| pack.assets.encode().unwrap()),
        compiled.map(|pack| pack.assets.encode().unwrap())
    );
}

// One cold join fits on the writer, and only a fourth outstanding write is skipped.
#[test]
fn deferred_writes_run_one_at_a_time_on_one_writer() {
    use std::sync::mpsc::channel;
    let timeout = std::time::Duration::from_secs(60);
    let (ran, runs) = channel();
    let (release, held) = channel::<()>();
    let (started, running) = channel();
    let report = |name: &'static str| {
        let ran = ran.clone();
        Box::new(move || ran.send((name, std::thread::current().id())).unwrap())
            as Box<dyn FnOnce() + Send>
    };
    super::store_in_background(Box::new(move || {
        started.send(std::thread::current().id()).unwrap();
        held.recv().unwrap();
    }));
    let writer = running.recv_timeout(timeout).unwrap();
    assert_ne!(writer, std::thread::current().id());
    super::store_in_background(report("icons"));
    super::store_in_background(report("entities"));
    super::store_in_background(report("skipped"));
    assert_eq!(
        super::PENDING_STORES.load(std::sync::atomic::Ordering::Acquire),
        super::MAX_PENDING_STORES
    );
    release.send(()).unwrap();
    assert_eq!(runs.recv_timeout(timeout).unwrap(), ("icons", writer));
    super::store_in_background(report("later"));
    assert_eq!(runs.recv_timeout(timeout).unwrap(), ("entities", writer));
    assert_eq!(runs.recv_timeout(timeout).unwrap(), ("later", writer));
}

// A cancelled join stops its entity compile at the next step and keeps nothing, so a later
// join compiles the stack afresh rather than reusing a partial result.
#[test]
fn a_cancelled_compile_stops_between_steps_and_keeps_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let cache = super::EntityCache::default();
    let checks = std::cell::Cell::new(0);
    let stopped = cache.get_or_compile(
        inputs(None),
        &resource_pack::LayeredPackView::tracked(stack.clone()),
        Some(&disk),
        &|| {
            checks.set(checks.get() + 1);
            true
        },
        super::super::compile_encoded,
    );
    assert!(stopped.is_none());
    assert_eq!(checks.get(), 1, "the compile stopped at its first check");
    assert_eq!(std::fs::read_dir(dir.path()).map_or(0, Iterator::count), 0);
    let compiles = std::cell::Cell::new(0);
    let compiled = cache.get_or_compile(
        inputs(None),
        &resource_pack::LayeredPackView::tracked(stack),
        Some(&disk),
        &|| false,
        |view, vanilla, vanilla_pack_dir, equipment, fancy, encode, cancelled| {
            compiles.set(compiles.get() + 1);
            super::super::compile_encoded(
                view,
                vanilla,
                vanilla_pack_dir,
                equipment,
                fancy,
                encode,
                cancelled,
            )
        },
    );
    assert!(compiled.flatten().is_some());
    assert_eq!(compiles.get(), 1);
}

/// Loads independent artwork tables built under the same source and entity pins.
fn equipment_with_texture_path(path: &str) -> std::sync::Arc<assets::RuntimeEquipmentCatalog> {
    let texture = assets::EquipmentTexture {
        identifier: path.into(),
        width: 1,
        height: 1,
        rgba8: std::sync::Arc::from([10, 20, 30, 255]),
    };
    let bytes =
        assets::encode_equipment_catalog_with_textures([1; 32], [2; 32], &[], &[texture]).unwrap();
    std::sync::Arc::new(assets::RuntimeEquipmentCatalog::decode(&bytes).unwrap())
}

#[test]
fn changing_startup_artwork_paths_recompiles_the_same_stack() {
    let (view, cache) = (empty_view(), super::EntityCache::default());
    let compiles = std::cell::Cell::new(0);
    let first = equipment_with_texture_path("textures/items/first");
    let same_paths = equipment_with_texture_path("textures/items/first");
    let second = equipment_with_texture_path("textures/items/second");
    assert_eq!(
        first.source_manifest_sha256(),
        second.source_manifest_sha256()
    );
    for equipment in [None, None, Some(first), Some(same_paths), Some(second)] {
        let mut input = inputs(None);
        input.context.base_equipment = equipment;
        cache.get_or_compile(input, &view, None, &|| false, |_, _, _, _, _, _, _| {
            compiles.set(compiles.get() + 1);
            Some((None, None))
        });
    }
    assert_eq!(compiles.get(), 3);
}

/// An installed vanilla layer whose fixture geometry and raster are told apart by `mark`.
fn vanilla_install(mark: u8) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let geometry = serde_json::json!({"format_version": "1.12.0", "minecraft:geometry": [{
        "description": {
            "identifier": "geometry.fixture", "texture_width": 1, "texture_height": 1
        },
        "bones": [{"name": "root", "cubes": [
            {"origin": [0, 0, 0], "size": [mark, mark, mark], "uv": [0, 0]}
        ]}]
    }]});
    for directory in ["models/entity", "textures/entity"] {
        std::fs::create_dir_all(root.path().join(directory)).unwrap();
    }
    std::fs::write(
        root.path().join("models/entity/fixture.json"),
        geometry.to_string(),
    )
    .unwrap();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([mark, mark, mark, 255]))
        .save(root.path().join("textures/entity/fixture.png"))
        .unwrap();
    root
}

// Interleaved sessions over one stack each resolve only what their own context supplies.
#[test]
fn compiles_with_different_contexts_are_isolated() {
    use super::super::{CompileContext, compile_session_entities};
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([37, 59, 83, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    // The stack leaves its geometry and raster to the vanilla layer.
    let stack = crate::test_support::stack(&[
        ("entity/fixture.json", br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{"identifier":"fixture:actor","geometry":{"default":"geometry.fixture"},"materials":{"default":"fixture_alpha"},"textures":{"default":"textures/entity/fixture"},"render_controllers":["controller.render.fixture"]}}}"#),
        (FIXTURE_MATERIAL_PATH, br#"{"materials":{"version":"1.0.0","fixture_alpha:entity_alphatest":{}}}"#),
        ("render_controllers/fixture.json", br#"{"format_version":"1.8.0","render_controllers":{"controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#),
        ("textures/items/isolated_1.png", png.get_ref()),
        ("textures/items/isolated_2.png", png.get_ref()),
    ]);
    let compile = |context: &CompileContext| {
        compile_session_entities(
            stack.fingerprint(),
            &resource_pack::LayeredPackView::tracked(stack.clone()),
            context,
            &|| false,
        )
        .expect("an uncancellable compile completes")
    };
    let sessions = [1_u8, 2].map(|mark| {
        let install = vanilla_install(mark);
        let equipment = format!("textures/items/isolated_{mark}");
        let context = CompileContext {
            vanilla_refs: Some(std::sync::Arc::new(
                pack_entity_compiler::compile_vanilla_entity_refs(install.path()).unwrap(),
            )),
            vanilla_pack_dir: Some(install.path().into()),
            base_equipment: Some(equipment_with_texture_path(&equipment)),
        };
        (mark, equipment, context, install)
    });
    let mut owned = Vec::new();
    for (mark, equipment, context, _install) in sessions.iter().chain(&sessions) {
        let pack = compile(context).expect("the context completes the entity");
        let geometry = pack
            .assets
            .geometries()
            .iter()
            .find(|geometry| geometry.identifier.as_ref() == "geometry.fixture")
            .expect("the vanilla definitions supply the geometry");
        assert_eq!(
            geometry.bones[0].cubes[0].size.map(|value| value.get()),
            [f32::from(*mark); 3]
        );
        assert_eq!(&pack.textures[0].rgba8[..4], &[*mark, *mark, *mark, 255]);
        let artwork = pack.equipment.as_ref().expect("the stack overrides a path");
        assert_eq!(
            artwork
                .textures()
                .iter()
                .map(|texture| texture.identifier.as_ref())
                .collect::<Vec<_>>(),
            [equipment.as_str()]
        );
        owned.push(pack);
    }
    let bare = compile(&CompileContext::default());
    assert!(
        bare.is_none_or(|pack| {
            pack.equipment.is_none()
                && pack
                    .assets
                    .geometries()
                    .iter()
                    .all(|geometry| geometry.identifier.as_ref() != "geometry.fixture")
        }),
        "an empty context inherits nothing from earlier compiles"
    );
}

#[test]
fn different_loaded_texture_paths_under_one_pin_do_not_share_disk_entries() {
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([37, 59, 83, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let paths = ["textures/items/first", "textures/items/second"];
    let stack = crate::test_support::stack(&[
        (&format!("{}.png", paths[0]), png.get_ref()),
        (&format!("{}.png", paths[1]), png.get_ref()),
    ]);
    let first = equipment_with_texture_path(paths[0]);
    let second = equipment_with_texture_path(paths[1]);
    assert_eq!(
        first.source_manifest_sha256(),
        second.source_manifest_sha256()
    );
    let compiles = std::cell::Cell::new(0);
    for catalog in [first.clone(), first, second.clone(), second] {
        let mut input = inputs(None);
        input.stack = crate::stack_fingerprint(&stack);
        input.context.base_equipment = Some(catalog.clone());
        let pack = super::EntityCache::default()
            .get_or_compile(
                input,
                &resource_pack::LayeredPackView::tracked(stack.clone()),
                Some(&disk),
                &|| false,
                |view, vanilla, vanilla_pack_dir, equipment, fancy, encode, cancelled| {
                    compiles.set(compiles.get() + 1);
                    super::super::compile_encoded(
                        view,
                        vanilla,
                        vanilla_pack_dir,
                        equipment,
                        fancy,
                        encode,
                        cancelled,
                    )
                },
            )
            .flatten()
            .expect("each loaded path supplies an artwork layer");
        let artwork = pack.equipment.as_ref().unwrap();
        let expected = catalog.textures()[0].identifier.as_ref();
        assert_eq!(artwork.textures().len(), 1);
        assert_eq!(artwork.textures()[0].identifier.as_ref(), expected);
        assert_eq!(&artwork.textures()[0].rgba8[..4], &[37, 59, 83, 255]);
    }
    assert_eq!(
        compiles.get(),
        2,
        "each path compiles once, then reuses its disk entry"
    );
}

#[test]
fn compressed_entity_entry_roundtrip_preserves_every_encoded_byte() {
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 20);
    let view = resource_pack::LayeredPackView::tracked(entity_stack());
    let (pack, blob) =
        super::super::compile_encoded(&view, None, None, None, true, true, &|| false).unwrap();
    let pack = pack.unwrap();
    let files = view.dependencies().unwrap().snapshot();
    super::store_entry(&disk, &[8; 32], &files, Some(&pack), blob.as_deref());
    let fresh = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 20);
    let (decoded, restored) = super::load_entry(&fresh, &[8; 32]).unwrap();
    assert_eq!(restored, files);
    assert_eq!(
        decoded.unwrap().encode(blob.as_deref().unwrap()).unwrap(),
        pack.encode(blob.as_deref().unwrap()).unwrap()
    );
}

/// Artwork of `count` square textures of `side` texels with incompressible pixels.
fn noisy_textures(count: u32, side: u16) -> Vec<assets::ActorTexture> {
    use sha2::Digest;
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..count)
        .map(|source| {
            let rgba8: std::sync::Arc<[u8]> = (0..usize::from(side) * usize::from(side) * 4)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    (state >> 32) as u8
                })
                .collect();
            assets::ActorTexture {
                source,
                width: side,
                height: side,
                pixel_sha256: sha2::Sha256::digest(&rgba8).into(),
                rgba8,
            }
        })
        .collect()
}

// A join's disk entry streams a large pack's pixels through compression instead of staging
// encoded copies, and a later launch reads them straight into the decoded pack: storing
// allocates a small fraction of the pixels and loading about one copy of them.
#[test]
fn disk_entries_stream_large_artwork_without_staging_copies() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let (compiled, blob) = super::super::compile_encoded(
        &resource_pack::LayeredPackView::tracked(stack.clone()),
        None,
        None,
        None,
        true,
        true,
        &|| false,
    )
    .unwrap();
    let large = Arc::new(assets::SessionEntityPack {
        textures: noisy_textures(8, 512).into(),
        ..(*compiled.unwrap()).clone()
    });
    let pixels: usize = large
        .textures
        .iter()
        .map(|texture| texture.rgba8.len())
        .sum();
    let (stored, store) = test_alloc::measure(|| {
        super::EntityCache::default().get_or_compile(
            inputs(None),
            &resource_pack::LayeredPackView::tracked(stack.clone()),
            Some(&disk),
            &|| false,
            |_, _, _, _, _, _, _| Some((Some(Arc::clone(&large)), blob.clone())),
        )
    });
    assert!(stored.flatten().is_some());
    assert!(
        store.bytes < pixels / 4,
        "storing {pixels} pixel bytes allocated {} bytes",
        store.bytes
    );
    let (loaded, load) = test_alloc::measure(|| {
        super::EntityCache::default().get_or_compile(
            inputs(None),
            &resource_pack::LayeredPackView::tracked(stack.clone()),
            Some(&disk),
            &|| false,
            |_, _, _, _, _, _, _| panic!("the stored entry is read back"),
        )
    });
    let loaded = loaded.flatten().expect("the stored pack");
    assert!(
        loaded
            .textures
            .iter()
            .zip(large.textures.iter())
            .all(|(loaded, stored)| loaded.rgba8 == stored.rgba8),
        "every pixel reads back"
    );
    assert!(
        load.bytes < pixels + pixels / 4,
        "loading {pixels} pixel bytes allocated {} bytes",
        load.bytes
    );
}

/// A server catalog of `bindings` entries over `textures`, each a distinct raster.
fn server_catalog(
    bindings: usize,
    textures: Vec<assets::EquipmentTexture>,
) -> std::sync::Arc<assets::RuntimeEquipmentCatalog> {
    let reference = |identifier: &str| assets::EquipmentReference {
        identifier: identifier.into(),
        resolution: assets::EntityDependencyResolution::Catalog,
    };
    let bindings = (0..bindings)
        .map(|index| assets::EquipmentBinding {
            identifier: format!("fixture:item_{index:05}").into(),
            attachable: None,
            category: assets::EquipmentCategory::Held,
            geometry: reference("geometry.fixture"),
            texture: reference("textures/items/fixture"),
            resources: Default::default(),
            material: "entity_alphatest".into(),
            color_mask: assets::EquipmentColorMask::NoMask,
            render_controller: "controller.render.fixture".into(),
            first_person: assets::EquipmentTransform::NeedsMeasurement,
            third_person: assets::EquipmentTransform::NeedsMeasurement,
            dropped: assets::EquipmentTransform::NeedsMeasurement,
            poses: Box::new([]),
        })
        .collect();
    std::sync::Arc::new(
        assets::RuntimeEquipmentCatalog::from_parts([3; 32], bindings, textures).unwrap(),
    )
}

/// `count` equipment rasters of `side` texels, keeping the noise of [`noisy_textures`].
fn noisy_equipment(count: u32, side: u16) -> Vec<assets::EquipmentTexture> {
    noisy_textures(count, side)
        .into_iter()
        .map(|texture| assets::EquipmentTexture {
            identifier: format!("textures/items/{:05}", texture.source).into(),
            width: texture.width,
            height: texture.height,
            rgba8: texture.rgba8,
        })
        .collect()
}

// A server pack can outgrow the startup carrier's counts; its compiled catalog still has to
// reach disk, or every client restart recompiles the whole pack.
#[test]
fn a_catalog_past_the_startup_counts_is_a_disk_hit_after_a_restart() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let (compiled, blob) = super::super::compile_encoded(
        &resource_pack::LayeredPackView::tracked(stack.clone()),
        None,
        None,
        None,
        true,
        true,
        &|| false,
    )
    .unwrap();
    let catalog = server_catalog(
        assets::MAX_EQUIPMENT_BINDINGS + 1,
        noisy_equipment(assets::MAX_EQUIPMENT_TEXTURES as u32 + 1, 2),
    );
    let expanded = Arc::new(assets::SessionEntityPack {
        equipment: Some(Arc::clone(&catalog)),
        ..(*compiled.unwrap()).clone()
    });
    let compiles = std::cell::Cell::new(0);
    let launch = || {
        // A new cache per launch: only the disk entry survives a restart.
        super::EntityCache::default()
            .get_or_compile(
                inputs(None),
                &resource_pack::LayeredPackView::tracked(stack.clone()),
                Some(&disk),
                &|| false,
                |_, _, _, _, _, _, _| {
                    compiles.set(compiles.get() + 1);
                    Some((Some(Arc::clone(&expanded)), blob.clone()))
                },
            )
            .flatten()
            .expect("the expanded pack")
    };
    launch();
    let restored = launch();
    assert_eq!(compiles.get(), 1, "the second launch is a disk hit");
    let restored = restored.equipment.as_ref().expect("the catalog survives");
    assert_eq!(restored.bindings(), catalog.bindings());
    assert_eq!(restored.textures().len(), catalog.textures().len());
    assert!(
        restored
            .textures()
            .iter()
            .zip(catalog.textures().iter())
            .all(
                |(restored, stored)| restored.identifier == stored.identifier
                    && (restored.width, restored.height) == (stored.width, stored.height)
                    && restored.rgba8 == stored.rgba8
            ),
        "every texture reads back"
    );
}

// Equipment rasters can outweigh a pack's other artwork, so they stream like it does.
#[test]
fn disk_entries_stream_large_equipment_rasters_without_staging_copies() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = entity_stack();
    let (compiled, blob) = super::super::compile_encoded(
        &resource_pack::LayeredPackView::tracked(stack.clone()),
        None,
        None,
        None,
        true,
        true,
        &|| false,
    )
    .unwrap();
    let catalog = server_catalog(1, noisy_equipment(8, 512));
    let pixels: usize = catalog.textures().iter().map(|t| t.rgba8.len()).sum();
    let large = Arc::new(assets::SessionEntityPack {
        equipment: Some(Arc::clone(&catalog)),
        ..(*compiled.unwrap()).clone()
    });
    let (stored, store) = test_alloc::measure(|| {
        super::EntityCache::default().get_or_compile(
            inputs(None),
            &resource_pack::LayeredPackView::tracked(stack.clone()),
            Some(&disk),
            &|| false,
            |_, _, _, _, _, _, _| Some((Some(Arc::clone(&large)), blob.clone())),
        )
    });
    assert!(stored.flatten().is_some());
    assert!(
        store.bytes < pixels / 4,
        "storing {pixels} pixel bytes allocated {} bytes",
        store.bytes
    );
    let (loaded, load) = test_alloc::measure(|| {
        super::EntityCache::default().get_or_compile(
            inputs(None),
            &resource_pack::LayeredPackView::tracked(stack.clone()),
            Some(&disk),
            &|| false,
            |_, _, _, _, _, _, _| panic!("the stored entry is read back"),
        )
    });
    assert!(loaded.flatten().is_some());
    assert!(
        load.bytes < pixels + pixels / 4,
        "loading {pixels} pixel bytes allocated {} bytes",
        load.bytes
    );
}

#[test]
fn attachable_parent_setup_survives_a_disk_hit_with_its_item_condition() {
    let dir = tempfile::tempdir().unwrap();
    let disk = crate::compile_cache::CompileCache::new(dir.path().into(), 1 << 30);
    let stack = crate::test_support::stack(&[(
        "attachables/vest.json",
        br#"{
        "format_version":"1.10.0",
        "minecraft:attachable":{"description":{
            "identifier":"fixture:player_vest",
            "item":{"fixture:vest":"query.owner_identifier == 'minecraft:player'"},
            "materials":{"default":"entity_alphatest"},
            "textures":{"default":"textures/entity/vest"},
            "geometry":{"default":"geometry.player.armor.chestplate"},
            "scripts":{"parent_setup":["variable.hide = 1;", "variable.show = !variable.hide;"]},
            "render_controllers":["controller.render.vest"]
        }}
    }"#,
    )]);
    for cached in [false, true] {
        let view = resource_pack::LayeredPackView::tracked(stack.clone());
        let pack = super::EntityCache::default()
            .get_or_compile(
                inputs(None),
                &view,
                Some(&disk),
                &|| false,
                |view, vanilla, dir, equipment, fancy, encode, cancelled| {
                    assert!(!cached, "expected a disk hit");
                    super::super::compile_encoded(
                        view, vanilla, dir, equipment, fancy, encode, cancelled,
                    )
                },
            )
            .flatten()
            .unwrap();
        let [setup] = pack.assets.parent_setups() else {
            panic!("missing vest mapping");
        };
        assert_eq!(&*setup.item, "fixture:vest");
        assert!(setup.condition.is_some());
        let script = setup.script.as_ref().unwrap();
        assert_eq!(
            script
                .ops
                .iter()
                .filter(|op| matches!(op, assets::MolangOp::StoreVariable(_)))
                .count(),
            2
        );
    }
}

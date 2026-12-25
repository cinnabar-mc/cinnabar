//! Packs and registries shared with the tests of crates that apply prepared sessions.

use crate::{resource_packs::PackApplication, session_registries::RegistryBase};
use gameplay::movement::PhysicsCollisionRegistries;
use simulation_clock::identity::SessionGeneration;
use std::{
    io::Write,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
};

/// Serializes tests that share the process-wide block overlay cache or the stacks joins keep.
pub fn overlay_cache() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An unencrypted resource pack holding `files` beside a minimal manifest.
pub fn archive(id: u128, files: &[(&str, &[u8])]) -> protocol::ResourcePackArchive {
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

/// Encodes an image whose pixels vary with their position.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([x as u8, y as u8, (x ^ y) as u8, 255])
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    png.into_inner()
}

/// A pack exercising every subscriber, with `lang` as its language file; `id` keeps each copy out
/// of the in-memory caches.
pub fn every_subscriber_archive(id: u128, lang: &[u8]) -> protocol::ResourcePackArchive {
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

/// Shares real coherent registry tables between fixtures without retaining custom session maps.
pub fn registry_base() -> RegistryBase {
    static BASE: OnceLock<RegistryBase> = OnceLock::new();
    BASE.get_or_init(|| {
        let breg = assets::pinned_block_registry_bytes();
        let preg = include_bytes!("../../assets/data/block-physics-v2259.bin");
        let version = assets::active_content_registry_protocol();
        let records = assets::read_registry_for_protocol(breg, version).unwrap();
        let collisions =
            PhysicsCollisionRegistries::from_assets(breg, &records, preg, version).unwrap();
        RegistryBase::new(&Arc::new(assets::RuntimeAssets::diagnostic()), &collisions)
    })
    .clone()
}

/// Supplies the prepared bundle required by tests that exercise the real bootstrap boundary.
pub fn prepared_packs(
    base: RegistryBase,
    generation: SessionGeneration,
    custom: &protocol::CustomBlocks,
    hashed: bool,
) -> PackApplication {
    let mut packs = PackApplication::default();
    packs.registries = base.prepare(generation, hashed, custom, None, &packs, &|| false);
    packs
}

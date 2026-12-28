//! Minimal valid startup carriers pinned to the checkout's vanilla manifest.

use crate::{
    AtmosphereRole, AtmosphereTexture, CompiledAtmosphereAssets, CompiledEntityAssets,
    EntityAssetKind, EntityAssetSource, EntityAssetSymbol,
};
use sha2::{Digest, Sha256};
use std::path::Path;

use super::{AssetSelection, AssetStartupError, LoadedAssets};

const SYNTHETIC_FALLBACK_COLOR: u8 = 0xaa;

/// Startup loader for fixtures using the original fallback art from this module.
pub fn load_fixture_runtime_assets(
    selection: AssetSelection,
) -> Result<LoadedAssets, AssetStartupError> {
    super::loading::load_runtime_assets_with_world_verifier(
        selection,
        &(),
        verify_fixture_world_carrier,
    )
}

/// Applies the pinned checks using the synthetic fallback tile's digest.
pub(super) fn verify_fixture_world_carrier(
    path: &Path,
    runtime: &crate::RuntimeAssets,
) -> Result<(), AssetStartupError> {
    let tile = [SYNTHETIC_FALLBACK_COLOR; (crate::TILE_SIZE * crate::TILE_SIZE * 4) as usize];
    super::world_provenance::verify_world_carrier_with_fallback(
        path,
        runtime,
        Sha256::digest(tile).into(),
    )
}

/// Installs the reviewed item facts beside a fixture's selected world carrier.
pub fn write_pinned_item_facts(world_asset_path: &std::path::Path) {
    let facts = crate::facts::ItemFacts::builtin().unwrap();
    let bytes = crate::facts::encode_item_facts(facts.payload().clone()).unwrap();
    std::fs::write(
        world_asset_path.with_file_name(crate::carriers::ITEM_FACTS.output),
        bytes,
    )
    .unwrap();
}

/// Installs both required content-facts carriers beside a fixture's world path.
pub fn write_pinned_facts(world_asset_path: &std::path::Path) {
    write_pinned_item_facts(world_asset_path);
    std::fs::write(
        world_asset_path.with_file_name(crate::carriers::ENTITY_FACTS.output),
        crate::facts::entity::SOURCE_BYTES,
    )
    .unwrap();
}

fn manifest() -> [u8; 32] {
    super::canonical_source_manifest_sha256(super::VANILLA_SOURCE_JSON)
}

/// A world carrier with distinct block art and a reserved fallback texture.
pub fn synthetic_world_assets() -> crate::CompiledAssets {
    use crate::{
        BlockFlags, BlockVisual, CompiledAssets, CompiledBiomeAssets, ContributorRole,
        LightProperties, Material, ModelQuad, ModelTemplate, TextureArray, TextureMip, TexturePage,
        TextureRef, VisualKind, VisualSupport,
        facts::{
            block::{AIR_IDENTIFIER, RESERVED_BLOCK_NAME},
            pack::{PINNED_BEHAVIOR_CUBES, PINNED_BEHAVIOR_NON_CUBES},
        },
        registry::pinned_block_identities,
    };

    let identities = pinned_block_identities();
    let count = identities.len();
    let diagnostic = BlockVisual::diagnostic(BlockFlags::CUBE_GEOMETRY, ContributorRole::Primary);
    let cube = BlockVisual {
        faces: [1; 6],
        kind: VisualKind::Cube,
        support: VisualSupport::Exact,
        ..diagnostic
    };
    let mut visuals = vec![diagnostic; count];
    let mut hashed = Vec::new();
    for identity in identities {
        let name = identity.name;
        let visual = if name == AIR_IDENTIFIER {
            BlockVisual {
                flags: identity.flags,
                contributor_role: identity.contributor_role,
                kind: VisualKind::Invisible,
                support: VisualSupport::Exact,
                ..diagnostic
            }
        } else if name == RESERVED_BLOCK_NAME {
            BlockVisual {
                faces: [2; 6],
                ..cube
            }
        } else if PINNED_BEHAVIOR_CUBES.contains(&name) {
            cube
        } else if let Some((_, kind)) = PINNED_BEHAVIOR_NON_CUBES
            .iter()
            .find(|(block, _)| *block == name)
        {
            BlockVisual {
                kind: *kind,
                model_template: 0,
                flags: BlockFlags::empty(),
                ..cube
            }
        } else {
            diagnostic
        };
        visuals[identity.sequential_id as usize] = visual;
        hashed.push((identity.network_hash, identity.sequential_id));
    }
    hashed.sort_unstable();
    let mips = [16_u32, 8, 4, 2, 1]
        .into_iter()
        .map(|size| TextureMip {
            size,
            rgba8: [0x11, 0x77, SYNTHETIC_FALLBACK_COLOR]
                .into_iter()
                .flat_map(|color| std::iter::repeat_n(color, (size * size * 4) as usize))
                .collect(),
        })
        .collect::<Vec<_>>();
    CompiledAssets {
        visuals: visuals.into(),
        light_properties: vec![LightProperties::new(0, 15).unwrap(); count].into(),
        hashed: hashed.into(),
        materials: (0..3)
            .map(|layer| Material {
                texture: TextureRef::new(0, layer).unwrap(),
                ..Material::unvaried()
            })
            .collect(),
        model_templates: Box::new([ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }]),
        model_quads: Box::new([ModelQuad {
            positions: [[0, 0, 0], [0, 256, 0], [256, 256, 0], [256, 0, 0]],
            uvs: [[0, 0], [0, 4096], [4096, 4096], [4096, 0]],
            material: 1,
            flags: 0,
        }]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: vec![TexturePage::new(TextureArray {
            layers: 3,
            mips: mips.into(),
        })]
        .into(),
        biomes: CompiledBiomeAssets::diagnostic(),
        provenance: *crate::pinned_world_provenance(),
    }
}

/// An entity carrier with one original source; `seed` varies its identity.
pub fn synthetic_entity_blob(seed: u8) -> Box<[u8]> {
    crate::encode_entity_blob(&synthetic_entity_assets(seed)).unwrap()
}

/// Gives original tests a checked-carrier fixture before changing its authored descriptors.
pub fn synthetic_entity_assets(seed: u8) -> CompiledEntityAssets {
    CompiledEntityAssets {
        item_use_profiles: Box::new([]),
        seat_layouts: Box::new([]),
        interaction_traits: Box::new([]),
        source_manifest_sha256: manifest(),
        block_visual_count: 0,
        sources: vec![EntityAssetSource {
            path: "entity/allay.entity.json".into(),
            source_bytes: 1,
            source_sha256: [seed.wrapping_add(1); 32],
        }]
        .into(),
        symbols: vec![EntityAssetSymbol {
            kind: EntityAssetKind::Entity,
            identifier: "minecraft:allay".into(),
            source_index: 0,
            dependencies: Box::new([]),
            mount_equipment: crate::entity::mount::MountEquipment::Unresolved,
        }]
        .into(),
        geometries: Box::new([]),
        animation_clips: Box::new([]),
        animation_channels: Box::new([]),
        animation_keyframes: Box::new([]),
        molang_symbols: Box::new([]),
        molang_expressions: Box::new([]),
        molang_ops: Box::new([]),
        molang_collections: Box::new([]),
        molang_collection_items: Box::new([]),
        controllers: Box::new([]),
        controller_states: Box::new([]),
        controller_animations: Box::new([]),
        controller_transitions: Box::new([]),
        rig_bindings: Box::new([]),
        rig_geometries: Box::new([]),
        rig_animations: Box::new([]),
        clip_schedules: Box::new([]),
        rig_controllers: Box::new([]),
        item_visuals: Box::new([]),
        item_visual_aliases: Box::new([]),
        render: Default::default(),
    }
    .with_unresolved_item_use()
    .with_unresolved_seats()
    .with_unresolved_interactions()
}

/// Binds an original independent entity inventory to the admitted compatibility interactions.
pub fn synthetic_interaction_assets(identifier: &str) -> CompiledEntityAssets {
    let mut compiled = synthetic_entity_assets(1);
    compiled.symbols[0].identifier = identifier.into();
    let (source_bytes, source_sha256) = crate::interactions::source_identity();
    let mut sources = compiled.sources.into_vec();
    sources.push(EntityAssetSource {
        path: crate::interactions::SOURCE_PATH.into(),
        source_bytes,
        source_sha256,
    });
    compiled.sources = sources.into();
    compiled.interaction_traits = crate::interactions::compile(&compiled.symbols);
    compiled.with_unresolved_seats()
}

/// An atmosphere carrier with flat sun, moon and cloud textures.
pub fn synthetic_atmosphere_blob() -> Box<[u8]> {
    let textures = [
        (AtmosphereRole::Sun, "textures/environment/sun.png", 32, 32),
        (
            AtmosphereRole::MoonPhases,
            "textures/environment/moon_phases.png",
            128,
            64,
        ),
        (
            AtmosphereRole::Clouds,
            "textures/environment/clouds.png",
            256,
            256,
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (role, source_path, width, height))| {
        let rgba8 = vec![index as u8; (width * height * 4) as usize];
        AtmosphereTexture {
            role,
            source_path: source_path.into(),
            source_bytes: 1,
            source_sha256: [index as u8 + 1; 32],
            pixels_sha256: Sha256::digest(&rgba8).into(),
            width,
            height,
            rgba8: rgba8.into_boxed_slice(),
        }
    })
    .collect();
    crate::encode_atmosphere_blob(&CompiledAtmosphereAssets {
        source_manifest_sha256: manifest(),
        textures,
        biome_profiles: Box::new([]),
        fog_profiles: Box::new([]),
    })
    .unwrap()
}

/// Builds one original unsupported item identity independently from the use catalog.
pub fn synthetic_entity_assets_for_item_use() -> CompiledEntityAssets {
    let mut compiled = synthetic_entity_assets(1);
    compiled.item_visuals = Box::from([crate::ItemVisualDefinition {
        grip: crate::item::grip::ItemGrip::Unresolved,
        fuel: crate::item::fuel::ItemFuel::Unresolved,
        armour: crate::item::armour::ItemArmour::Unresolved,
        durability: crate::item::durability::ItemDurability::Unresolved,
        glint: crate::item::glint::ItemGlint::Unresolved,
        key: crate::ItemVisualKey {
            identifier: "fixture:unadmitted".into(),
            metadata: 0,
        },
        source: 0,
        route: crate::ItemVisualDefinitionRoute::Missing,
        first_person: crate::ItemDisplayTransform::identity(),
        third_person: crate::ItemDisplayTransform::identity(),
        dropped: crate::ItemDisplayTransform::identity(),
    }]);
    compiled.with_unresolved_item_use()
}

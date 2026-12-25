//! Synthetic base carriers whose textures an overlay can borrow.

use std::sync::Arc;

use assets::{BlockFlags, BlockVisual, ContributorRole, Material, RuntimeAssets, TextureRef};
use protocol::{CustomBlock, CustomBlockVisuals, CustomBlocks, CustomVisualComponents};

use super::{block, materials, view};
use crate::CompiledBlockOverlay;

/// A full-block furniture piece naming one texture on every face.
pub fn chair(name: &str, texture: &str) -> CustomBlock {
    block(
        name,
        1,
        CustomBlockVisuals {
            base: CustomVisualComponents {
                geometry: Some("minecraft:geometry.full_block".into()),
                materials: materials(texture),
                ..CustomVisualComponents::default()
            },
            ..CustomBlockVisuals::default()
        },
    )
}

/// Base carrier materials behind the vanilla keys: oak and lucky live on the
/// base page, so the overlay can borrow them when the server ships no raster.
/// Layer zero matches the diagnostic session base the tests apply onto.
pub fn base_materials() -> Vec<assets::Material> {
    vec![
        assets::Material::unvaried(),
        assets::Material {
            texture: assets::TextureRef::new(0, 0).unwrap(),
            ..assets::Material::unvaried()
        },
        assets::Material {
            texture: assets::TextureRef::new(0, 0).unwrap(),
            ..assets::Material::unvaried()
        },
    ]
}

/// Encodes static materials with enough base layers for every supplied reference.
pub fn base(materials: Vec<assets::Material>) -> RuntimeAssets {
    let diagnostic = RuntimeAssets::diagnostic();
    let last_page = materials
        .iter()
        .map(|material| material.texture.page())
        .max()
        .unwrap();
    let pages = (0..=last_page)
        .map(|page| {
            let layers = materials
                .iter()
                .filter(|material| material.texture.page() == page)
                .map(|material| material.texture.layer() + 1)
                .max()
                .unwrap_or(1);
            let mut texture = diagnostic.texture_array().clone();
            texture.layers = layers;
            for mip in &mut texture.mips {
                mip.rgba8 = mip.rgba8.repeat(layers as usize).into();
            }
            assets::TexturePage::new(texture)
        })
        .collect::<Vec<_>>();
    let compiled = assets::CompiledAssets {
        visuals: vec![BlockVisual::diagnostic(
            BlockFlags::empty(),
            ContributorRole::Primary,
        )]
        .into(),
        light_properties: vec![assets::LightProperties::OPAQUE_DARK].into(),
        hashed: Box::new([]),
        materials: materials.into(),
        model_templates: Box::new([]),
        model_quads: Box::new([]),
        animations: Box::new([]),
        animation_frames: Box::new([]),
        texture_pages: pages.into(),
        biomes: assets::CompiledBiomeAssets::diagnostic(),
        provenance: assets::BlobProvenance {
            source_manifest_sha256: [1; 32],
            block_registry_sha256: [2; 32],
            light_registry_sha256: [3; 32],
            biome_registry_sha256: [4; 32],
        },
    };
    RuntimeAssets::decode(&assets::encode_blob(&compiled).unwrap()).unwrap()
}

/// Keys for the base oak texture, absent from the server fixture.
pub fn oak_keys() -> assets::material_keys::MaterialKeys {
    assets::material_keys::MaterialKeys::from_entries([(1, "oak_planks")])
        .with_aliases([("oak_planks", "textures/blocks/oak_planks")])
}

/// Base keys for both an absent raster and one shipped by the server fixture.
pub(crate) fn keys() -> assets::material_keys::MaterialKeys {
    assets::material_keys::MaterialKeys::from_entries([(1, "oak_planks"), (2, "lucky")])
        .with_aliases([
            ("oak_planks", "textures/blocks/oak_planks"),
            ("lucky", "textures/blocks/lucky"),
        ])
}

/// Compiles both a server raster and a borrowed texture against a 1,600-layer base carrier.
pub fn multi_page() -> (Arc<RuntimeAssets>, CompiledBlockOverlay) {
    let base = Arc::new(base(vec![
        Material::unvaried(),
        Material {
            texture: TextureRef::new(1, 575).unwrap(),
            ..Material::unvaried()
        },
        Material {
            texture: TextureRef::new(1, 574).unwrap(),
            ..Material::unvaried()
        },
        Material {
            texture: TextureRef::new(0, assets::MAX_CARRIER_TEXTURE_LAYERS as u32 - 1).unwrap(),
            ..Material::unvaried()
        },
    ]));
    let keys = keys();
    let blocks = CustomBlocks {
        blocks: ["lucky", "oak_planks"]
            .into_iter()
            .enumerate()
            .map(|(index, texture)| {
                block(
                    &format!("test:block{index}"),
                    1,
                    CustomBlockVisuals {
                        base: CustomVisualComponents {
                            geometry: Some("minecraft:geometry.full_block".into()),
                            materials: materials(texture),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
            })
            .collect(),
        ..Default::default()
    };
    let compiled = crate::compile_block_overlay(
        &view(),
        &blocks,
        false,
        Some(&keys),
        assets::MAX_CARRIER_TEXTURE_LAYERS as u32,
        Some(&base),
    )
    .unwrap();
    (base, compiled)
}

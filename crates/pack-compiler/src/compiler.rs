use assets::facts::pack::PackTexture as T;
use assets::material_keys::MaterialKeys;
use pack_compile_input::image::{decode_static_texture, decode_texture, normalize_texture_tile};
use pack_compile_input::{
    PackSources, TextureKey, read_pack, resolve_texture_key, static_texture_path,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use assets::{
    Animation, AssetError, BiomeRegistryRecord, BlockFlags, BlockVisual, CompiledAssets,
    CompiledBiomeAssets, ContributorRole, DIAGNOSTIC_MATERIAL, LightProperties,
    MATERIAL_FLAG_ALPHA_BLEND, MATERIAL_FLAG_ALPHA_CUTOUT, MATERIAL_FLAG_BIRCH_FOLIAGE,
    MATERIAL_FLAG_DRY_FOLIAGE, MATERIAL_FLAG_EVERGREEN_FOLIAGE, MATERIAL_FLAG_FOLIAGE_TINT,
    MATERIAL_FLAG_GRASS_TINT, MATERIAL_FLAG_LIQUID_DEPTH_WRITE, MATERIAL_FLAG_OVERLAY_MASK,
    MATERIAL_FLAG_WATER_TINT, MAX_CARRIER_TEXTURE_LAYERS, MAX_MATERIALS, MODEL_QUAD_FLAG_FACE_MASK,
    MODEL_QUAD_FLAG_TWO_SIDED, MODEL_TEMPLATE_FLAG_COMPOUND_NEXT, MODEL_TEMPLATE_FLAG_FENCE_NETHER,
    MODEL_TEMPLATE_FLAG_FENCE_WOOD, MODEL_TEMPLATE_FLAG_GATE_AXIS_X,
    MODEL_TEMPLATE_FLAG_GATE_AXIS_Z, MODEL_TEMPLATE_FLAG_KELP, MODEL_TEMPLATE_FLAG_PANE,
    MODEL_TEMPLATE_FLAG_STAIR, MODEL_TEMPLATE_FLAG_TRANSPARENT_CUBE, MODEL_TEMPLATE_FLAG_WALL,
    Material, ModelFamily, ModelQuad, ModelStateField, ModelTemplate, NO_ANIMATION, RegistryRecord,
    TextureArray, TexturePage, TextureRef, VisualKind, VisualSupport,
};

use {
    crate::{
        AnimationInventory,
        animation::{
            AnimationLimits, AnimationPlan, DecodedImage, compile_animation_plan,
            compile_animation_plan_selected,
        },
        compile_biome_assets,
    },
    assets::BlockFace,
};

mod classification;
mod descriptors;
mod destroy_facts;
mod leaf_mips;
mod lily_pad_textures;
mod material_facts;
mod material_keys;
mod materials;
use materials::compile_materials;
mod pack_bindings;
mod seasonal_leaves;
mod sheet_regions;
mod sheet_tiles;
mod variations;
mod visuals;

use classification::{
    aquatic_cross_faces, canonical_state_str, canonical_state_u32, cross_texture_face,
    cutout_model_tint_flags, is_aquatic_cross, is_button, is_carpet, is_chain, is_clear_glass_cube,
    is_copper_grate, is_copper_grate_name, is_cross_visual, is_crystal, is_cutout_model_visual,
    is_door, is_fence, is_flowerbed, is_gate, is_kelp, is_ladder, is_liquid, is_model_visual,
    is_multiface, is_ordinary_stained_glass_name, is_pale_moss_carpet, is_pane, is_pressure_plate,
    is_rail, is_sign, is_slab, is_stained_glass_cube, is_stair, is_supported_liquid,
    is_terrestrial_cross, is_torch, is_translucent_cube, is_trapdoor, is_vine, is_wall,
    leaf_tint_flags, liquid_material_flags, record_has_deferred_material, source_is_deferred,
    translucent_cube_material_flags,
};
use descriptors::descriptor_for;

use visuals::{
    bee_housing::{
        bee_housing_inventory_is_exact, bee_housing_material_descriptors, exact_bee_housing_state,
        is_bee_housing_name, is_bee_housing_record,
    },
    bookshelf::{
        chiseled_bookshelf_inventory_is_exact, chiseled_bookshelf_material_descriptors,
        chiseled_bookshelf_quads, exact_chiseled_bookshelf_state, is_chiseled_bookshelf_name,
        is_chiseled_bookshelf_record,
    },
    cactus::{
        cactus_inventory_is_exact, cactus_material_descriptors, cactus_quads, is_cactus_name,
        is_cactus_record,
    },
    cake::{
        cake_inventory_is_exact, cake_material_descriptors, cake_source_alpha_is_exact,
        exact_cake_bite, is_cake_name, is_cake_record,
    },
    dispatcher::{CompileRuleResult, ExactAdmissions, compile_visuals},
    farmland::{
        exact_farmland_moisture, farmland_inventory_is_exact, farmland_material_descriptors,
        farmland_source_alpha_is_exact, is_farmland_name, is_farmland_record,
    },
    flowerbed::flowerbed_quads,
    geometry::cuboid_quads,
    mineral_cubes::{
        is_mineral_cube_name, is_mineral_cube_record, mineral_cube_inventory_is_exact,
        mineral_cube_material_descriptor, mineral_cube_sources_are_exact,
    },
    multiface::multiface_quads,
    named_blocks::named_block_material_flags,
    resin_clump::{
        is_resin_clump, is_resin_clump_name, is_resin_clump_record, resin_clump_inventory_is_exact,
        resin_clump_material_descriptor,
    },
    selector_alias::{
        is_selector_alias_cube_name, is_selector_alias_cube_record,
        selector_alias_cube_inventory_is_exact, selector_alias_cube_material_descriptors,
    },
    vine::vine_quads,
};

const MAX_VISUALS: usize = 65_536;

/// Registry wire protocol whose stamped fallback inventory backs
/// [`compile_pack`]. Library-level compilation without a header-derived
/// protocol can only bind the pinned legacy inventory; production compiles
/// pass the block registry's own protocol through
/// [`compile_pack_with_biomes`].
const LEGACY_REGISTRY_PROTOCOL: u32 = 1001;

/// Complete placeholder identity embedded by library-level compilation. The
/// `assetc compile` command overwrites this with the exact canonical manifest
/// and registry input hashes before encoding; decode rejects incomplete
/// identity and startup rejects carriers still carrying these bytes, so the
/// placeholder can never reach gameplay or claim a real source pin.
const UNBOUND_PROVENANCE: assets::BlobProvenance = assets::BlobProvenance {
    source_manifest_sha256: [0xA5; 32],
    block_registry_sha256: [0x5A; 32],
    light_registry_sha256: [0xC3; 32],
    biome_registry_sha256: [0x3C; 32],
};

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Descriptor {
    path: Box<str>,
    texture_key: Box<str>,
    flags: u32,
    state_variant: u32,
    /// An explicit state selector; missing animations use the source's first frame.
    flipbook_selector: Option<(u32, u32)>,
}

type CompiledMaterials = (Box<[Material]>, BTreeMap<Descriptor, u32>);
type CompiledVisuals = (
    Box<[BlockVisual]>,
    Box<[(u32, u32)]>,
    Box<[ModelTemplate]>,
    Box<[ModelQuad]>,
);
type CompiledAnimations = (Box<[Animation]>, Box<[TextureRef]>);

/// Compiles the cube-geometry subset of a bounded Bedrock resource pack
/// against the legacy protocol-1001 fallback inventory.
pub fn compile_pack(
    root: &Path,
    records: &[RegistryRecord],
    light_properties: &[LightProperties],
) -> Result<CompiledAssets, AssetError> {
    compile_pack_inner(
        root,
        records,
        light_properties,
        CompiledBiomeAssets::diagnostic(),
        LEGACY_REGISTRY_PROTOCOL,
    )
    .map(|(compiled, _)| compiled)
}

/// Compiles the complete v3 block and biome asset set, consuming the
/// provisional fallback inventory stamped for the block registry's own
/// header-derived wire protocol.
pub fn compile_pack_with_biomes(
    root: &Path,
    behavior_pack: &Path,
    records: &[RegistryRecord],
    biome_registry: &[BiomeRegistryRecord],
    light_properties: &[LightProperties],
    registry_protocol: u32,
) -> Result<CompiledAssets, AssetError> {
    compile_pack_with_material_keys(
        root,
        behavior_pack,
        records,
        biome_registry,
        light_properties,
        registry_protocol,
    )
    .map(|(compiled, _)| compiled)
}

/// Like [`compile_pack_with_biomes`], also returning each material's source
/// terrain texture key so a session can retexture vanilla blocks.
pub fn compile_pack_with_material_keys(
    root: &Path,
    behavior_pack: &Path,
    records: &[RegistryRecord],
    biome_registry: &[BiomeRegistryRecord],
    light_properties: &[LightProperties],
    registry_protocol: u32,
) -> Result<(CompiledAssets, MaterialKeys), AssetError> {
    let biomes = compile_biome_assets(root, behavior_pack, biome_registry)?;
    let pack = pack_compile_input::pack::read_pack_with_behavior(root, behavior_pack, records)?;
    compile_pack_sources(
        root,
        pack,
        records,
        light_properties,
        biomes,
        registry_protocol,
    )
}

/// Reads and compiles a bounded animation staging plan without changing the
/// runtime asset schema or installing animation layers into [`CompiledAssets`].
pub fn inspect_animation_inventory(
    root: &Path,
    max_layers_per_page: u32,
    max_pages: u32,
) -> Result<AnimationInventory, AssetError> {
    let pack = read_pack(root)?;
    let mut source_paths = pack
        .terrain
        .source_paths()
        .chain(
            pack.flipbooks
                .iter()
                .map(|flipbook| flipbook.texture_path.as_ref()),
        )
        .map(Box::<str>::from)
        .collect::<BTreeSet<_>>();
    let mut decoded_images = Vec::with_capacity(source_paths.len());
    for source_path in std::mem::take(&mut source_paths) {
        let path = static_texture_path(root, &source_path, &source_path)?;
        if !path.try_exists().map_err(|source| AssetError::TextureIo {
            key: source_path.clone(),
            path: path.clone(),
            source,
        })? {
            continue;
        }
        let decoded = decode_texture(&path, &source_path)?;
        decoded_images.push(DecodedImage {
            source_path,
            width: decoded.width,
            height: decoded.height,
            rgba8: decoded.rgba8,
        });
    }
    let plan = compile_animation_plan(
        &pack,
        &decoded_images,
        AnimationLimits {
            max_layers_per_page,
            max_pages,
        },
    )?;
    Ok(plan.inventory)
}

fn compile_pack_inner(
    root: &Path,
    records: &[RegistryRecord],
    light_properties: &[LightProperties],
    biomes: CompiledBiomeAssets,
    registry_protocol: u32,
) -> Result<(CompiledAssets, MaterialKeys), AssetError> {
    let pack = read_pack(root)?;
    compile_pack_sources(
        root,
        pack,
        records,
        light_properties,
        biomes,
        registry_protocol,
    )
}

/// Compiles already admitted resource and behavior inputs through one material/model pipeline.
fn compile_pack_sources(
    root: &Path,
    pack: PackSources,
    records: &[RegistryRecord],
    light_properties: &[LightProperties],
    biomes: CompiledBiomeAssets,
    registry_protocol: u32,
) -> Result<(CompiledAssets, MaterialKeys), AssetError> {
    validate_records(records)?;
    let fallback = visuals::fallback::inventory(registry_protocol)?;

    let admit_chiseled_bookshelves = chiseled_bookshelf_inventory_is_exact(records);
    let admit_mineral_cubes = mineral_cube_inventory_is_exact(records)
        && mineral_cube_sources_are_exact(root, &pack, records);
    let admit_resin_clumps = resin_clump_inventory_is_exact(records);
    let admit_selector_alias_cubes = selector_alias_cube_inventory_is_exact(records);
    let admit_cacti = cactus_inventory_is_exact(records);
    let admit_cakes = cake_inventory_is_exact(records) && cake_source_alpha_is_exact(root, &pack);
    let admit_farmland =
        farmland_inventory_is_exact(records) && farmland_source_alpha_is_exact(root, &pack);
    let admit_bee_housing = bee_housing_inventory_is_exact(records);

    let mut descriptor_keys = BTreeMap::<Descriptor, Box<str>>::new();
    if records.iter().any(|record| {
        assets::facts::block_render_fact(&record.name).kind == assets::facts::BlockRenderKind::Grass
    }) && let Some((descriptor, key)) = visuals::snowy_grass::material_descriptor(&pack)
    {
        descriptor_keys.insert(descriptor, key);
    }
    let mut fallback_descriptors = BTreeSet::<Descriptor>::new();
    for record in records.iter().filter(|record| {
        if visuals::hollow_containers::is_name(&record.name) {
            return true;
        }
        if is_mineral_cube_name(&record.name) {
            return (admit_mineral_cubes && is_mineral_cube_record(record))
                || fallback.contains(record);
        }
        if is_selector_alias_cube_name(&record.name) {
            return (admit_selector_alias_cubes && is_selector_alias_cube_record(record))
                || fallback.contains(record);
        }
        if is_resin_clump_name(&record.name) {
            return (admit_resin_clumps && is_resin_clump_record(record))
                || fallback.contains(record);
        }
        if is_chiseled_bookshelf_name(&record.name) {
            return (admit_chiseled_bookshelves && is_chiseled_bookshelf_record(record))
                || fallback.contains(record);
        }
        if is_cactus_name(&record.name) {
            return (admit_cacti && is_cactus_record(record)) || fallback.contains(record);
        }
        if is_cake_name(&record.name) {
            return (admit_cakes && is_cake_record(record)) || fallback.contains(record);
        }
        if is_farmland_name(&record.name) {
            return (admit_farmland && is_farmland_record(record)) || fallback.contains(record);
        }
        if is_bee_housing_name(&record.name) {
            return (admit_bee_housing && is_bee_housing_record(record))
                || fallback.contains(record);
        }
        (record.flags.contains(BlockFlags::CUBE_GEOMETRY)
            && !record_has_deferred_material(&pack, record))
            || is_model_visual(record)
            || is_liquid(record)
            || matches!(
                assets::facts::block_render_fact(&record.name).variant,
                Some(assets::facts::BlockModelVariant::Chest(_))
            )
            || assets::facts::block_render_fact(&record.name).kind
                == assets::facts::BlockRenderKind::EnchantingTable
            || visuals::literal::is_literal_cube(record)
            || visuals::literal::terrain_marker(record).is_some()
            || visuals::bubble_column::is_record(record)
            || visuals::beacon::is_record(record)
            || visuals::cube::is_hash_only(record)
            || fallback.contains(record)
    }) {
        if visuals::beacon::is_record(record) {
            if let Some(descriptors) = visuals::beacon::descriptors(&pack, record) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if visuals::icicle::is_record(record) {
            if let Some(descriptors) = visuals::icicle::material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if visuals::hollow_containers::is_name(&record.name) {
            if let Some(descriptors) = visuals::hollow_containers::descriptors(&pack, record) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if visuals::candle_cake::is_record(record) || visuals::candle::is_record(record) {
            let descriptors = if visuals::candle::is_record(record) {
                visuals::candle::descriptors(&pack, record)
            } else {
                visuals::candle_cake::descriptors(&pack, record)
            };
            for (descriptor, key) in descriptors.into_iter().flatten() {
                descriptor_keys.insert(descriptor, key);
            }
            continue;
        }
        if visuals::end_portal_frame::is_record(record)
            && let Some((descriptor, key)) =
                visuals::end_portal_frame::eye_descriptor(&pack, record)
        {
            descriptor_keys.insert(descriptor, key);
        }
        if visuals::lever::is_record(record)
            && let Some((descriptor, key)) = visuals::lever::base_descriptor(&pack, record)
        {
            descriptor_keys.insert(descriptor, key);
        }
        if visuals::dried_ghast::is_record(record)
            && let Some((descriptor, key)) =
                visuals::dried_ghast::tentacle_descriptor(&pack, record)
        {
            descriptor_keys.insert(descriptor, key);
        }
        if visuals::sculk::is_record(record)
            && let Some((descriptor, key)) = visuals::sculk::attachment_descriptor(&pack, record)
        {
            descriptor_keys.insert(descriptor, key);
        }
        if fallback.contains(record) {
            for face in BlockFace::ALL {
                if let Some((descriptor, key)) = descriptor_for(fallback, &pack, record, face) {
                    fallback_descriptors.insert(descriptor.clone());
                    descriptor_keys
                        .entry(descriptor)
                        .and_modify(|current| {
                            if key.as_ref() < current.as_ref() {
                                *current = key.clone();
                            }
                        })
                        .or_insert(key);
                }
            }
            continue;
        }
        if admit_mineral_cubes && is_mineral_cube_record(record) {
            if let Some((descriptor, key)) = mineral_cube_material_descriptor(&pack, record) {
                descriptor_keys.insert(descriptor, key);
            }
            continue;
        }
        if admit_selector_alias_cubes && is_selector_alias_cube_record(record) {
            if let Some(descriptors) = selector_alias_cube_material_descriptors(&pack, record) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if admit_resin_clumps && is_resin_clump_record(record) {
            if let Some((descriptor, key)) = resin_clump_material_descriptor(&pack) {
                descriptor_keys.insert(descriptor, key);
            }
            continue;
        }
        if admit_chiseled_bookshelves && is_chiseled_bookshelf_record(record) {
            if let Some(descriptors) = chiseled_bookshelf_material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if admit_cacti && is_cactus_record(record) {
            if let Some(descriptors) = cactus_material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if admit_cakes && is_cake_record(record) {
            if let Some(descriptors) = cake_material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if admit_farmland && is_farmland_record(record) {
            if let Some(descriptors) = farmland_material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if admit_bee_housing && is_bee_housing_record(record) {
            if let Some(descriptors) = bee_housing_material_descriptors(&pack) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if visuals::bubble_column::is_record(record) {
            if let Some(descriptors) = visuals::bubble_column::material_descriptors(&pack, record) {
                for (descriptor, key) in descriptors {
                    descriptor_keys.insert(descriptor, key);
                }
            }
            continue;
        }
        if is_flowerbed(record) {
            if let Some(descriptors) = flowerbed_material_descriptors(&pack, record) {
                for (descriptor, key) in descriptors {
                    descriptor_keys
                        .entry(descriptor)
                        .and_modify(|current| {
                            if key.as_ref() < current.as_ref() {
                                *current = key.clone();
                            }
                        })
                        .or_insert(key);
                }
            }
            continue;
        }
        if is_pale_moss_carpet(record)
            && let Some(descriptors) = pale_moss_carpet_side_material_descriptors(&pack)
        {
            for (descriptor, key) in descriptors {
                descriptor_keys
                    .entry(descriptor)
                    .and_modify(|current| {
                        if key.as_ref() < current.as_ref() {
                            *current = key.clone();
                        }
                    })
                    .or_insert(key);
            }
        }
        let aquatic_faces;
        let faces: &[BlockFace] = if is_kelp(record)
            || visuals::stem::is_record(record)
            || visuals::pitcher_crop::is_record(record)
            || is_liquid(record)
            || visuals::fire::is_record(record)
            || visuals::potted_plants::is_record(record)
            || visuals::sunflower::is_record(record)
        {
            &BlockFace::ALL
        } else if is_aquatic_cross(record) {
            aquatic_faces = aquatic_cross_faces(record).unwrap_or([BlockFace::Up; 2]);
            &aquatic_faces
        } else if is_terrestrial_cross(record) {
            &[cross_texture_face(record)]
        } else {
            &BlockFace::ALL
        };
        for &face in faces {
            if let Some((descriptor, key)) = descriptor_for(fallback, &pack, record, face) {
                descriptor_keys
                    .entry(descriptor)
                    .and_modify(|current| {
                        if key.as_ref() < current.as_ref() {
                            *current = key.clone();
                        }
                    })
                    .or_insert(key);
            }
        }
    }

    let variation_groups = variations::expand(&pack, &mut descriptor_keys);
    let (animation_plan, alpha_paths) =
        compile_runtime_animation_plan(root, &pack, &descriptor_keys, &fallback_descriptors)?;
    let texture_pages = animation_plan_pages(&animation_plan)?;
    let (animations, animation_frames) = runtime_animation_tables(&animation_plan)?;
    let (materials, material_by_descriptor) =
        compile_materials(&descriptor_keys, &animation_plan, &alpha_paths)?;
    let (materials, material_by_descriptor) =
        variations::install(materials, material_by_descriptor, variation_groups)?;
    let material_keys =
        material_keys::build(&pack, &material_by_descriptor, &materials, &animations);
    let vanilla_fallback_material =
        visuals::fallback::neutral_material(fallback, records, &pack, &material_by_descriptor)?;
    let sheet_tiles = sheet_tiles::plan(
        sheet_tiles::Inputs {
            root,
            pack: &pack,
            records,
            fallback,
            descriptors: &material_by_descriptor,
        },
        &materials,
    )?;
    let (visuals, hashed, mut model_templates, mut model_quads) = compile_visuals(
        records,
        &pack,
        &material_by_descriptor,
        vanilla_fallback_material,
        fallback,
        &sheet_tiles,
        ExactAdmissions {
            mineral_cubes: admit_mineral_cubes,
            chiseled_bookshelves: admit_chiseled_bookshelves,
            resin_clumps: admit_resin_clumps,
            selector_alias_cubes: admit_selector_alias_cubes,
            cacti: admit_cacti,
            cakes: admit_cakes,
            farmland: admit_farmland,
            bee_housing: admit_bee_housing,
        },
    )?;
    let mut materials = materials.into_vec();
    let mut visuals = visuals.into_vec();
    material_facts::install(records, &mut visuals, registry_protocol)?;
    destroy_facts::install(records, &mut visuals, registry_protocol)?;
    let lily_pad_textures::Installed {
        pages: texture_pages,
        material_keys: lily_pad_keys,
        fixed_tints: lily_pad_tints,
    } = lily_pad_textures::install(
        lily_pad_textures::Inputs {
            pack: &pack,
            records,
            fallback,
            descriptors: &material_by_descriptor,
            templates: &model_templates,
        },
        &mut materials,
        &mut visuals,
        &mut model_quads,
        texture_pages.into_vec(),
    )?;
    let seasonal_copies =
        seasonal_leaves::install(records, &pack.blocks, &mut visuals, &mut materials)?;
    let leaf_mips::CompiledLeafTextures {
        pages: texture_pages,
        animations,
        frames: animation_frames,
    } = leaf_mips::install(&mut materials, texture_pages, animations, animation_frames)?;
    // The required copies above are done, so these optional layers only take what they left.
    let mut texture_pages = texture_pages.into_vec();
    sheet_tiles.install(
        &mut materials,
        &mut texture_pages,
        &visuals,
        &mut model_templates,
        &mut model_quads,
    )?;
    let texture_pages = texture_pages.into_boxed_slice();
    // World leaf selectors retain their original terrain keys even though their
    // native mip chains are separate from carried/shared texture pixels.
    let material_keys = material_keys::extend(
        material_keys,
        &lily_pad_keys,
        lily_pad_tints,
        &seasonal_copies,
    );
    let material_keys = pack_bindings::retain(
        material_keys,
        (&pack, root),
        &material_by_descriptor,
        &materials,
        (records, &visuals),
        &lily_pad_keys,
        &seasonal_copies,
    )?;
    if light_properties.len() != visuals.len() {
        return Err(AssetError::InvalidCompiledAssets {
            detail: "light-property count does not match sequential visual span".into(),
        });
    }

    Ok((
        CompiledAssets {
            visuals: visuals.into_boxed_slice(),
            light_properties: light_properties.into(),
            hashed,
            materials: materials.into_boxed_slice(),
            model_templates,
            model_quads,
            animations,
            animation_frames,
            texture_pages,
            biomes,
            provenance: UNBOUND_PROVENANCE,
        },
        material_keys,
    ))
}

fn validate_records(records: &[RegistryRecord]) -> Result<(), AssetError> {
    if records.len() > MAX_VISUALS {
        return Err(AssetError::TooManyRegistryRecords {
            count: records.len(),
            max: MAX_VISUALS,
        });
    }

    let mut sequential = BTreeSet::new();
    let mut hashes = BTreeSet::new();
    for record in records {
        let flags_are_valid =
            BlockFlags::from_bits(record.flags.bits()).is_some_and(BlockFlags::has_valid_semantics);
        if !flags_are_valid {
            return Err(AssetError::InvalidCompiledAssets {
                detail: format!(
                    "registry record {} has invalid block flags {:#04x}",
                    record.sequential_id,
                    record.flags.bits()
                )
                .into(),
            });
        }
        if record.sequential_id as usize >= MAX_VISUALS {
            return Err(AssetError::SequentialIdOutOfRange {
                id: record.sequential_id,
                max: MAX_VISUALS - 1,
            });
        }
        if !sequential.insert(record.sequential_id) {
            return Err(AssetError::DuplicateSequentialId(record.sequential_id));
        }
        if !hashes.insert(record.network_hash) {
            return Err(AssetError::DuplicateNetworkHash(record.network_hash));
        }
    }
    Ok(())
}

/// Resolves untinted petals and grass-tinted stems from the pack's ordered texture pair.
fn flowerbed_material_descriptors(
    pack: &PackSources,
    record: &RegistryRecord,
) -> Option<[(Descriptor, Box<str>); 2]> {
    let TextureKey { key, uv_rotation } =
        resolve_texture_key(&pack.blocks, record, BlockFace::Down);
    let key = key?;
    let flags = (uv_rotation) | MATERIAL_FLAG_ALPHA_CUTOUT;
    let paths = pack.terrain.get_exact_pair(&key)?;
    Some(std::array::from_fn(|index| {
        let path = paths[index];
        (
            Descriptor {
                state_variant: index as u32,
                flipbook_selector: None,
                path: path.into(),
                texture_key: key.clone(),
                flags: flags
                    | if index == 1 {
                        MATERIAL_FLAG_GRASS_TINT
                    } else {
                        0
                    },
            },
            key.clone(),
        )
    }))
}

fn pale_moss_carpet_side_material_descriptors(
    pack: &PackSources,
) -> Option<[(Descriptor, Box<str>); 2]> {
    let key: Box<str> = T::PaleMossCarpetSide.key().into();
    let paths = pack.terrain.get_exact_pair(&key)?;
    Some(std::array::from_fn(|index| {
        let path = paths[index];
        (
            Descriptor {
                state_variant: index as u32,
                flipbook_selector: None,
                path: path.into(),
                texture_key: key.clone(),
                flags: MATERIAL_FLAG_ALPHA_CUTOUT,
            },
            key.clone(),
        )
    }))
}

fn compile_runtime_animation_plan(
    root: &Path,
    pack: &PackSources,
    descriptor_keys: &BTreeMap<Descriptor, Box<str>>,
    fallback_descriptors: &BTreeSet<Descriptor>,
) -> Result<(AnimationPlan, BTreeSet<Box<str>>), AssetError> {
    let referenced_paths = descriptor_keys
        .keys()
        .map(|descriptor| descriptor.path.clone())
        .collect::<BTreeSet<_>>();
    let selected_atlas_tiles = pack
        .flipbooks
        .iter()
        .filter(|flipbook| {
            descriptor_keys
                .values()
                .any(|key| flipbook.atlas_tile.as_ref() == key.as_ref())
                || referenced_paths.contains(&flipbook.texture_path)
        })
        .map(|flipbook| flipbook.atlas_tile.clone())
        .collect::<BTreeSet<_>>();
    let animation_paths = pack
        .flipbooks
        .iter()
        .filter(|flipbook| selected_atlas_tiles.contains(&flipbook.atlas_tile))
        .map(|flipbook| flipbook.texture_path.clone())
        .collect::<BTreeSet<_>>();
    let mut decoded_images = Vec::new();
    let mut decoded_paths = BTreeSet::new();
    let mut alpha_paths = BTreeSet::new();
    for descriptor in descriptor_keys
        .keys()
        .filter(|descriptor| !animation_paths.contains(&descriptor.path))
    {
        if !decoded_paths.insert(descriptor.path.clone()) {
            continue;
        }
        let source_path = descriptor.path.clone();
        let key = descriptor_keys
            .iter()
            .filter(|(candidate, _)| candidate.path == source_path)
            .map(|(_, key)| key)
            .min()
            .expect("descriptor path has a source key");
        let fallback_only = descriptor_keys
            .keys()
            .filter(|candidate| candidate.path == source_path)
            .all(|candidate| fallback_descriptors.contains(candidate));
        let path = static_texture_path(root, &source_path, key)?;
        let mut decoded = decode_texture(&path, key)?;
        if descriptor.flipbook_selector.is_some()
            && descriptor_keys
                .keys()
                .filter(|candidate| candidate.path == source_path)
                .all(|candidate| candidate.flipbook_selector.is_some())
        {
            pack_compile_input::image::retain_first_strip_frame(&mut decoded);
        }
        if decoded.width != decoded.height {
            if fallback_only {
                continue;
            }
            return Err(AssetError::WrongTextureDimensions {
                key: key.clone(),
                path,
                width: decoded.width,
                height: decoded.height,
            });
        }
        let rgba8 = match normalize_texture_tile(decoded.rgba8, decoded.width, &source_path) {
            Ok(rgba8) => rgba8,
            Err(_) if fallback_only => continue,
            Err(error) => return Err(error),
        };
        let has_alpha = rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != u8::MAX);
        let supports_alpha = descriptor_keys
            .keys()
            .filter(|candidate| candidate.path == source_path)
            .any(descriptor_supports_alpha);
        if has_alpha && !supports_alpha {
            continue;
        }
        if has_alpha {
            alpha_paths.insert(source_path.clone());
        }
        decoded_images.push(DecodedImage {
            source_path,
            width: assets::TILE_SIZE,
            height: assets::TILE_SIZE,
            rgba8,
        });
    }
    for source_path in animation_paths {
        if !decoded_paths.insert(source_path.clone()) {
            continue;
        }
        let path = static_texture_path(root, &source_path, &source_path)?;
        let decoded = decode_texture(&path, &source_path)?;
        if decoded
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| pixel[3] != u8::MAX)
        {
            alpha_paths.insert(source_path.clone());
        }
        decoded_images.push(DecodedImage {
            source_path,
            width: decoded.width,
            height: decoded.height,
            rgba8: decoded.rgba8,
        });
    }
    let overlay_mask_paths = descriptor_keys
        .keys()
        .filter(|descriptor| descriptor.flags & MATERIAL_FLAG_OVERLAY_MASK != 0)
        .map(|descriptor| descriptor.path.clone())
        .collect::<BTreeSet<_>>();
    let plan = compile_animation_plan_selected(
        pack,
        &decoded_images,
        AnimationLimits {
            max_layers_per_page: MAX_CARRIER_TEXTURE_LAYERS as u32,
            max_pages: assets::MAX_CARRIER_TEXTURE_PAGES as u32,
        },
        Some(&selected_atlas_tiles),
        &overlay_mask_paths,
    )?;
    Ok((plan, alpha_paths))
}

fn descriptor_supports_alpha(descriptor: &Descriptor) -> bool {
    // Bamboo gates and the beacon's shell/core are reviewed vanilla records
    // whose source alpha is consumed by their existing generated routes.
    descriptor.flags
        & (MATERIAL_FLAG_ALPHA_BLEND
            | MATERIAL_FLAG_ALPHA_CUTOUT
            | MATERIAL_FLAG_OVERLAY_MASK
            | MATERIAL_FLAG_LIQUID_DEPTH_WRITE)
        != 0
        || assets::facts::pack::rules().supports_alpha(&descriptor.texture_key)
}

fn animation_plan_pages(plan: &AnimationPlan) -> Result<Box<[TexturePage]>, AssetError> {
    let mut pages = Vec::new();
    for chunk in plan.layers.chunks(MAX_CARRIER_TEXTURE_LAYERS) {
        let mut mips = Vec::with_capacity(assets::MIP_COUNT as usize);
        for level in 0..assets::MIP_COUNT as usize {
            let size = assets::TILE_SIZE >> level;
            let mut rgba8 = Vec::new();
            for layer in chunk {
                let mip =
                    layer
                        .mips
                        .get(level)
                        .ok_or_else(|| AssetError::InvalidCompiledAssets {
                            detail: "animation layer has a noncanonical mip count".into(),
                        })?;
                if mip.size != size {
                    return Err(AssetError::InvalidCompiledAssets {
                        detail: "animation layer has a noncanonical mip size".into(),
                    });
                }
                rgba8.extend_from_slice(&mip.rgba8);
            }
            mips.push(assets::TextureMip {
                size,
                rgba8: rgba8.into_boxed_slice(),
            });
        }
        pages.push(TexturePage::new(TextureArray {
            layers: u32::try_from(chunk.len()).map_err(|_| AssetError::BlobSizeOverflow {
                section: "texture page layers",
            })?,
            mips: mips.into(),
        }));
    }
    Ok(pages.into_boxed_slice())
}

fn runtime_animation_tables(plan: &AnimationPlan) -> Result<CompiledAnimations, AssetError> {
    let animations = plan
        .animations
        .iter()
        .map(|source| Animation {
            frame_start: source.frame_start,
            frame_count: source.frame_count,
            ticks_per_frame: source.ticks_per_frame,
            atlas_index: source.atlas_index,
            atlas_tile_variant: source.atlas_tile_variant,
            replicate: source.replicate,
            flags: u32::from(source.blend_frames),
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
    Ok((animations, plan.frames.clone()))
}

#[cfg(test)]
#[path = "compiler/tests.rs"]
pub(crate) mod tests;

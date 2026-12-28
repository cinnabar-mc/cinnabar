//! In-memory entity compile for a server pack's client entity families. Unlike the
//! vanilla carrier build it is lenient per file: an unparsable or oversized
//! source is skipped and counted, and items and equipment are not compiled.

use super::*;
use rayon::iter::{IntoParallelIterator, IntoParallelRefMutIterator, ParallelIterator};

mod prepared;
use prepared::{PreparedFile, Skip};

#[cfg(test)]
thread_local! {
    static SOURCE_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ASSEMBLY_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Sources one pack may contribute before the rest are ignored.
pub const MAX_PACK_ENTITY_SOURCES: usize =
    assets::MAX_ENTITY_ASSET_SOURCES - super::policy_sources::SOURCE_COUNT;
/// Total source bytes one pack may contribute before the rest are ignored.
pub const MAX_PACK_ENTITY_BYTES: usize = 128 * 1024 * 1024;

/// Admission limits shared by the first compile and every isolation attempt.
#[derive(Clone, Copy)]
struct SourceBudget {
    count: usize,
    bytes: usize,
}

impl Default for SourceBudget {
    /// Reserves built-in source records before admitting pack files.
    fn default() -> Self {
        let policy_bytes = super::policy_sources::records()
            .map(|source| source.source_bytes as usize)
            .sum();
        Self {
            count: MAX_PACK_ENTITY_SOURCES,
            bytes: MAX_PACK_ENTITY_BYTES
                .min(assets::MAX_ENTITY_TOTAL_SOURCE_BYTES)
                .saturating_sub(policy_bytes),
        }
    }
}

/// Counted reasons pack sources were left out of the catalog.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct EntityPackSkips {
    pub oversized: u32,
    pub unparsable: u32,
    /// Sources past the count or byte bound.
    pub over_budget: u32,
    /// Files dropped because the pack failed to compile with them and succeeded without.
    pub isolated: u32,
    /// Materials past their declaration or definition bounds, drawn as layers without one.
    pub unresolved_materials: u32,
    /// Attachables whose description could not be read into a binding.
    pub unusable_attachables: u32,
}

/// A pack's entity catalog. Symbols a pack shares with vanilla resolve as
/// external within it, so rigs that depend on vanilla clips are attributed in
/// `reference_outcomes` rather than compiled.
#[derive(Debug)]
pub struct EntityPackCompilation {
    pub assets: CompiledEntityAssets,
    pub reference_outcomes: Box<[CompileReferenceOutcome<u32>]>,
    /// Attachable bindings for the pack's items, geometry and texture resolved within it.
    pub equipment_bindings: Box<[EquipmentBinding]>,
    pub skipped: EntityPackSkips,
    /// Counted entity material behaviour the client skips, ignores or approximates.
    pub material_diagnostics: assets::EntityMaterialDiagnostics,
    /// How each material actors draw was declared and draws.
    pub material_provenance: Box<[assets::entity::material_report::EntityMaterialProvenance]>,
    /// Retained source bytes by pack-relative path, for consumers that read rasters.
    pub payloads: BTreeMap<Box<str>, Box<[u8]>>,
}

/// Whether a pack file feeds the entity catalog: definition JSON, geometry anywhere under
/// `models/`, pack-relative rasters selected by the collector, and the entity material list and
/// files.
fn in_families(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension);
    let json = extension == Some("json");
    let raster = matches!(extension, Some("png" | "tga"));
    let material = super::materials::is_material_source(path)
        || path == super::materials::extension::MATERIAL_BINDINGS_PATH;
    (json
        && [
            "entity/",
            "models/",
            "animations/",
            "animation_controllers/",
            "render_controllers/",
            "attachables/",
        ]
        .iter()
        .any(|prefix| path.starts_with(prefix)))
        || raster
        || (path.starts_with("textures/") && json && path.contains("/entity/"))
        || material
}

/// Geometry is keyed by identifier, so a file outside `models/entity/` is filed under it.
fn canonical_path(path: Box<str>) -> Box<str> {
    match path.strip_prefix("models/") {
        Some(rest) if path.ends_with(".json") && !path.starts_with("models/entity/") => {
            format!("models/entity/_pack/{rest}").into()
        }
        _ => path,
    }
}

fn identifier_is_valid(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier.len() <= assets::MAX_ENTITY_IDENTIFIER_BYTES
        && !identifier.chars().any(char::is_control)
}

/// Whether every identifier a parsed file introduces would pass catalog validation.
fn file_identifiers_are_valid(
    symbols: &BTreeMap<(EntityAssetKind, Box<str>, Box<str>), PendingSymbol>,
    geometries: &BTreeMap<(Box<str>, Box<str>), PendingGeometry>,
) -> bool {
    symbols.values().all(|symbol| {
        identifier_is_valid(&symbol.identifier)
            && symbol
                .dependencies
                .iter()
                .all(|dependency| identifier_is_valid(&dependency.identifier))
    }) && geometries.values().all(|geometry| {
        identifier_is_valid(&geometry.identifier)
            && geometry.inherits.as_deref().is_none_or(identifier_is_valid)
    })
}

/// Most assembly attempts spent isolating one structurally invalid file.
const MAX_ISOLATION_ATTEMPTS: usize = 64;

/// Virtual source keys use a colon, which pack admission forbids in authored paths.
pub(super) const RETAINED_GEOMETRY_SOURCE_PREFIX: &str = "models/entity/:layers/";

/// A unique catalog source key with its authored path retained for diagnostics.
struct PackSource {
    path: Box<str>,
    authored_path: Box<str>,
    bytes: Vec<u8>,
}

impl PackSource {
    /// Parse a payload using its catalog key for references and authored path for errors.
    fn parse(
        &self,
        bytes: &[u8],
        symbols: &mut BTreeMap<(EntityAssetKind, Box<str>, Box<str>), PendingSymbol>,
        geometries: &mut BTreeMap<(Box<str>, Box<str>), PendingGeometry>,
    ) -> Result<(), AssetError> {
        parse_source(
            &self.path,
            Path::new(self.authored_path.as_ref()),
            bytes,
            symbols,
            geometries,
        )
    }
}

/// Reserve authored and canonical paths before assigning short keys to retained geometry layers.
fn select_sources(files: Vec<(Box<str>, Vec<u8>)>) -> Vec<PackSource> {
    let mut selected = files
        .into_par_iter()
        .filter(|(path, _)| in_families(path))
        .map(|(path, bytes)| PackSource {
            path: canonical_path(path.clone()),
            authored_path: path,
            bytes,
        })
        .collect::<Vec<_>>();
    selected.sort_by(|left, right| left.path.cmp(&right.path));
    selected.dedup_by(|later, earlier| {
        later.path == earlier.path && !later.path.starts_with("models/entity/")
    });
    let mut counts = BTreeMap::new();
    let mut used = BTreeSet::new();
    for source in &selected {
        *counts.entry(source.path.clone()).or_insert(0usize) += 1;
        used.insert(source.path.clone());
        used.insert(source.authored_path.clone());
    }
    let mut next = 0usize;
    for source in &mut selected {
        if source.path.starts_with("models/entity/") && counts[&source.path] > 1 {
            loop {
                let key: Box<str> = format!("{RETAINED_GEOMETRY_SOURCE_PREFIX}{next}.json").into();
                next += 1;
                if used.insert(key.clone()) {
                    source.path = key;
                    break;
                }
            }
        }
    }
    selected
}

/// Compiles `(pack-relative path, bytes)` files; `Ok(None)` when no usable
/// entity source remains. When the set is structurally invalid, single files are
/// dropped one at a time (entities first) until it compiles, and counted in
/// `isolated`; `Err` only when no single file explains the failure.
/// Geometry layers sharing a path must first be selected by `select_entity_geometry`.
pub fn compile_entity_pack(
    files: Vec<(Box<str>, Vec<u8>)>,
) -> Result<Option<EntityPackCompilation>, AssetError> {
    compile_entity_pack_unless(files, &|| false).expect("an uncancellable compile completes")
}

/// Compiles a pack, returning `None` when cancellation stops preparation or isolation.
pub(crate) fn compile_entity_pack_unless(
    files: Vec<(Box<str>, Vec<u8>)>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<Option<EntityPackCompilation>, AssetError>> {
    compile_with_budget(files, cancelled, SourceBudget::default())
}

/// Applies the same source limits on every ordered isolation attempt.
fn compile_with_budget(
    files: Vec<(Box<str>, Vec<u8>)>,
    cancelled: &dyn Fn() -> bool,
    budget: SourceBudget,
) -> Option<Result<Option<EntityPackCompilation>, AssetError>> {
    let mut selected = select_sources(files)
        .into_iter()
        .map(PreparedFile::new)
        .collect::<Vec<_>>();
    let mut can_isolate = true;
    let first_error =
        match compile_selected(&mut selected, None, &mut can_isolate, budget, cancelled)? {
            Ok(compiled) => return Some(Ok(compiled)),
            Err(error) => error,
        };
    if !can_isolate {
        return Some(Err(first_error));
    }
    // Entity definitions are the likeliest culprits, then the files they pull in.
    let is_entity = |path: &str| path.starts_with("entity/");
    let candidates = selected
        .iter()
        .enumerate()
        .filter(|(_, source)| is_entity(&source.source.path))
        .chain(
            selected
                .iter()
                .enumerate()
                .filter(|(_, source)| !is_entity(&source.source.path)),
        )
        .map(|(index, _)| index)
        .take(MAX_ISOLATION_ATTEMPTS)
        .collect::<Vec<_>>();
    for index in candidates {
        if cancelled() {
            return None;
        }
        if let Ok(Some(mut compiled)) = compile_selected(
            &mut selected,
            Some(index),
            &mut can_isolate,
            budget,
            cancelled,
        )? {
            compiled.skipped.isolated += 1;
            return Some(Ok(Some(compiled)));
        }
    }
    Some(Err(first_error))
}

/// One compile of `selected`, leaving out the file at `omit`.
fn compile_selected(
    selected: &mut [PreparedFile],
    omit: Option<usize>,
    can_isolate: &mut bool,
    budget: SourceBudget,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<Option<EntityPackCompilation>, AssetError>> {
    if cancelled() {
        return None;
    }
    #[cfg(test)]
    ASSEMBLY_ATTEMPTS.update(|count| count + 1);
    let mut skipped = EntityPackSkips::default();
    let mut sources = Vec::new();
    let mut payloads = SourcePayloads::new();
    let mut symbols = BTreeMap::new();
    let mut geometries = BTreeMap::new();
    let mut total = 0usize;
    let batch_size = rayon::current_num_threads().max(1);
    for (batch, chunk) in selected.chunks_mut(batch_size).enumerate() {
        if cancelled() {
            return None;
        }
        prepared::prepare_batch(
            chunk,
            SourceBudget {
                count: budget.count - sources.len(),
                bytes: budget.bytes - total,
            },
        );
        for (offset, source) in chunk.iter_mut().enumerate() {
            let index = batch * batch_size + offset;
            if cancelled() {
                return None;
            }
            if omit == Some(index) {
                continue;
            }
            let remaining = SourceBudget {
                count: budget.count - sources.len(),
                bytes: budget.bytes - total,
            };
            #[cfg(test)]
            let was_unprepared = source.products.is_none();
            let result = source.parsed(remaining).cloned();
            #[cfg(test)]
            if was_unprepared && source.products.is_some() {
                SOURCE_PARSES.update(|count| count + 1);
            }
            let prepared = match result {
                Ok(prepared) => prepared,
                Err(reason) => {
                    match reason {
                        Skip::Unparsable => skipped.unparsable += 1,
                        Skip::Oversized => skipped.oversized += 1,
                        Skip::OverBudget => skipped.over_budget += 1,
                    }
                    continue;
                }
            };
            total += prepared.bytes.len();
            symbols.extend(prepared.symbols);
            geometries.extend(prepared.geometries);
            sources.push(prepared.record);
            payloads.insert(source.source.path.clone(), prepared.bytes);
        }
    }
    if cancelled() {
        return None;
    }
    // With no budget skips, omission only removes the file's own entries. Otherwise
    // it can admit a larger file that displaces several later sources.
    let excess_symbols = symbols
        .len()
        .saturating_sub(assets::MAX_ENTITY_ASSET_SYMBOLS);
    *can_isolate = skipped.over_budget > 0
        || selected
            .iter()
            .filter(|source| payloads.contains_key(source.source.path.as_ref()))
            .any(|source| {
                source
                    .products
                    .as_ref()
                    .and_then(Option::as_ref)
                    .is_some_and(|parsed| parsed.symbols.len() >= excess_symbols)
            });
    let remaining_budget = (budget.count - sources.len(), budget.bytes - total);
    let painting = match super::painting::complete_bindings(
        Path::new(""),
        &mut sources,
        &mut payloads,
        &mut symbols,
        &mut geometries,
        Some(remaining_budget),
    ) {
        Ok(bytes) => bytes,
        Err(error) => return Some(Err(error)),
    };
    let remaining_budget = (
        budget.count.saturating_sub(sources.len()),
        remaining_budget.1.saturating_sub(painting),
    );
    let boat = match super::native_boat::complete_bindings(
        Path::new(""),
        &mut sources,
        &mut payloads,
        &mut symbols,
        &mut geometries,
        Some(remaining_budget),
    ) {
        Ok(bytes) => bytes,
        Err(error) => return Some(Err(error)),
    };
    let remaining_budget = (
        budget.count.saturating_sub(sources.len()),
        remaining_budget.1.saturating_sub(boat),
    );
    if let Err(error) = super::native_thrown_trident::complete_bindings(
        Path::new(""),
        &mut sources,
        &mut payloads,
        &mut symbols,
        &mut geometries,
        Some(remaining_budget),
    ) {
        return Some(Err(error));
    }
    // Authored attachables, block-entity models and texture-only artwork retain a pack.
    let has_attachables = sources
        .iter()
        .any(|source| source.path.starts_with("attachables/"));
    let has_artwork = sources
        .iter()
        .any(|source| source.path.ends_with(".png") || source.path.ends_with(".tga"));
    let has_chalkboards = geometries.values().any(|geometry| {
        assets::block_entity_geometry::chalkboard::ChalkboardSize::ALL
            .iter()
            .any(|size| geometry.identifier.as_ref() == size.geometry())
    });
    if !has_chalkboards
        && !has_attachables
        && !has_artwork
        && !symbols
            .keys()
            .any(|(kind, ..)| *kind == EntityAssetKind::Entity)
    {
        return Some(Ok(None));
    }
    let mut identity = Sha256::new();
    for source in &sources {
        identity.update(source.path.as_bytes());
        identity.update(source.source_sha256);
    }
    Some(
        assemble(
            Path::new(""),
            sources,
            &payloads,
            symbols,
            geometries,
            identity.finalize().into(),
            false,
        )
        .map(|compilation| {
            Some(EntityPackCompilation {
                assets: compilation.assets,
                reference_outcomes: compilation.reference_outcomes,
                equipment_bindings: compilation.equipment_bindings,
                skipped: EntityPackSkips {
                    unresolved_materials: compilation.unresolved_materials,
                    unusable_attachables: compilation.unusable_attachables,
                    ..skipped
                },
                material_diagnostics: compilation.material_diagnostics,
                material_provenance: compilation.material_provenance,
                payloads,
            })
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    mod admission;
    mod parallel;
    mod preparation;

    fn file(path: &str, text: &str) -> (Box<str>, Vec<u8>) {
        (path.into(), text.as_bytes().to_vec())
    }

    #[test]
    fn retained_geometry_diagnostics_name_the_authored_path() {
        let authored_path = "models/entity/shared.json";
        let sources = select_sources(vec![
            file(authored_path, r#"{"format_version":"unsupported"}"#),
            file(authored_path, r#"{"format_version":"unsupported"}"#),
        ]);
        for source in sources {
            let error = source
                .parse(&source.bytes, &mut BTreeMap::new(), &mut BTreeMap::new())
                .unwrap_err()
                .to_string();
            assert!(error.contains(authored_path), "{error}");
            assert!(!error.contains(source.path.as_ref()), "{error}");
        }
    }

    #[test]
    fn server_animation_without_entity_alias_keeps_its_named_bones() {
        let geometry = json!({"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture"},
            "bones":[{"name":"head"},{"name":"body"}]
        }]});
        let entity = json!({"format_version":"1.10.0","minecraft:client_entity":{
            "description":{"identifier":"fixture:model",
                "geometry":{"default":"geometry.fixture"}}
        }});
        let animation = json!({"format_version":"1.8.0","animations":{
            "animation.fixture.server":{"animation_length":2.0,"bones":{
                "body":{"position":[0,16,0]},"absent":{"rotation":[90,0,0]}
            }}
        }});
        let compiled = compile_entity_pack(vec![
            file("entity/fixture.json", &entity.to_string()),
            file("models/entity/fixture.geo.json", &geometry.to_string()),
            file("animations/fixture.json", &animation.to_string()),
        ])
        .unwrap()
        .unwrap();
        let runtime = assets::RuntimeEntityAssets::from_compiled(compiled.assets).unwrap();
        let symbol = runtime
            .symbols()
            .iter()
            .position(|symbol| symbol.identifier.as_ref() == "animation.fixture.server")
            .unwrap() as u32;
        let clip = runtime
            .clip_for_geometry(symbol, 0)
            .expect("the server may select an animation absent from the entity's aliases");
        assert_eq!(
            runtime.animation_clips()[clip as usize]
                .length_seconds
                .get(),
            2.0
        );
        assert_eq!(runtime.animation_clips()[clip as usize].channel_count, 2);
    }

    // Bad and out-of-family files are dropped and counted; nothing usable yields None.
    #[test]
    fn unusable_sources_are_skipped_and_counted() {
        let result = compile_entity_pack(vec![
            file("entity/bad.json", "{not json"),
            file("ui/other.json", "{}"),
        ])
        .unwrap();
        assert!(result.is_none());
    }

    // An unparsable file never reaches assembly, and an empty pack stays None after isolation.
    #[test]
    fn isolation_leaves_an_unusable_pack_empty() {
        let result = compile_entity_pack(vec![file("animations/a.json", "{oops")]).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn server_entity_empty_texture_path_keeps_other_dependencies() {
        let entity = json!({"format_version":"1.18.0","minecraft:client_entity":{
            "description":{"identifier":"fixture:particles",
                "geometry":{"default":"geometry.marker"},
                "textures":{"default":"","alternate":"textures/entity/fixture"},
                "render_controllers":["controller.render.marker"]}
        }});
        let compiled =
            compile_entity_pack(vec![file("entity/particles.json", &entity.to_string())])
                .unwrap()
                .expect("an absent texture cannot discard a controller-only entity");
        assert_eq!(compiled.skipped.unparsable, 0);
        let symbol = compiled
            .assets
            .symbols
            .iter()
            .find(|symbol| {
                symbol.kind == EntityAssetKind::Entity
                    && symbol.identifier.as_ref() == "fixture:particles"
            })
            .unwrap();
        assert!(
            symbol
                .dependencies
                .iter()
                .all(|dependency| !dependency.identifier.is_empty())
        );
        assert!(symbol.dependencies.iter().any(|dependency| {
            dependency.kind == EntityDependencyKind::RenderController
                && dependency.identifier.as_ref() == "controller.render.marker"
        }));
        assert!(symbol.dependencies.iter().any(|dependency| {
            dependency.kind == EntityDependencyKind::Texture
                && dependency.identifier.as_ref() == "textures/entity/fixture"
        }));
    }

    fn compile_synthetic_geometry(bones: Value) -> EntityPackCompilation {
        let geometry = json!({"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture"}, "bones":bones
        }]});
        let entity = json!({"format_version":"1.10.0","minecraft:client_entity":{
            "description":{"identifier":"fixture:model",
                "geometry":{"default":"geometry.fixture"}}
        }});
        compile_entity_pack(vec![
            file("entity/fixture.json", &entity.to_string()),
            file("models/entity/fixture.geo.json", &geometry.to_string()),
        ])
        .unwrap()
        .unwrap()
    }

    #[test]
    fn server_face_uv_rotation_survives_normalization_and_carrier_round_trip() {
        let compiled = compile_synthetic_geometry(json!([{"name":"panel","cubes":[{
            "origin":[0,0,0],"size":[2,4,1],"uv":{
                "north":{"uv":[3,4],"uv_size":[-2,4],"uv_rotation":90},
                "east":{"uv":[1,2],"uv_rotation":180},
                "west":{"uv":[2,3],"uv_rotation":270},
                "south":{"uv":[4,5],"uv_rotation":45},
                "down":{"uv":[5,6]}
            }
        }]}]));
        let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
        let runtime = assets::RuntimeEntityAssets::decode(&bytes).unwrap();
        let assets::EntityGeometryUv::Faces(faces) = &runtime.geometries()[0].bones[0].cubes[0].uv
        else {
            panic!("expected per-face UVs");
        };
        let faces = serde_json::to_value(faces).unwrap();
        assert_eq!(faces["north"]["uv_rotation"], 90);
        assert_eq!(faces["east"]["uv_rotation"], 180);
        assert_eq!(faces["west"]["uv_rotation"], 270);
        assert_eq!(faces["south"]["uv_rotation"], Value::Null);
        assert_eq!(faces["down"]["uv_rotation"], Value::Null);
    }

    #[test]
    fn independent_player_roots_survive_conflicting_and_missing_aliases() {
        let compiled = compile_entity_pack(vec![
            file("entity/actor.json", r#"{"format_version":"1.26.0","minecraft:client_entity":{"description":{"identifier":"minecraft:player","geometry":{"default":"geometry.test"},"animations":{"nod":"animation.test.nod","other":"animation.test.other","body":"controller.animation.test","missing":"animation.test.absent"},"scripts":{"animate":["nod","body","missing"]},"render_controllers":["controller.render.test"]}}}"#),
            file("models/entity/test.geo.json", r#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.test","texture_width":16,"texture_height":16},"bones":[{"name":"head","pivot":[0,1,0]}]}]}"#),
            file("animations/first.json", r#"{"format_version":"1.8.0","animations":{"animation.test.nod":{"bones":{"head":{"rotation":[30,0,0]}}},"animation.test.other":{"bones":{"head":{"rotation":[0,45,0]}}}}}"#),
            file("animations/second.json", r#"{"format_version":"1.8.0","animations":{"animation.test.other":{"bones":{"head":{"rotation":[0,90,0]}}}}}"#),
            file("animation_controllers/test.json", r#"{"format_version":"1.10.0","animation_controllers":{"controller.animation.test":{"states":{"default":{"animations":["nod","other","missing"]}}}}}"#),
            file("render_controllers/test.json", r#"{"format_version":"1.8.0","render_controllers":{"controller.render.test":{"geometry":"Geometry.default","textures":["Texture.default"]}}}"#),
        ]).unwrap().unwrap();
        let rig = compiled.assets.rig_geometries[0];
        assert_eq!(rig.animation_count, 1);
        assert_eq!(rig.controller_count, 1);
        assert_eq!(compiled.assets.controller_animations.len(), 1);
        assert_eq!(compiled.assets.rig_animations[0].order, 0);
        assert_eq!(compiled.assets.rig_controllers[0].order, 1);
    }

    #[test]
    fn server_entity_crowd_geometry_preserves_all_authored_bones() {
        let bones: Vec<_> = (0..1_024)
            .map(|index| {
                json!({
                    "name":format!("part_{index}"),"pivot":[0,0,0]
                })
            })
            .collect();
        let compiled = compile_synthetic_geometry(bones.into());
        assert_eq!(compiled.skipped.unparsable, 0);
        assert_eq!(compiled.assets.geometries[0].bones.len(), 1_024);
        let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
        let runtime = assets::RuntimeEntityAssets::decode(&bytes).unwrap();
        assert_eq!(runtime.geometries()[0].bones.len(), 1_024);
    }

    #[test]
    fn server_entity_large_static_geometry_preserves_all_authored_cubes() {
        let cubes = vec![json!({"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}); 16_384];
        let compiled = compile_synthetic_geometry(json!([{"name":"root","cubes":cubes}]));
        assert_eq!(compiled.skipped.unparsable, 0);
        assert_eq!(compiled.assets.geometries[0].bones[0].cubes.len(), 16_384);
        let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
        let runtime = assets::RuntimeEntityAssets::decode(&bytes).unwrap();
        assert_eq!(runtime.geometries()[0].bones[0].cubes.len(), 16_384);
    }

    #[test]
    fn a_player_naming_more_than_a_thousand_clips_keeps_its_description() {
        let animations: serde_json::Map<_, _> = (0..1_200)
            .map(|index| {
                (
                    format!("clip_{index}"),
                    json!(format!("animation.fixture.{index}")),
                )
            })
            .collect();
        let entity = json!({"format_version":"1.10.0","minecraft:client_entity":{
            "description":{"identifier":"minecraft:player",
                "geometry":{"default":"geometry.marker"},
                "animations":animations,
                "render_controllers":["controller.render.marker"]}
        }});
        let compiled = compile_entity_pack(vec![file("entity/player.json", &entity.to_string())])
            .unwrap()
            .expect("the player is a usable entity");
        assert_eq!(compiled.skipped.unparsable, 0);
        let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
        let runtime = assets::RuntimeEntityAssets::decode(&bytes).unwrap();
        let player = runtime
            .symbols()
            .iter()
            .find(|symbol| symbol.identifier.as_ref() == "minecraft:player")
            .expect("the player's description is kept");
        assert_eq!(player.dependencies.len(), 1_202);
    }

    #[test]
    fn server_entity_poly_mesh_survives_compilation_and_the_carrier() {
        let compiled = compile_synthetic_geometry(json!([{"name":"root","poly_mesh":{
            "normalized_uvs":true,
            "positions":[[-8,0,0],[8,0,0],[8,16,0],[-8,16,0]],
            "normals":[[0,0,-1]],
            "uvs":[[0,0],[1,0],[1,1],[0,1]],
            "polys":[[[0,0,0],[1,0,1],[2,0,2],[3,0,3]],[[0,0,0],[99,0,1],[2,0,2]]]
        }}]));
        assert_eq!(compiled.skipped.unparsable, 0);
        let mesh = compiled.assets.geometries[0].bones[0]
            .poly_mesh
            .as_deref()
            .unwrap();
        assert_eq!(mesh.quads.len(), 1);
        assert!(mesh.triangles.is_empty());
        let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
        let runtime = assets::RuntimeEntityAssets::decode(&bytes).unwrap();
        assert_eq!(
            runtime.geometries()[0].bones[0].poly_mesh.as_deref(),
            Some(mesh)
        );
    }

    #[test]
    fn family_filter_matches_directory_and_extension() {
        assert!(in_families("entity/a.json"));
        assert!(in_families("textures/entity/a/b.png"));
        assert!(in_families("textures/cc/buddy/a.buddy.png"));
        assert!(in_families("models/mobs/a.geo.json"));
        assert!(in_families("entity/a.png"));
        assert!(in_families("artwork/ui/a.tga"));
        assert_eq!(
            canonical_path("models/ui/a.png".into()).as_ref(),
            "models/ui/a.png"
        );
        assert!(!in_families("artwork/ui/a.jpg"));
        assert!(!in_families("ui/a.json"));
        assert_eq!(
            canonical_path("models/mobs/a.geo.json".into()).as_ref(),
            "models/entity/_pack/mobs/a.geo.json"
        );
    }

    /// A player's skin replaces its default model at runtime, so a clip naming a bone that
    /// model lacks stays bound by name for the skin, on every geometry the player can draw;
    /// other entities still skip such bones.
    #[test]
    fn player_clips_keep_bones_their_default_model_lacks_for_the_skin() {
        let entity = |identifier: &str, short: &str| {
            json!({"format_version":"1.10.0","minecraft:client_entity":{"description":{
                "identifier": identifier,
                "materials":{"default":"entity_alphatest"},
                "textures":{"default":"textures/entity/steve"},
                "geometry":{"default": format!("geometry.{short}"), "alt": format!("geometry.{short}_alt")},
                "animations":{"tail": format!("animation.{short}.tail")},
                "scripts":{"animate":["tail"]},
                "render_controllers":["controller.render.tail"]}}})
            .to_string()
        };
        let geometry = |short: &str| {
            json!({"format_version":"1.12.0","minecraft:geometry":[{"description":{
                "identifier": format!("geometry.{short}"),"texture_width":64,"texture_height":64},
                "bones":[{"name":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[0,0]}]}]}]})
            .to_string()
        };
        let animation = |short: &str| {
            json!({"format_version":"1.8.0","animations":{format!("animation.{short}.tail"):{
                "loop":true,"bones":{"body":{"rotation":[0,10,0]},"Tail":{"rotation":[0,"q.life_time",0]}}}}})
            .to_string()
        };
        let mut files = vec![file(
            "render_controllers/tail.json",
            r#"{"format_version":"1.8.0","render_controllers":{"controller.render.tail":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#,
        )];
        for (identifier, short) in [("minecraft:player", "player"), ("test:mob", "mob")] {
            files.push(file(
                &format!("entity/{short}.json"),
                &entity(identifier, short),
            ));
            files.push(file(
                &format!("models/entity/{short}.geo.json"),
                &geometry(short),
            ));
            files.push(file(
                &format!("models/entity/{short}_alt.geo.json"),
                &geometry(&format!("{short}_alt")),
            ));
            files.push(file(&format!("animations/{short}.json"), &animation(short)));
        }
        let compiled = compile_entity_pack(files).unwrap().unwrap().assets;
        // Each clip also keeps a name-bound copy for server requests; the rig plays the
        // copy compiled for its model, whose own bones are bound by index.
        let model_clip = |clip_identifier: &str| -> Vec<Vec<Option<Box<str>>>> {
            let clips: Vec<Vec<Option<Box<str>>>> = compiled
                .animation_clips
                .iter()
                .filter(|clip| {
                    compiled.symbols[clip.symbol as usize].identifier.as_ref() == clip_identifier
                })
                .map(|clip| {
                    compiled.animation_channels[clip.first_channel as usize..]
                        [..clip.channel_count as usize]
                        .iter()
                        .map(|channel| channel.bone_name.clone())
                        .collect()
                })
                .filter(|channels: &Vec<Option<Box<str>>>| channels.contains(&None))
                .collect();
            clips
        };
        // The player's default and alternate models both keep the bone; a skin replaces either.
        let player = model_clip("animation.player.tail");
        assert_eq!(player.len(), 2, "{player:?}");
        assert!(
            player
                .iter()
                .all(|clip| clip == &[Some("tail".into()), None]),
            "{player:?}"
        );
        let mob = model_clip("animation.mob.tail");
        assert!(
            !mob.is_empty() && mob.iter().all(|clip| clip == &[None]),
            "other entities skip the absent bone: {mob:?}"
        );
    }
}

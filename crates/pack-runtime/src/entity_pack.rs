//! Server-pack entities for one session: compiled at admission into their own index space
//! and layered over the vanilla catalog. A bad file skips its entity, never the session.

use std::{path::PathBuf, sync::Arc};

use assets::{RuntimeEntityAssets, RuntimeEquipmentCatalog};
use resource_pack::LayeredPackView;

pub mod collect;
#[cfg(test)]
use collect::collect_files;
mod equipment_artwork;

use crate::pack_textures::parse_pack_json;
use resource_pack::StackFingerprint;

use assets::SessionEntityPack;

/// Startup carriers an entity compile resolves a pack stack against.
#[derive(Clone, Debug, Default)]
pub struct CompileContext {
    /// Vanilla definitions server-pack entities may reference.
    pub vanilla_refs: Option<Arc<assets::VanillaEntityRefs>>,
    /// The installed vanilla layer, which supplies rasters omitted by server packs.
    pub vanilla_pack_dir: Option<PathBuf>,
    /// The validated startup equipment, whose artwork paths packs may override.
    pub base_equipment: Option<Arc<RuntimeEquipmentCatalog>>,
}

impl PartialEq for CompileContext {
    /// Loaded texture-path identities keep rebuilt artwork tables out of stale cache entries.
    fn eq(&self, other: &Self) -> bool {
        let Self {
            vanilla_refs,
            vanilla_pack_dir,
            base_equipment,
        } = self;
        let paths = |catalog: &Option<Arc<RuntimeEquipmentCatalog>>| {
            catalog
                .as_ref()
                .map(|catalog| catalog.texture_paths_sha256())
        };
        vanilla_refs == &other.vanilla_refs
            && vanilla_pack_dir == &other.vanilla_pack_dir
            && paths(base_equipment) == paths(&other.base_equipment)
    }
}

mod cache;
pub(crate) use cache::store_in_background;
#[cfg(any(test, feature = "test-support"))]
pub use cache::stores_idle;
use cache::{Compiled, ENTITY_CACHE, EntityInputs};

/// Compiles the stack's entity files against `context`: the inner `None` when it defines no
/// usable entity, the outer `None` once `cancelled` stopped the compile between its steps.
pub fn compile_session_entities(
    fingerprint: &StackFingerprint,
    view: &LayeredPackView,
    context: &CompileContext,
    cancelled: &dyn Fn() -> bool,
) -> Option<Option<Arc<SessionEntityPack>>> {
    let inputs = EntityInputs {
        stack: fingerprint.clone(),
        context: context.clone(),
        fancy_graphics: crate::graphics::fancy_graphics(),
    };
    ENTITY_CACHE.get_or_compile(
        inputs,
        view,
        crate::compile_cache::current(),
        cancelled,
        compile_encoded,
    )
}

/// Compiles a fixture against explicit vanilla definitions without using the session cache.
#[cfg(feature = "test-support")]
pub fn compile(
    view: &LayeredPackView,
    vanilla: Option<&assets::VanillaEntityRefs>,
    vanilla_pack_dir: Option<&std::path::Path>,
    equipment: Option<&RuntimeEquipmentCatalog>,
) -> Option<Arc<SessionEntityPack>> {
    compile_encoded(
        view,
        vanilla,
        vanilla_pack_dir,
        equipment,
        crate::graphics::fancy_graphics(),
        false,
        &|| false,
    )
    .expect("an uncancellable compile completes")
    .0
}

/// `encode` also returns the entity blob, which only a disk-cached compile needs. Checks
/// `cancelled` between its steps; `None` once it holds.
fn compile_encoded(
    view: &LayeredPackView,
    vanilla: Option<&assets::VanillaEntityRefs>,
    vanilla_pack_dir: Option<&std::path::Path>,
    base_equipment: Option<&RuntimeEquipmentCatalog>,
    fancy_graphics: bool,
    encode: bool,
    cancelled: &dyn Fn() -> bool,
) -> Option<Compiled> {
    let (mut files, collected) = collect::collect_files_for_graphics_unless(
        view,
        vanilla,
        vanilla_pack_dir,
        fancy_graphics,
        cancelled,
    )?;
    let artwork_sources = equipment_artwork::collect(view, base_equipment, &mut files, cancelled)?;
    if cancelled() {
        return None;
    }
    let mut compiled =
        match pack_entity_compiler::compile_actor_pack_unless_with_equipment_priorities(
            files,
            &artwork_sources,
            cancelled,
        )? {
            Ok(Some(compiled)) => compiled,
            Ok(None) => return Some((None, None)),
            Err(error) => {
                tracing::warn!(%error, "server pack entities were not applied");
                return Some((None, None));
            }
        };
    if cancelled() {
        return None;
    }
    let skipped = compiled.skipped;
    if skipped != pack_entity_compiler::EntityPackSkips::default() || !compiled.fallbacks.is_empty()
    {
        tracing::warn!(
            oversized = skipped.oversized,
            unparsable = skipped.unparsable,
            over_budget = skipped.over_budget,
            isolated = skipped.isolated,
            unresolved_materials = skipped.unresolved_materials,
            unusable_attachables = skipped.unusable_attachables,
            rigs_without_artwork = compiled.fallbacks.len(),
            "server pack entities are incomplete"
        );
    }
    let mut materials = compiled.material_diagnostics;
    materials.list.add(collected.list);
    materials.invalid_extension_documents += collected.invalid_extension_documents;
    if !materials.is_empty() {
        tracing::info!(
            unknown_states = materials.unknown_states,
            unknown_defines = materials.unknown_defines,
            skipped_samplers = materials.skipped_samplers,
            failed_materials = materials.failed_materials,
            unassignable_programs = materials.unassignable_programs,
            unsupported_materials = materials.unsupported_materials,
            approximated_materials = materials.approximated_materials,
            skipped_draws = materials.skipped_draws,
            unlisted_files = materials.unlisted_files,
            list = ?materials.list,
            invalid_extension_documents = materials.invalid_extension_documents,
            unmatched_extension_bindings = materials.unmatched_extension_bindings,
            unresolved_extension_textures = materials.unresolved_extension_textures,
            ignored_extension_conditions = materials.ignored_extension_conditions,
            "server pack entity materials draw in part"
        );
    }
    equipment_artwork::merge(
        view,
        &mut compiled.equipment_textures,
        artwork_sources,
        &mut compiled.equipment_raster_drops,
    );
    log_equipment_raster_drops(&compiled.equipment_raster_drops);
    if !compiled.entities.geometries.iter().any(|geometry| {
        assets::block_entity_geometry::chalkboard::ChalkboardSize::ALL
            .iter()
            .any(|size| geometry.identifier.as_ref() == size.geometry())
    }) && compiled.equipment_textures.is_empty()
        && !compiled.entities.symbols.iter().any(|symbol| {
            matches!(
                symbol.kind,
                assets::EntityAssetKind::Entity | assets::EntityAssetKind::Attachable
            )
        })
    {
        // Invalid artwork-only sources do not publish an empty layer.
        return Some((None, None));
    }
    let equipment =
        if compiled.equipment_bindings.is_empty() && compiled.equipment_textures.is_empty() {
            None
        } else {
            match RuntimeEquipmentCatalog::from_parts(
                compiled.identity,
                compiled.equipment_bindings,
                compiled.equipment_textures,
            ) {
                Ok(catalog) => Some(Arc::new(catalog)),
                Err(error) => {
                    tracing::warn!(%error, "server pack attachables were rejected");
                    None
                }
            }
        };
    let built = if encode {
        RuntimeEntityAssets::from_compiled_encoded(compiled.entities)
    } else {
        RuntimeEntityAssets::from_compiled(compiled.entities).map(|assets| (assets, None))
    };
    let (assets, blob) = match built {
        Ok((assets, blob)) => (Arc::new(assets), blob),
        Err(error) => {
            tracing::warn!(%error, "server pack entity catalog was rejected");
            return Some((None, None));
        }
    };
    let mut pack = SessionEntityPack {
        assets,
        textures: compiled.textures.into(),
        bindings: compiled.bindings.into(),
        equipment,
        material_report: Some(Arc::new(
            assets::entity::material_report::EntityMaterialReport {
                diagnostics: materials,
                materials: std::mem::take(&mut compiled.material_provenance),
            },
        )),
    };
    bind_parent_setups(&mut pack, view);
    Some((Some(Arc::new(pack)), blob))
}

/// Resolves scripts from admitted pack definitions on both a fresh compile and a disk hit.
fn bind_parent_setups(pack: &mut SessionEntityPack, view: &LayeredPackView) {
    let Some(equipment) = &pack.equipment else {
        return;
    };
    let bindings = equipment.bindings().iter().rev();
    for binding in bindings
        .clone()
        .filter(|b| b.attachable.is_some())
        .chain(bindings.filter(|b| b.attachable.is_none()))
    {
        let assets = &pack.assets;
        let Some(rig) = assets.attachable_rig_binding(binding.attachable_identifier()) else {
            continue;
        };
        let symbol = &assets.symbols()[assets.rig_bindings()[rig].entity_symbol as usize];
        let source = &assets.sources()[symbol.source_index as usize];
        let Some(document) = view
            .read(&source.path)
            .and_then(|bytes| parse_pack_json(&bytes))
        else {
            continue;
        };
        let script = &document["minecraft:attachable"]["description"]["scripts"]["parent_setup"];
        let source = match script {
            serde_json::Value::String(text) => Some(text.clone()),
            serde_json::Value::Array(lines) => lines
                .iter()
                .map(serde_json::Value::as_str)
                .collect::<Option<Vec<_>>>()
                .map(|lines| lines.join("\n")),
            _ => None,
        };
        let program = source.and_then(|text| match pack_entity_compiler::compile_molang_expression(&text) {
            Ok(program) => Some(program),
            Err(error) => {
                tracing::warn!(%error, item = %binding.identifier, "skipped attachable parent setup");
                None
            }
        });
        Arc::make_mut(&mut pack.assets).bind_parent_setup(&binding.identifier, rig, program);
    }
}

/// Logs each attachable raster the compile left out, then their totals.
fn log_equipment_raster_drops(drops: &pack_entity_compiler::EquipmentRasterDrops) {
    if drops == &pack_entity_compiler::EquipmentRasterDrops::default() {
        return;
    }
    for identifier in &drops.over_budget {
        tracing::warn!(
            identifier = identifier.as_ref(),
            "server pack attachable texture is past the pixel budget"
        );
    }
    for identifier in &drops.undecodable {
        tracing::warn!(
            identifier = identifier.as_ref(),
            "server pack attachable texture could not be decoded"
        );
    }
    tracing::warn!(
        over_budget = drops.over_budget.len(),
        undecodable = drops.undecodable.len(),
        "server pack attachable textures were left out"
    );
}

/// Reads an entity identifier from a normalized client-entity definition.
pub fn entity_identifier(bytes: &[u8]) -> Option<String> {
    parse_pack_json(bytes)?["minecraft:client_entity"]["description"]["identifier"]
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
mod tests;

use super::*;

/// Normalization facts from one synchronous biome-definition commit.
pub struct BiomeCommitReport {
    pub resolution_failures: usize,
    pub revision_overflow: bool,
    pub changed: bool,
}

impl WorldAuthority {
    /// Resolves live biome definitions and advances their session revision exactly once.
    pub fn apply_biome_definitions(
        &mut self,
        definitions: Arc<[BiomeDefinitionEvent]>,
    ) -> BiomeCommitReport {
        let live = definitions
            .iter()
            .map(|definition| assets::LiveBiomeDefinition {
                name: &definition.name,
                biome_id: definition.biome_id,
                temperature: definition.temperature,
                downfall: definition.downfall,
                snow_foliage: definition.snow_foliage,
                max_snow_accumulation: definition.max_snow_accumulation,
                map_water_argb: definition.map_water_color,
            })
            .collect::<Vec<_>>();
        let Ok(resolved) = self.runtime_assets.biome_assets().resolve_live(&live) else {
            return BiomeCommitReport {
                resolution_failures: 1,
                revision_overflow: false,
                changed: false,
            };
        };
        self.apply_resolved_biome_definitions(definitions, resolved)
    }

    /// Commits definitions resolved with the coordinator's retained seasonal rows.
    pub fn apply_resolved_biome_definitions(
        &mut self,
        definitions: Arc<[BiomeDefinitionEvent]>,
        resolved: ResolvedBiomeTints,
    ) -> BiomeCommitReport {
        let resolution_failures = resolved.skipped_definitions;
        let Some(next_revision) = self.biomes.biome_tint_revision.checked_add(1) else {
            return BiomeCommitReport {
                resolution_failures,
                revision_overflow: true,
                changed: false,
            };
        };
        self.biomes.biome_tint_revision = next_revision;
        self.biomes.biome_definitions = definitions;
        self.biomes.resolved_biome_tints = Arc::new(resolved);
        BiomeCommitReport {
            resolution_failures,
            revision_overflow: false,
            changed: true,
        }
    }

    /// Publishes only seasonal palette colours, preserving mesh identities and revision.
    /// Rejects any other colour change: sections keep what they derived from the table, such as
    /// evenly tinted water, until the revision moves.
    pub fn replace_seasonal_biome_tints(&mut self, resolved: ResolvedBiomeTints) -> bool {
        let current = &*self.biomes.resolved_biome_tints;
        let only_seasons_differ = resolved.swamp_grass_palette == current.swamp_grass_palette
            && resolved.records.len() == current.records.len()
            && resolved
                .records
                .iter()
                .zip(current.records.iter())
                .all(|(next, previous)| {
                    let unseasonal = assets::LinearBiomeTints {
                        seasonal_foliage: previous.seasonal_foliage,
                        ..*next
                    };
                    unseasonal == *previous
                });
        if !only_seasons_differ
            || resolved.raw_id_to_dense != current.raw_id_to_dense
            || resolved.biomes != current.biomes
            || resolved == *current
        {
            return false;
        }
        self.biomes.resolved_biome_tints = Arc::new(resolved);
        true
    }
}

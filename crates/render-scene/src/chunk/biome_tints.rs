use crate::chunk::*;

pub const MATERIAL_UV_ROTATE_90: u32 = 1;
pub const MATERIAL_UV_ROTATE_180: u32 = assets::MATERIAL_FLAG_UV_ROTATE_180;
pub const MATERIAL_UV_ROTATE_270: u32 = 3;
pub const MATERIAL_UV_REFLECT_U: u32 = 1 << 2;
pub const MATERIAL_UV_REFLECT_V: u32 = 1 << 3;
pub const MATERIAL_UV_ROTATION_MASK: u32 = 0b11;

/// Linear-space tint colours resolved from one live biome definition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiomeTint {
    pub grass: [f32; 3],
    pub foliage: [f32; 3],
    pub birch: [f32; 3],
    pub evergreen: [f32; 3],
    pub dry_foliage: [f32; 3],
    pub seasonal_foliage: [[f32; 3]; assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT],
    pub water: [f32; 3],
    pub water_opacity: f32,
    pub flags: u32,
}

impl Default for BiomeTint {
    fn default() -> Self {
        Self {
            grass: [0.191_201_69, 0.527_115_1, 0.102_241_73],
            foliage: [0.191_201_69, 0.527_115_1, 0.102_241_73],
            birch: [0.191_201_69, 0.527_115_1, 0.102_241_73],
            evergreen: [0.191_201_69, 0.527_115_1, 0.102_241_73],
            dry_foliage: [0.191_201_69, 0.527_115_1, 0.102_241_73],
            seasonal_foliage: [[0.191_201_69, 0.527_115_1, 0.102_241_73];
                assets::seasonal_foliage::SEASONAL_FOLIAGE_COUNT],
            water: [1.0; 3],
            water_opacity: assets::DEFAULT_WATER_OPACITY,
            flags: 0,
        }
    }
}

#[derive(Resource, Clone)]
pub struct ChunkBiomeTints {
    pub entries: Arc<[BiomeTint]>,
    pub identity: ChunkBiomeTintIdentity,
}

impl Default for ChunkBiomeTints {
    fn default() -> Self {
        Self {
            entries: Arc::from([BiomeTint::default()]),
            identity: ChunkBiomeTintIdentity::default(),
        }
    }
}

impl ChunkBiomeTints {
    #[must_use]
    pub fn from_resolved(resolved: &ResolvedBiomeTints, revision: u64) -> Self {
        Self::from_resolved_with_identity(resolved, ChunkBiomeTintIdentity::new(0, revision))
    }

    #[must_use]
    pub fn from_resolved_with_identity(
        resolved: &ResolvedBiomeTints,
        identity: ChunkBiomeTintIdentity,
    ) -> Self {
        let mut entries = resolved
            .records
            .iter()
            .map(|record| BiomeTint {
                grass: record.grass[..3].try_into().expect("three grass channels"),
                foliage: record.foliage[..3]
                    .try_into()
                    .expect("three foliage channels"),
                birch: record.birch[..3].try_into().expect("three birch channels"),
                evergreen: record.evergreen[..3]
                    .try_into()
                    .expect("three evergreen channels"),
                dry_foliage: record.dry_foliage[..3]
                    .try_into()
                    .expect("three dry foliage channels"),
                seasonal_foliage: record.seasonal_foliage.map(|color| {
                    color[..3]
                        .try_into()
                        .expect("three seasonal foliage channels")
                }),
                water: record.water[..3].try_into().expect("three water channels"),
                water_opacity: record.water[3],
                flags: record.flags,
            })
            .collect::<Vec<_>>();
        entries.extend(resolved.swamp_grass_palette.iter().map(|color| BiomeTint {
            grass: color[..3].try_into().expect("three palette channels"),
            ..BiomeTint::default()
        }));
        Self::with_identity(Arc::from(entries), identity)
    }

    /// Replaces tint colours under a new revision, retaining the dense index
    /// contract used by queued [`PackedBiomeRecord`] palettes. Callers that change
    /// index assignments must enqueue replacement records with the same revision.
    #[must_use]
    pub fn with_revision(entries: Arc<[BiomeTint]>, revision: u64) -> Self {
        Self::with_identity(entries, ChunkBiomeTintIdentity::new(0, revision))
    }

    /// Tables sharing an `identity` may differ only in seasonal foliage: sections keep what they
    /// derived from every other colour until the identity changes.
    #[must_use]
    pub fn with_identity(entries: Arc<[BiomeTint]>, identity: ChunkBiomeTintIdentity) -> Self {
        let entries = if entries.is_empty() {
            Arc::from([BiomeTint::default()])
        } else {
            entries
        };
        Self { entries, identity }
    }

    /// Returns GPU records; resolved tables append the swamp palette after dense biome entries.
    #[must_use]
    pub fn entries(&self) -> &[BiomeTint] {
        &self.entries
    }

    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.identity.revision()
    }

    #[must_use]
    pub const fn table_identity(&self) -> ChunkBiomeTintIdentity {
        self.identity
    }

    pub fn resource_identity(&self) -> ChunkBiomeTintResourceIdentity {
        ChunkBiomeTintResourceIdentity {
            pointer: Arc::as_ptr(&self.entries) as *const BiomeTint as usize,
            table: self.identity,
        }
    }
}

impl bevy::render::extract_resource::ExtractResource<bevy::render::RenderApp> for ChunkBiomeTints {
    type Source = Self;

    fn extract_resource(source: &Self::Source) -> Self {
        source.clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBiomeTintResourceIdentity {
    pub pointer: usize,
    pub table: ChunkBiomeTintIdentity,
}

mod decode;
mod face_overrides;
#[cfg(test)]
mod geometry_tests;
mod hashed_ids;
pub use hashed_ids::NetworkHashIndex;
mod id_remap;
mod overlay;
mod server_defined_blocks;
mod template_overrides;

pub use id_remap::SequentialIdRemap;
pub use overlay::{BlockOverlay, MaterialOverride, VanillaFallback};
pub use server_defined_blocks::{
    ServerDefinedBlock, server_defined_blocks, server_defined_blocks_for_registry,
};

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    Animation, BlockFace, BlockFlags, BlockVisual, CompiledBiomeAssets, ContributorRole,
    DIAGNOSTIC_MATERIAL, LightProperties, Material, ModelQuad, ModelTemplate, NO_ANIMATION,
    NO_MODEL_TEMPLATE, TextureArray, TextureMip, TexturePage, TextureRef, VisualKind,
    VisualSupport, provenance::BlobProvenance,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkIdMode {
    Sequential,
    Hashed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedFace {
    material_id: u32,
}
impl ResolvedFace {
    #[must_use]
    pub const fn material_id(self) -> u32 {
        self.material_id
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResolvedBlock {
    visual: BlockVisual,
    light_properties: LightProperties,
    known: bool,
}
impl ResolvedBlock {
    const fn known(visual: BlockVisual, light_properties: LightProperties) -> Self {
        Self {
            visual,
            light_properties,
            known: true,
        }
    }
    const fn diagnostic() -> Self {
        Self {
            visual: diagnostic_visual(),
            light_properties: LightProperties::OPAQUE_DARK,
            known: false,
        }
    }
    #[must_use]
    pub const fn is_known(self) -> bool {
        self.known
    }
    /// Returns the admitted material disposition, including unresolved support.
    #[must_use]
    pub const fn native_material(self) -> crate::native_material::NativeMaterialFacts {
        self.visual.native_material
    }
    /// Returns admitted destroy facts without resolving names or source text.
    pub const fn destroy(self) -> crate::compiled::block_destroy::BlockDestroyFacts {
        self.visual.destroy
    }
    #[must_use]
    pub const fn flags(self) -> BlockFlags {
        self.visual.flags
    }
    #[must_use]
    pub const fn face(self, face: BlockFace) -> ResolvedFace {
        ResolvedFace {
            material_id: self.visual.faces[face as usize],
        }
    }
    #[must_use]
    pub const fn kind(self) -> VisualKind {
        self.visual.kind
    }
    #[must_use]
    pub const fn support(self) -> VisualSupport {
        self.visual.support
    }
    #[must_use]
    pub const fn contributor_role(self) -> ContributorRole {
        self.visual.contributor_role
    }
    #[must_use]
    pub const fn model_template(self) -> Option<u32> {
        if self.visual.model_template == NO_MODEL_TEMPLATE {
            None
        } else {
            Some(self.visual.model_template)
        }
    }
    #[must_use]
    pub const fn animation(self) -> Option<u32> {
        if self.visual.animation == NO_ANIMATION {
            None
        } else {
            Some(self.visual.animation)
        }
    }
    #[must_use]
    pub const fn variant(self) -> u32 {
        self.visual.variant
    }
    #[must_use]
    pub const fn light_properties(self) -> LightProperties {
        self.light_properties
    }
}

const fn diagnostic_visual() -> BlockVisual {
    BlockVisual {
        native_material: crate::native_material::NativeMaterialFacts::Unresolved,
        faces: [DIAGNOSTIC_MATERIAL; 6],
        flags: BlockFlags::empty(),
        kind: VisualKind::Diagnostic,
        support: VisualSupport::Diagnostic,
        contributor_role: ContributorRole::Primary,
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant: 0,
        destroy: crate::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    }
}

pub struct RuntimeAssets {
    carrier_identity: Option<[u8; 32]>,
    visuals: Box<[BlockVisual]>,
    light_properties: Box<[LightProperties]>,
    /// Block type and culling layer ids of the last visuals, which a session overlay added.
    cull_groups: Box<[[u32; 2]]>,
    hashed: hashed_ids::HashedIds,
    materials: Box<[Material]>,
    model_templates: Box<[ModelTemplate]>,
    model_random_offsets: Box<[(u32, block_transform::random_offset::RandomOffsetComponent)]>,
    model_quads: Box<[ModelQuad]>,
    animations: Box<[Animation]>,
    animation_frames: Box<[TextureRef]>,
    texture_pages: Box<[TexturePage]>,
    overlay_texture_source_sizes: Box<[[u16; 2]]>,
    overlay_texture_source_grids: Box<[u8]>,
    /// Flat layer counts of each shard, so a shard-local layer maps to the
    /// per-layer source arrays without a stored start table.
    overlay_page_layer_counts: Box<[usize]>,
    biomes: CompiledBiomeAssets,
    provenance: BlobProvenance,
    /// Sorted base visual ids whose face art a session overlay changed.
    retextured_visuals: Box<[u32]>,
    /// Server texture-set maps of the applied block overlay.
    server_enhanced: Option<std::sync::Arc<crate::texture::EnhancedTextureAssets>>,
    missing: AtomicU64,
}

impl RuntimeAssets {
    #[must_use]
    pub fn diagnostic() -> Self {
        let mips = [16_u32, 8, 4, 2, 1]
            .into_iter()
            .map(|size| {
                let mut rgba8 = Vec::with_capacity(size as usize * size as usize * 4);
                for y in 0..size {
                    for x in 0..size {
                        rgba8.extend_from_slice(if (x + y) & 1 == 0 {
                            &[255, 0, 255, 255]
                        } else {
                            &[0, 0, 0, 255]
                        });
                    }
                }
                TextureMip {
                    size,
                    rgba8: rgba8.into_boxed_slice(),
                }
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        Self {
            visuals: vec![diagnostic_visual()].into_boxed_slice(),
            light_properties: vec![LightProperties::OPAQUE_DARK].into_boxed_slice(),
            cull_groups: Box::new([]),
            hashed: hashed_ids::HashedIds::new(Box::new([])),
            materials: vec![Material {
                texture: TextureRef::DIAGNOSTIC,
                flags: 0,
                animation: NO_ANIMATION,
                ..crate::Material::unvaried()
            }]
            .into_boxed_slice(),
            model_templates: Box::new([]),
            model_random_offsets: Box::new([]),
            model_quads: Box::new([]),
            animations: Box::new([]),
            animation_frames: Box::new([]),
            texture_pages: vec![TexturePage::new(TextureArray {
                layers: 1,
                mips: mips.into(),
            })]
            .into_boxed_slice(),
            overlay_texture_source_sizes: Box::new([]),
            overlay_texture_source_grids: Box::new([]),
            overlay_page_layer_counts: Box::new([]),
            biomes: CompiledBiomeAssets::diagnostic(),
            provenance: BlobProvenance::ZEROED,
            carrier_identity: None,
            retextured_visuals: Box::new([]),
            server_enhanced: None,
            missing: AtomicU64::new(0),
        }
    }

    /// Knows exactly the pinned registry's network ids, for clients that never draw.
    /// Every visual and light property stays diagnostic.
    #[must_use]
    pub fn registry_only() -> Self {
        let records = crate::registry::pinned_block_identities();
        let mut hashes = records
            .iter()
            .map(|record| (record.network_hash, record.sequential_id))
            .collect::<Box<[_]>>();
        hashes.sort_unstable();
        Self {
            visuals: records
                .iter()
                .map(|record| BlockVisual::diagnostic(record.flags, record.contributor_role))
                .collect(),
            light_properties: vec![LightProperties::OPAQUE_DARK; records.len()].into(),
            hashed: hashed_ids::HashedIds::new(hashes),
            provenance: BlobProvenance {
                block_registry_sha256: crate::pinned_world_provenance().block_registry_sha256,
                ..BlobProvenance::ZEROED
            },
            ..Self::diagnostic()
        }
    }

    #[must_use]
    pub fn resolve(&self, mode: NetworkIdMode, value: u32) -> ResolvedBlock {
        self.resolve_known(mode, value).unwrap_or_else(|| {
            self.record_missing();
            ResolvedBlock::diagnostic()
        })
    }

    /// Resolves a registered network value exactly as [`Self::resolve`] does; an unregistered
    /// value answers `None` without counting a miss.
    #[must_use]
    pub fn resolve_known(&self, mode: NetworkIdMode, value: u32) -> Option<ResolvedBlock> {
        let index = match mode {
            NetworkIdMode::Sequential => Some(value),
            NetworkIdMode::Hashed => self.sequential_id_for_hash(value),
        }? as usize;
        Some(ResolvedBlock::known(
            *self.visuals.get(index)?,
            *self.light_properties.get(index)?,
        ))
    }

    /// Mesh reuse requires matching material addresses, flags, and positional variation mode.
    pub fn has_same_geometry(&self, other: &Self) -> bool {
        self.visuals == other.visuals
            && self.hashed == other.hashed
            && self.cull_groups == other.cull_groups
            && self.model_templates == other.model_templates
            && self.model_random_offsets == other.model_random_offsets
            && self.model_quads == other.model_quads
            && self.materials.len() == other.materials.len()
            && self
                .materials
                .iter()
                .zip(other.materials.iter())
                .all(|(a, b)| {
                    a.flags == b.flags && (a.variation_count > 1) == (b.variation_count > 1)
                })
    }

    /// Source pixel dimensions of the shard a reference names, or its base carrier page size.
    #[must_use]
    pub fn texture_source_size(&self, reference: TextureRef) -> [u32; 2] {
        if let Some(size) = self
            .flat_overlay_layer(reference)
            .and_then(|flat| self.overlay_texture_source_sizes.get(flat))
        {
            return size.map(u32::from);
        }
        let size = self
            .texture_pages
            .get(reference.page() as usize)
            .and_then(|page| page.texture.mips.first())
            .map_or(crate::TILE_SIZE, |mip| mip.size);
        [size; 2]
    }

    /// Terrain UV-grid exponent for a session layer; carrier layers use their full rectangle.
    #[must_use]
    pub fn texture_source_grid(&self, reference: TextureRef) -> u8 {
        self.flat_overlay_layer(reference)
            .and_then(|flat| self.overlay_texture_source_grids.get(flat))
            .copied()
            .unwrap_or(0)
    }

    /// A material's first-mip texels in RGBA8 at its source size, so other consumers can reuse
    /// the carrier's copy of a terrain raster. `None` for the diagnostic material or a layer
    /// outside the retained pages.
    #[must_use]
    pub fn material_texels(&self, id: u32) -> Option<([u32; 2], Box<[u8]>)> {
        if id == DIAGNOSTIC_MATERIAL {
            return None;
        }
        let reference = self.materials.get(id as usize)?.texture;
        let texture = &self.texture_pages.get(reference.page() as usize)?.texture;
        let mip = texture.mips.first()?;
        if reference.layer() >= texture.layers {
            return None;
        }
        let side = mip.size as usize;
        let [width, height] = self.texture_source_size(reference);
        if width == 0 || height == 0 || width as usize > side || height as usize > side {
            return None;
        }
        let layer_bytes = side * side * 4;
        let layer = mip
            .rgba8
            .get(reference.layer() as usize * layer_bytes..)?
            .get(..layer_bytes)?;
        let texels = layer
            .chunks_exact(side * 4)
            .take(height as usize)
            .flat_map(|row| &row[..width as usize * 4])
            .copied()
            .collect();
        Some(([width, height], texels))
    }

    /// Index of a shard reference's layer inside the flat per-layer arrays.
    fn flat_overlay_layer(&self, reference: TextureRef) -> Option<usize> {
        let shard = (reference.page() as usize).checked_sub(self.base_texture_page_count())?;
        let layers = self.overlay_page_layer_counts.get(shard).copied()?;
        let layer = reference.layer() as usize;
        (layer < layers).then(|| {
            self.overlay_page_layer_counts[..shard]
                .iter()
                .sum::<usize>()
                + layer
        })
    }

    /// Returns terrain mips in admitted source pixels, rebuilding legacy carrier art as needed.
    pub fn terrain_texture_page(
        &self,
        page: usize,
    ) -> Result<std::borrow::Cow<'_, TextureArray>, crate::AssetError> {
        let texture = &self
            .texture_pages
            .get(page)
            .ok_or_else(|| crate::AssetError::InvalidCompiledAssets {
                detail: "terrain texture page is out of range".into(),
            })?
            .texture;
        if page >= self.base_texture_page_count() && !self.overlay_texture_source_sizes.is_empty() {
            return Ok(std::borrow::Cow::Borrowed(texture));
        }
        crate::rebuild_legacy_terrain_mips(texture).map(std::borrow::Cow::Owned)
    }

    /// Number of materials in the carrier's table.
    #[must_use]
    pub fn material_count(&self) -> usize {
        self.materials.len()
    }

    /// True for the programmatic diagnostic runtime, which carries no registries.
    #[must_use]
    pub fn is_diagnostic(&self) -> bool {
        self.provenance == BlobProvenance::ZEROED
    }

    /// Returns whether the registry knows a network id, without counting misses.
    /// The diagnostic runtime has no registry and knows every id.
    #[must_use]
    pub fn is_known(&self, mode: NetworkIdMode, value: u32) -> bool {
        if self.is_diagnostic() {
            return true;
        }
        let index = match mode {
            NetworkIdMode::Sequential => Some(value),
            NetworkIdMode::Hashed => self.sequential_id_for_hash(value),
        };
        index.is_some_and(|index| (index as usize) < self.visuals.len())
    }

    /// Returns the exact sequential identity paired with a validated network
    /// hash. Coverage tooling uses this rather than visual equality because
    /// distinct states may intentionally share byte-identical visuals.
    #[must_use]
    pub fn sequential_id_for_hash(&self, network_hash: u32) -> Option<u32> {
        self.hashed.get(network_hash)
    }

    /// Every network hash the registry names with its sequential ID, in ascending hash order.
    pub fn network_hashes(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.hashed.entries().iter().copied()
    }

    /// Returns the unique network identity marked as air by the validated
    /// runtime registry. The lookup is bounded by the decoded visual and hash
    /// table limits and fails closed when either identity is ambiguous.
    #[must_use]
    pub fn air_network_id(&self, mode: NetworkIdMode) -> Option<u32> {
        let mut air_visuals = self.visuals.iter().enumerate().filter(|(_, visual)| {
            visual.flags.contains(BlockFlags::AIR)
                && visual.contributor_role == ContributorRole::Air
        });
        let sequential_id = u32::try_from(air_visuals.next()?.0).ok()?;
        if air_visuals.next().is_some() {
            return None;
        }
        if mode == NetworkIdMode::Sequential {
            return Some(sequential_id);
        }

        let mut air_hashes = self
            .hashed
            .entries()
            .iter()
            .filter(|(_, mapped_id)| *mapped_id == sequential_id)
            .map(|(network_hash, _)| *network_hash);
        let network_hash = air_hashes.next()?;
        if air_hashes.next().is_some() {
            return None;
        }
        Some(network_hash)
    }

    /// Number of sequential visual records in the validated runtime blob.
    #[must_use]
    pub const fn visual_count(&self) -> usize {
        self.visuals.len()
    }

    /// Number of unique network-hash mappings in the validated runtime blob.
    #[must_use]
    pub const fn hashed_count(&self) -> usize {
        self.hashed.len()
    }

    #[must_use]
    pub fn material(&self, id: u32) -> Material {
        self.materials.get(id as usize).copied().unwrap_or_else(|| {
            self.record_missing();
            self.materials[0]
        })
    }
    /// The applied overlay's server texture-set maps, if any.
    #[must_use]
    pub fn server_enhanced(
        &self,
    ) -> Option<&std::sync::Arc<crate::texture::EnhancedTextureAssets>> {
        self.server_enhanced.as_ref()
    }

    #[must_use]
    pub const fn materials(&self) -> &[Material] {
        &self.materials
    }
    /// Whether a quad's cull condition holds between its block's visual and the neighbour's.
    #[must_use]
    pub fn cull_condition_holds(
        &self,
        flags: u32,
        own: Option<u32>,
        neighbour: Option<u32>,
    ) -> bool {
        let condition = flags & crate::MODEL_QUAD_FLAG_CULL_CONDITION_MASK;
        if condition == 0 {
            return false;
        }
        let first = self.visuals.len() - self.cull_groups.len();
        let group = |id: Option<u32>| self.cull_groups.get((id? as usize).checked_sub(first)?);
        let (Some(own_group), Some(neighbour_group)) = (group(own), group(neighbour)) else {
            return false;
        };
        match condition {
            crate::MODEL_QUAD_FLAG_CULL_SAME_LAYER => {
                own_group[1] != 0 && own_group[1] == neighbour_group[1]
            }
            crate::MODEL_QUAD_FLAG_CULL_SAME_BLOCK => own_group[0] == neighbour_group[0],
            _ => own == neighbour,
        }
    }

    /// State-owned component for a template; ordinary carrier templates have no override.
    #[must_use]
    pub fn model_random_offset(
        &self,
        template: u32,
    ) -> Option<block_transform::random_offset::RandomOffsetComponent> {
        self.model_random_offsets
            .binary_search_by_key(&template, |entry| entry.0)
            .ok()
            .map(|index| self.model_random_offsets[index].1)
            .or_else(|| {
                let flags = self.model_templates.get(template as usize)?.flags;
                if flags & crate::model::MODEL_TEMPLATE_FLAG_SHORT_GRASS != 0 {
                    Some(block_transform::random_offset::SHORT_GRASS)
                } else if flags & crate::model::MODEL_TEMPLATE_FLAG_SPELEOTHEM != 0 {
                    Some(block_transform::random_offset::POINTED_DRIPSTONE)
                } else {
                    None
                }
            })
    }

    #[must_use]
    pub const fn model_templates(&self) -> &[ModelTemplate] {
        &self.model_templates
    }

    /// Returns the separate pot-content model paired with this block's world model.
    #[must_use]
    pub fn potted_model_template(&self, mode: NetworkIdMode, id: u32) -> Option<u32> {
        let block = self.resolve(mode, id);
        let template = block.model_template()?.checked_sub(1)?;
        (block.is_known()
            && self.model_templates.get(template as usize)?.flags
                == crate::MODEL_TEMPLATE_FLAG_POTTED_PLANT)
            .then_some(template)
    }
    #[must_use]
    pub const fn model_quads(&self) -> &[ModelQuad] {
        &self.model_quads
    }
    #[must_use]
    pub const fn animations(&self) -> &[Animation] {
        &self.animations
    }
    #[must_use]
    pub const fn animation_frames(&self) -> &[TextureRef] {
        &self.animation_frames
    }
    #[must_use]
    pub const fn texture_pages(&self) -> &[TexturePage] {
        &self.texture_pages
    }
    /// Number of retained base carrier pages before any session overlay shards.
    pub fn base_texture_page_count(&self) -> usize {
        self.texture_pages.len() - self.overlay_page_layer_counts.len()
    }
    /// Overlay texture shards appended after all base pages, in reference page order.
    pub fn texture_shards(&self) -> impl ExactSizeIterator<Item = &TextureArray> {
        let first = self.base_texture_page_count();
        self.texture_pages[first..].iter().map(|page| &page.texture)
    }
    /// Layer count of each overlay shard, parallel to the shards.
    #[must_use]
    pub fn overlay_page_layer_counts(&self) -> &[usize] {
        &self.overlay_page_layer_counts
    }
    #[must_use]
    pub const fn texture_array(&self) -> &TextureArray {
        &self.texture_pages[0].texture
    }
    #[must_use]
    pub const fn biome_assets(&self) -> &CompiledBiomeAssets {
        &self.biomes
    }

    /// Whether a session overlay changed this base visual's face art, so art prepared from the
    /// startup carrier, such as carried cube sheets, no longer matches its terrain.
    #[must_use]
    pub fn is_retextured(&self, visual: crate::BlockVisualId) -> bool {
        self.retextured_visuals.binary_search(&visual.0).is_ok()
    }

    /// Returns the validated carrier identity; synthetic and composed assets have none.
    pub const fn carrier_identity(&self) -> Option<[u8; 32]> {
        self.carrier_identity
    }

    /// Returns the exact source identities embedded by the compiler: the
    /// canonical vanilla source manifest plus each consumed registry input.
    /// Startup compares these against the checkout-pinned expectations and
    /// rejects stale or foreign carriers. The programmatic diagnostic runtime
    /// carries [`BlobProvenance::ZEROED`] because it claims no source.
    #[must_use]
    pub const fn provenance(&self) -> &BlobProvenance {
        &self.provenance
    }
    #[must_use]
    pub fn missing_count(&self) -> u64 {
        self.missing.load(Ordering::Relaxed)
    }
    fn record_missing(&self) {
        self.missing.fetch_add(1, Ordering::Relaxed);
    }
}

//! Ice and water share vanilla terrain-blend layer 3, including its face order.

use crate::chunk::*;
use bevy::render::render_resource::CachedRenderPipelineId;
use render_scene::{ChunkRenderInstance, ChunkTextureAssetIdentity, ChunkTextureAssets};
use std::sync::Weak;

mod batch;
mod command;
pub(crate) mod plan;
#[cfg(test)]
mod tests;

pub(in crate::chunk) use batch::MixedUpload;
pub(in crate::chunk) use command::DrawMixedTerrainCommands;
use plan::{MixedTerrainSegment, merge_faces};

// A plan cannot have more segments than its admitted face references. The old
// independent 4096 cap was reached by ordinary ice/water views and incorrectly
// switched them to separate, non-interleaved draws. Keep the existing bounded
// reference-work admission rather than a smaller, order-corrupting draw cap.
const MAX_MIXED_TERRAIN_SEGMENTS_PER_FRAME: usize = DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME;
const DIAGNOSTIC_INTERVAL: Duration = Duration::from_secs(5);

/// Everything a merged order depends on except the water order itself, compared separately.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MixedPlanIdentity {
    asset_identity: ChunkTextureAssetIdentity,
    tint_identity: ChunkBiomeTintIdentity,
    model: TransparentModelAllocationIdentity,
    model_revision: u64,
    water: TransparentAllocationIdentity,
    class: FaceOrderClass,
}

struct CachedMixedPlan {
    identity: MixedPlanIdentity,
    water_refs: Box<[PackedTransparentDrawRef]>,
    segments: Vec<MixedTerrainSegment>,
}

struct MixedTerrainDraw {
    plan: Arc<CachedMixedPlan>,
    view_entity: Entity,
    water_generation: ViewSortGeneration,
    water_slot: u8,
    /// Water segment ranges are relative to this snapshot range.
    water_range: Range<u32>,
    batch: Option<(CachedRenderPipelineId, Range<u32>)>,
}

/// Both immutable slices must still be the same, even across view and arena resets.
struct WaterSource {
    allocations: Weak<[TransparentAllocationIdentity]>,
    refs: Weak<[PackedTransparentDrawRef]>,
}

impl WaterSource {
    /// Keeps pointer identities unique until the next queue pass.
    fn new(snapshot: &TransparentOrderedSnapshot) -> Self {
        Self {
            allocations: Arc::downgrade(&snapshot.key.sorted_allocations),
            refs: Arc::downgrade(&snapshot.refs),
        }
    }

    /// Identical slots need neither a second allocation lookup nor a face-by-face comparison.
    fn matches(&self, snapshot: &TransparentOrderedSnapshot) -> bool {
        std::ptr::eq(
            self.allocations.as_ptr(),
            Arc::as_ptr(&snapshot.key.sorted_allocations),
        ) && std::ptr::eq(self.refs.as_ptr(), Arc::as_ptr(&snapshot.refs))
    }
}

#[derive(Default)]
struct PreviousPlans {
    draws: Vec<MixedTerrainDraw>,
    water: Option<WaterSource>,
    cursor: usize,
}

impl PreviousPlans {
    /// Both passes visit unique water keys in increasing order.
    fn find(&mut self, key: SubChunkKey) -> Option<&MixedTerrainDraw> {
        while let Some(draw) = self.draws.get(self.cursor) {
            match draw.plan.identity.water.key.cmp(&key) {
                std::cmp::Ordering::Less => self.cursor += 1,
                std::cmp::Ordering::Equal => return Some(draw),
                std::cmp::Ordering::Greater => return None,
            }
        }
        None
    }
}

#[derive(Default)]
struct MixedFrameStats {
    chunks: usize,
    refs: usize,
    segments: usize,
    draws_saved: usize,
    address_fallbacks: usize,
    reference_budget_fallbacks: usize,
    segment_budget_fallbacks: usize,
}

#[derive(Resource, Default)]
pub(in crate::chunk) struct MixedTerrainRuntime {
    frame: Vec<MixedTerrainDraw>,
    water: Option<WaterSource>,
    previous: PreviousPlans,
    batch_refs: Vec<[u32; 2]>,
    planned_refs: usize,
    stats: MixedFrameStats,
    last_diagnostic: Option<Instant>,
}

impl MixedTerrainRuntime {
    pub(in crate::chunk) fn begin_frame(&mut self) {
        std::mem::swap(&mut self.previous.draws, &mut self.frame);
        self.frame.clear();
        self.previous.water = self.water.take();
        self.previous.cursor = 0;
        self.planned_refs = 0;
        self.stats = MixedFrameStats::default();
    }

    pub(in crate::chunk) fn finish_frame(&mut self) {
        self.previous.draws.clear();
        self.previous.water = None;
        let now = Instant::now();
        if self.stats.chunks
            + self.stats.address_fallbacks
            + self.stats.reference_budget_fallbacks
            + self.stats.segment_budget_fallbacks
            == 0
            || self
                .last_diagnostic
                .is_some_and(|last| now.duration_since(last) < DIAGNOSTIC_INTERVAL)
        {
            return;
        }
        self.last_diagnostic = Some(now);
        bevy::log::info!(
            chunks = self.stats.chunks,
            refs = self.stats.refs,
            segments = self.stats.segments,
            draws_saved = self.stats.draws_saved,
            address_fallbacks = self.stats.address_fallbacks,
            reference_budget_fallbacks = self.stats.reference_budget_fallbacks,
            segment_budget_fallbacks = self.stats.segment_budget_fallbacks,
            "native mixed transparent terrain order"
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::chunk) fn plan(
        &mut self,
        view_entity: Entity,
        camera: Vec3,
        entity: Entity,
        instance: &ChunkRenderInstance,
        allocation: &GpuChunkAllocation,
        models: &TransparentModelSortRuntime,
        assets: &ChunkTextureAssets,
        snapshot: &TransparentOrderedSnapshot,
        group: &TransparentLiquidPhaseGroup,
    ) -> Option<u32> {
        let budget_fallbacks =
            self.stats.reference_budget_fallbacks + self.stats.segment_budget_fallbacks;
        let result = self.plan_validated(
            view_entity,
            camera,
            entity,
            instance,
            allocation,
            models,
            assets,
            snapshot,
            group,
        );
        if result.is_none()
            && budget_fallbacks
                == self.stats.reference_budget_fallbacks + self.stats.segment_budget_fallbacks
        {
            self.stats.address_fallbacks += 1;
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_validated(
        &mut self,
        view_entity: Entity,
        camera: Vec3,
        entity: Entity,
        instance: &ChunkRenderInstance,
        allocation: &GpuChunkAllocation,
        models: &TransparentModelSortRuntime,
        assets: &ChunkTextureAssets,
        snapshot: &TransparentOrderedSnapshot,
        group: &TransparentLiquidPhaseGroup,
    ) -> Option<u32> {
        let same_slot = self
            .previous
            .water
            .as_ref()
            .is_some_and(|water| water.matches(snapshot));
        let previous = self.previous.find(group.key);
        let water = if let Some(draw) = previous.filter(|_| same_slot) {
            &draw.plan.identity.water
        } else {
            snapshot.key.allocation(group.key)?
        };
        if water.mesh_generation != allocation.generation
            || water.metadata_index != allocation.metadata_index
            || !transparent_model_allocation_matches(instance, allocation)
            || snapshot.key.asset_identity != assets.identity()
            || allocation.liquid_range.as_ref() != Some(&water.liquid_range)
        {
            return None;
        }
        let model = TransparentModelAllocationIdentity {
            entity,
            key: allocation.key,
            generation: allocation.generation,
            model_range: allocation.model_range.clone()?,
            draw_range: allocation.transparent_model_draw_range.clone()?,
        };
        let order = models.draw_orders.get(&model)?;
        camera.is_finite().then_some(())?;
        let identity = MixedPlanIdentity {
            asset_identity: assets.identity(),
            tint_identity: snapshot.key.tint_identity,
            model,
            model_revision: order.revision,
            water: water.clone(),
            class: TransparentFaceMetric::new(camera).class(group.key),
        };
        let water_refs = snapshot
            .refs()
            .get(group.ref_range.start as usize..group.ref_range.end as usize)?;
        let refs = order.words.len().checked_add(water_refs.len())?;
        // A far plan survives camera motion within its class; only changed inputs merge again.
        let plan = if let Some(draw) = previous.filter(|draw| {
            draw.plan.identity == identity
                && ((same_slot && draw.water_range == group.ref_range)
                    || *draw.plan.water_refs == *water_refs)
        }) {
            Arc::clone(&draw.plan)
        } else {
            if self.planned_refs.saturating_add(refs) > DEFAULT_TRANSPARENT_UPLOAD_REFS_PER_FRAME {
                self.stats.reference_budget_fallbacks += 1;
                return None;
            }
            self.planned_refs += refs;
            let faces =
                plan::collect_faces(instance, allocation, &order.words, assets, water_refs)?;
            let Some(segments) = merge_faces(
                group.key,
                camera,
                faces,
                MAX_MIXED_TERRAIN_SEGMENTS_PER_FRAME.saturating_sub(self.stats.segments),
            ) else {
                self.stats.segment_budget_fallbacks += 1;
                return None;
            };
            Arc::new(CachedMixedPlan {
                identity,
                water_refs: water_refs.into(),
                segments,
            })
        };
        if self.stats.segments.saturating_add(plan.segments.len())
            > MAX_MIXED_TERRAIN_SEGMENTS_PER_FRAME
        {
            self.stats.segment_budget_fallbacks += 1;
            return None;
        }
        let index = u32::try_from(self.frame.len()).ok()?;
        self.stats.chunks += 1;
        self.stats.refs += refs;
        self.stats.segments += plan.segments.len();
        self.water.get_or_insert_with(|| WaterSource::new(snapshot));
        self.frame.push(MixedTerrainDraw {
            plan,
            view_entity,
            water_generation: snapshot.generation(),
            water_slot: snapshot.buffer_slot(),
            water_range: group.ref_range.clone(),
            batch: None,
        });
        Some(index)
    }
}

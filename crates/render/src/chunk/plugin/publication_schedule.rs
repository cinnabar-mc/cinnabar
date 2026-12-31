use crate::runtime_profile_trace::SetupBoundary;
use bevy::{ecs::schedule::Schedule, prelude::*, render::RenderSystems};

/// The queues capture allocation identities and water-ref ranges. Publish all
/// geometry and sort updates before either queue, rather than replacing those
/// ranges in Bevy's later PrepareResources stage after they have been queued.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ChunkPublicationStage {
    CoverageBegin,
    FarTiles,
    Attributes,
    Geometry,
    Coverage,
    LiquidSort,
    ModelSort,
}

/// Publishes geometry and deferred admission changes before every terrain draw queue, and after
/// the profiler closes its setup section.
pub(in crate::chunk) fn configure_chunk_publication(schedule: &mut Schedule) {
    schedule.configure_sets(
        (
            ChunkPublicationStage::CoverageBegin.run_if(crate::fast_replay::full_frame),
            ChunkPublicationStage::FarTiles.run_if(crate::fast_replay::full_frame),
            ChunkPublicationStage::Attributes.run_if(crate::fast_replay::full_frame),
            ChunkPublicationStage::Geometry.run_if(crate::fast_replay::full_frame),
            ChunkPublicationStage::Coverage.run_if(crate::fast_replay::full_frame),
            ChunkPublicationStage::LiquidSort,
            ChunkPublicationStage::ModelSort,
        )
            .chain()
            .after(RenderSystems::PrepareViews)
            .after(SetupBoundary::End)
            .before(RenderSystems::Queue),
    );
}

#[cfg(test)]
mod tests;

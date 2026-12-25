use super::*;
use render_scene::RuntimeStage;
use std::sync::LazyLock;

/// Reads the shared UI diagnostic flag once; ordinary rendering never formats a report.
pub(crate) fn ui_profiling_requested() -> bool {
    static REQUESTED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("CINNABAR_GPU_UI").as_deref() == Ok("1"));
    *REQUESTED
}

/// Attaches supported owned-pass queries without adding marker passes or submissions.
pub(crate) fn render_pass_timestamps(
    world: &World,
    stage: RuntimeStage,
) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    world.get_resource::<GpuTimestamps>()?.render_pass(stage)
}

/// Times an existing compute pass only in detailed non-Metal frames.
pub(crate) fn compute_pass_timestamps(
    world: &World,
    stage: RuntimeStage,
) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
    let timestamps = world.get_resource::<GpuTimestamps>()?;
    if cfg!(target_os = "macos") || !timestamps.pass_detail {
        return None;
    }
    let span = timestamps.open_pass(stage)?;
    Some(wgpu::ComputePassTimestampWrites {
        query_set: span.queries,
        beginning_of_pass_write_index: Some(span.begin),
        end_of_pass_write_index: Some(span.begin + 1),
    })
}

/// Separates owned UI passes only when requested, retaining the legacy category otherwise.
pub(crate) fn ui_pass_timestamps(
    world: &World,
    category: RuntimeStage,
) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    debug_assert!(RuntimeStage::GPU_UI.contains(&category));
    let timestamps = world.get_resource::<GpuTimestamps>()?;
    let stage = if timestamps.ui_categories {
        category
    } else {
        RuntimeStage::GpuUi
    };
    timestamps.render_pass(stage)
}

impl GpuTimestamps {
    /// Times an owned pack render pass on detailed Metal frames without marker passes.
    pub(crate) fn shaderpack_render_pass(
        &self,
        stage: RuntimeStage,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let span = self.shaderpack_owned_span(stage, cfg!(target_os = "macos"))?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: span.queries,
            beginning_of_pass_write_index: Some(span.begin),
            end_of_pass_write_index: Some(span.begin + 1),
        })
    }

    /// Claims pack queries only when the backend needs owned passes and detail is requested.
    pub(super) fn shaderpack_owned_span(
        &self,
        stage: RuntimeStage,
        owned_passes: bool,
    ) -> Option<Span<'_>> {
        if !owned_passes || !self.pass_detail {
            return None;
        }
        self.open_pass(stage)
    }

    /// Times an owned pack compute pass under the same policy as pack render passes.
    pub(crate) fn shaderpack_compute_pass(
        &self,
        stage: RuntimeStage,
    ) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let writes = self.shaderpack_render_pass(stage)?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: writes.query_set,
            beginning_of_pass_write_index: writes.beginning_of_pass_write_index,
            end_of_pass_write_index: writes.end_of_pass_write_index,
        })
    }

    /// UI diagnostics replace enclosing graph spans to avoid counting the same work twice.
    pub(super) fn graph_span_enabled(&self, stage: RuntimeStage) -> bool {
        !cfg!(target_os = "macos")
            && !(self.ui_categories
                && (stage == RuntimeStage::GpuUi || RuntimeStage::GPU_UI.contains(&stage)))
    }

    /// Uses owned queries for UI diagnostics, and on detailed frames for every Metal pass and for
    /// terrain culling elsewhere.
    pub(super) fn render_pass(
        &self,
        stage: RuntimeStage,
    ) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let ui_pass = self.ui_categories
            && (stage == RuntimeStage::GpuUi || RuntimeStage::GPU_UI.contains(&stage));
        let culling = matches!(
            stage,
            RuntimeStage::GpuTerrainLate | RuntimeStage::GpuCullRaster
        );
        // Graph marks time every other pass outside Metal, which cannot place marks between passes.
        let owned = if cfg!(target_os = "macos") {
            !culling
        } else {
            culling
        };
        let timed = ui_pass || (self.pass_detail && owned);
        if !timed {
            return None;
        }
        let span = self.open_pass(stage)?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: span.queries,
            beginning_of_pass_write_index: Some(span.begin),
            end_of_pass_write_index: Some(span.begin + 1),
        })
    }
}

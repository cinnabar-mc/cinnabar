//! Render frames that reuse the previous extraction and its GPU publications.

use bevy::{
    core_pipeline::core_3d::{AlphaMask3d, Opaque3d, Transparent3d},
    prelude::*,
    render::{
        batching::gpu_preprocessing::{GpuPreprocessingMode, GpuPreprocessingSupport},
        pipelined_rendering::FastRenderFrame,
        render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases},
        view::{ExtractedView, NoIndirectDrawing},
    },
};
use render_scene::FastReplayPatch;

/// Missing input keeps ordinary preparation enabled, including in isolated render apps.
pub(crate) fn full_frame(
    frame: Option<Res<FastRenderFrame>>,
    patch: Option<Res<FastReplayPatch>>,
) -> bool {
    !frame.is_some_and(|frame| frame.0) || patch.is_none()
}

/// Reopen bins dropped at cleanup and retire transient draws normally cleared by extraction.
pub(crate) fn reset_phases(
    views: Query<(&ExtractedView, Has<NoIndirectDrawing>), With<Camera3d>>,
    support: Option<Res<GpuPreprocessingSupport>>,
    mut opaque: Option<ResMut<ViewBinnedRenderPhases<Opaque3d>>>,
    mut masked: Option<ResMut<ViewBinnedRenderPhases<AlphaMask3d>>>,
    mut transparent: Option<ResMut<ViewSortedRenderPhases<Transparent3d>>>,
) {
    for (view, direct) in &views {
        let id = view.retained_view_entity;
        let mode = support
            .as_ref()
            .map_or(GpuPreprocessingMode::None, |support| {
                support.min(if direct {
                    GpuPreprocessingMode::PreprocessingOnly
                } else {
                    GpuPreprocessingMode::Culling
                })
            });
        if let Some(phases) = opaque.as_mut() {
            phases.prepare_for_new_frame(id, mode);
        }
        if let Some(phases) = masked.as_mut() {
            phases.prepare_for_new_frame(id, mode);
        }
        if let Some(phases) = transparent.as_mut() {
            phases.prepare_for_new_frame(id);
        }
    }
}

#[derive(SystemSet, Debug, Clone, Eq, PartialEq, Hash)]
pub(crate) struct ReplayDecision;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
pub(crate) mod draws;

#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
pub(crate) mod native;

#[cfg(any(
    test,
    target_os = "windows",
    target_os = "linux",
    target_os = "android"
))]
/// Native replay needs a complete draw list for the acquired single-sample image.
fn eligible<T>(
    backend: wgpu::Backend,
    samples: u32,
    shaderpack: bool,
    direct: std::result::Result<T, render_scene::RawHalMiss>,
    non_opaque_host: bool,
) -> std::result::Result<T, render_scene::RawHalMiss> {
    use render_scene::RawHalMiss as Miss;
    let output = direct?;
    if !matches!(backend, wgpu::Backend::Vulkan | wgpu::Backend::Dx12) || samples != 1 || shaderpack
    {
        return Err(Miss::UnsupportedTarget);
    }
    if non_opaque_host {
        return Err(Miss::SkyHostNotOpaque);
    }
    Ok(output)
}

#[cfg(test)]
pub(crate) mod tests;

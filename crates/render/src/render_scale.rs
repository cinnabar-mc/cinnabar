//! Output dimensions retained when a view renders at a smaller internal resolution.
use bevy::prelude::{Component, UVec2};

/// Marks a reduced render view without changing its window, layout, or input coordinates.
#[derive(Component, Clone, Copy, Debug)]
pub struct RenderScaleOutput(pub UVec2);

/// Keeps the native UI target allocated and its pipelines compiled on a full-size view, so a
/// later reduction reuses them; the UI keeps drawing into the view itself.
#[derive(Component, Clone, Copy, Debug)]
pub struct RenderScaleReserve(pub UVec2);

/// Selects how reduced views are enlarged; [`render_api::UpscalingMode::DEFAULT`] when absent.
#[derive(bevy::prelude::Resource)]
pub struct RenderScaleUpscaling(pub render_api::UpscalingMode);

/// Applies internal camera sizes before allocation fallbacks inspect those dimensions.
#[derive(bevy::prelude::SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct RenderScaleSystems;

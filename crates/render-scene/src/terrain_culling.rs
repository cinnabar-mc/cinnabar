//! The shared terrain occlusion preference for main-world and render-world consumers.

use bevy::{prelude::Resource, render::extract_resource::ExtractResource};
use render_model::OpaqueDrawMode;

/// Disabling occlusion keeps frustum culling and all resident terrain intact.
#[derive(Resource, ExtractResource, Clone, Copy)]
#[extract_app(bevy::render::RenderApp)]
pub struct ChunkOcclusionCulling(pub bool);

impl Default for ChunkOcclusionCulling {
    fn default() -> Self {
        Self(render_api::DEFAULT_CHUNK_OCCLUSION_CULLING)
    }
}

/// Where opaque terrain sections are culled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerrainCulling {
    /// A compute cull compacts this frame's indirect draws.
    Gpu,
    /// Direct draws skip what earlier frames' read-back occlusion hid.
    GpuReadback,
    Cpu,
}

/// How this device draws opaque terrain, fixed once the renderer starts.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerrainDrawPath {
    pub draw_mode: OpaqueDrawMode,
    pub culling: TerrainCulling,
}

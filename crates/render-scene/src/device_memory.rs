//! Graphics memory and hardware tier of the adapter the renderer selected.

use bevy::{prelude::Resource, render::extract_resource::ExtractResource};

/// Installed memory and the selected adapter's working-set recommendation, sampled at startup.
#[derive(Resource, ExtractResource, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[extract_app(bevy::render::RenderApp)]
pub struct GraphicsMemory {
    pub physical_bytes: u64,
    /// Zero for shared-memory adapters and backends that report no dedicated memory.
    pub dedicated_bytes: u64,
    pub recommended_working_set_bytes: Option<u64>,
}

/// Hardware tier of this device. Published by the shell with [`GraphicsMemory`].
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceTier(pub render_api::HardwareTier);

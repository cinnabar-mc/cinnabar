//! Checked indirect-command storage for terrain draws.

use crate::chunk::gpu_cull::model::{OFFSET_CORNERS, OFFSET_ENTRY_BYTES};
use crate::chunk::*;

/// Bytes of one indirect command's vertex offsets.
pub(in crate::chunk) const INDIRECT_OFFSET_BYTES: u64 = OFFSET_CORNERS as u64 * OFFSET_ENTRY_BYTES;

/// `None` when the device is out of memory for it.
pub(in crate::chunk) fn create_indirect_buffer(
    render_device: &RenderDevice,
    command_capacity: usize,
) -> Option<Buffer> {
    crate::gpu_allocation::terrain_buffer(
        render_device,
        &indirect_buffer_descriptor(command_capacity),
    )
}

/// The vertex offsets of `command_capacity` indirect commands; `None` when out of memory.
pub(in crate::chunk) fn create_indirect_offset_buffer(
    render_device: &RenderDevice,
    command_capacity: usize,
) -> Option<Buffer> {
    crate::gpu_allocation::terrain_buffer(
        render_device,
        &indirect_offset_buffer_descriptor(command_capacity),
    )
}

/// Describes the vertex offsets of `command_capacity` indirect commands.
pub(in crate::chunk::gpu) fn indirect_offset_buffer_descriptor(
    command_capacity: usize,
) -> BufferDescriptor<'static> {
    BufferDescriptor {
        label: Some("packed chunk indirect offsets"),
        size: command_capacity as u64 * INDIRECT_OFFSET_BYTES,
        usage: BufferUsages::VERTEX
            | BufferUsages::COPY_DST
            | if cfg!(test) {
                BufferUsages::COPY_SRC
            } else {
                BufferUsages::empty()
            },
        mapped_at_creation: false,
    }
}

/// Describes the shared indexed indirect-command buffer at its requested capacity.
pub(in crate::chunk::gpu) fn indirect_buffer_descriptor(
    command_capacity: usize,
) -> BufferDescriptor<'static> {
    BufferDescriptor {
        label: Some("packed chunk indirect commands"),
        size: command_capacity as u64 * INDEXED_INDIRECT_BYTES,
        usage: BufferUsages::INDIRECT
            | BufferUsages::COPY_DST
            | if cfg!(test) {
                BufferUsages::COPY_SRC
            } else {
                BufferUsages::empty()
            },
        mapped_at_creation: false,
    }
}

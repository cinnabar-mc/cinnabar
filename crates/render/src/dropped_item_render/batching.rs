//! Keeps intersecting copies in submission order while grouping independent opaque draws.

use super::*;
use render_model::DroppedItemInstance;

pub(super) struct CopyOrder {
    slot: usize,
    min: glam::Vec3,
    max: glam::Vec3,
    key: (bool, u32),
    cull: bool,
}

/// Extends model bounds by the shader's affine rounding and the subpixel position remainder.
fn interval(range: &ItemMeshRange, item: &DroppedItemInstance) -> (glam::Vec3, glam::Vec3) {
    let rows = item.world_from_item;
    let center = glam::Vec3::from_array(rows.map(|row| row[3]));
    let radius = glam::Vec3::from_array(
        rows.map(|[x, y, z, _]| glam::Vec3::new(x, y, z).abs().dot(range.extent)),
    ) + glam::Vec3::from_array(item.position_remainder).abs();
    let padded = radius + (center.abs() + radius) * (8.0 * f32::EPSILON);
    if range.bounds.is_none() || !padded.is_finite() {
        return (glam::Vec3::NEG_INFINITY, glam::Vec3::INFINITY);
    }
    (center - padded, center + padded)
}

/// Equal-depth fragments can replace one another. Give overlapping intervals one sort key.
fn sort(copies: &mut [CopyOrder]) {
    if copies.len() < 2 || copies.is_sorted_by_key(|copy| copy.key) {
        return;
    }
    let mut lo = copies[0].min;
    let mut hi = copies[0].max;
    for copy in &copies[1..] {
        lo = lo.min(copy.min);
        hi = hi.max(copy.max);
    }
    let axis = (hi - lo).max_position();
    copies.sort_unstable_by(|a, b| a.min[axis].total_cmp(&b.min[axis]));
    let mut end = f32::NEG_INFINITY;
    let mut key = copies[0].key;
    for copy in &mut *copies {
        if copy.min[axis] > end {
            key = copy.key;
        }
        end = end.max(copy.max[axis]);
        copy.key = key;
    }
    copies.sort_unstable_by_key(|copy| (copy.key, copy.slot));
}

/// Packs the instance buffer in the same order the render pass will consume it.
pub(super) fn collect(
    scene: &DroppedItemScene,
    terrain: &TerrainItemMeshGenerations,
    device: &RenderDevice,
    gpu: &mut ItemGpu,
    draws: &mut Vec<ItemDraw>,
    instances: &mut Vec<GpuItemInstance>,
) {
    let copies = &mut gpu.order;
    copies.clear();
    let ordinary = scene.instances.iter().enumerate();
    let candidates = scene
        .terrain_instances
        .iter()
        .enumerate()
        .filter(|(_, candidate)| terrain.visible(candidate))
        .map(|(i, candidate)| (i + scene.instances.len(), &candidate.instance));
    for (slot, item) in ordinary.chain(candidates) {
        let Some(range) = gpu
            .ranges
            .get(item.model as usize)
            .filter(|range| !range.vertices.is_empty())
        else {
            continue;
        };
        let rows = item
            .world_from_item
            .map(|[x, y, z, _]| glam::Vec3::new(x, y, z));
        let cull = range.cull_back && rows[0].dot(rows[1].cross(rows[2])) > 0.0;
        let (min, max) = interval(range, item);
        copies.push(CopyOrder {
            slot,
            min,
            max,
            key: (!cull, item.model),
            cull,
        });
    }
    let Some(atlas) = &gpu._atlas else { return };
    let side = atlas.width();
    let lights = if scene.dynamic.is_empty() {
        0
    } else {
        (scene.dynamic_light.len() + 1).min(DYNAMIC_LIGHT_LEVELS)
    };
    let capacity = reserve_instances(
        device,
        &mut gpu.instance_buffer,
        &mut gpu.instance_growth,
        copies.len() + lights,
    );
    // Under memory pressure keep the nearest copies before batching changes draw order.
    copies.truncate(capacity - lights);
    sort(copies);
    for copy in copies {
        let item = scene.instances.get(copy.slot).unwrap_or_else(|| {
            &scene.terrain_instances[copy.slot - scene.instances.len()].instance
        });
        let range = &gpu.ranges[item.model as usize];
        draws.push(ItemDraw {
            vertices: range.vertices.clone(),
            instance: instances.len() as u32,
            cull_back: copy.cull,
            bounds: range
                .bounds
                .and_then(|bounds| bounds.transformed(item.world_from_item)),
        });
        instances.push(glint::pack_instance(item, range.placement(side)));
    }
}

/// Grows geometrically and retries allocation failures while the prior buffer remains usable.
fn reserve_instances(
    device: &RenderDevice,
    buffer: &mut Buffer,
    retry: &mut crate::gpu_allocation::UploadRetry,
    count: usize,
) -> usize {
    let stride = size_of::<GpuItemInstance>() as u64;
    let bytes = count as u64 * stride;
    if bytes <= buffer.size() {
        retry.record(true, None);
    } else if buffer.size() < device.limits().max_buffer_size
        && (!retry.failed() || retry.take_ready())
    {
        let limit = device.limits().max_buffer_size;
        let grown = crate::gpu_allocation::buffer(
            device,
            &BufferDescriptor {
                label: Some("dropped item instances"),
                size: bytes.next_power_of_two().min(limit),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
        );
        retry.record(grown.is_some(), None);
        if let Some(grown) = grown {
            *buffer = grown;
        }
    }
    (buffer.size() / stride) as usize
}

/// Compare packed bytes because terrain handoffs can change draws without changing the scene.
/// A replacement buffer needs its own copy even when its active prefix matches.
pub(super) fn upload_instances(
    gpu: &mut ItemGpu,
    uploads: &crate::upload_staging::FrameUploads,
    scene: &DroppedItemScene,
    previous_buffer: BufferId,
    instances: &[GpuItemInstance],
) {
    let bytes = bytemuck::cast_slice::<GpuItemInstance, u8>(instances);
    if !bytes.is_empty()
        && (gpu.instance_buffer.id() != previous_buffer
            || bytemuck::cast_slice::<_, u8>(&gpu.instance_scratch) != bytes)
    {
        uploads.write(&gpu.instance_buffer, 0, bytes);
        #[cfg(test)]
        {
            gpu.upload_calls += 1;
        }
    }
    gpu.dynamic_count = scene.dynamic.len() as u32;
    if !scene.dynamic.is_empty() {
        let bytes = bytemuck::cast_slice::<ItemMeshVertex, u8>(&scene.dynamic);
        if gpu.uploaded_dynamic.as_ref().is_none_or(|old| {
            !std::sync::Arc::ptr_eq(old, &scene.dynamic)
                && bytemuck::cast_slice::<_, u8>(old) != bytes
        }) {
            uploads.write(&gpu.dynamic_buffer, 0, bytes);
            #[cfg(test)]
            {
                gpu.upload_calls += 1;
            }
        }
        gpu.uploaded_dynamic = Some(scene.dynamic.clone());
    } else {
        gpu.uploaded_dynamic = None;
    }
    gpu.next_instances = std::mem::take(&mut gpu.instance_scratch);
}

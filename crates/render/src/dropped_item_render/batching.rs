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
    for (slot, item) in ordinary.chain(candidates).take(MAX_DROPPED_ITEM_INSTANCES) {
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

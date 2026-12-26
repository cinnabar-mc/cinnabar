//! Face order changes can update index ranges without rebuilding page runs or indirect draws.

use super::*;
use bevy::platform::hash::FixedHasher;
use rayon::prelude::*;
use std::borrow::Cow;
use std::hash::{BuildHasher, Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DrawKey {
    commands: u64,
    translucent: u64,
    near: Option<[u32; 3]>,
}

impl DrawInputs<'_> {
    /// Page runs depend on placements and eye cells. Only indices depend on face order.
    pub(crate) fn key(&self) -> DrawKey {
        let mut commands = FixedHasher.build_hasher();
        let mut translucent = FixedHasher.build_hasher();
        let mut near = None;
        let metric = self
            .face_eye
            .map(|eye| TransparentFaceMetric::new(eye.as_vec3()));
        self.sections.len().hash(&mut commands);
        for section in &self.sections {
            section.stamp.hash(&mut commands);
            if !section.translucent.is_empty()
                && let Some(metric) = metric
            {
                let class = metric.class(section_key(section));
                class.hash(&mut translucent);
                if let FaceOrderClass::Near(bits) = class {
                    near = Some(bits);
                }
            }
        }
        self.eye
            .map(|eye| eye.to_array().map(f64::to_bits))
            .hash(&mut commands);
        self.facing.map(eye_cells).hash(&mut commands);
        DrawKey {
            commands: commands.finish(),
            translucent: translucent.finish(),
            near,
        }
    }
}

impl ViewDraws {
    /// Returns the uploaded range if the existing commands still cover this view.
    pub(crate) fn refresh_indices(
        &mut self,
        inputs: &DrawInputs<'_>,
        key: DrawKey,
        queue: &RenderQueue,
    ) -> Option<Range<usize>> {
        if self.key?.commands != key.commands {
            return None;
        }
        if self.is_current(key) && key.near.is_none() {
            return Some(0..0);
        }
        let camera = inputs.face_eye?.as_vec3();
        let metric = TransparentFaceMetric::new(camera);
        let mut written = 0usize..0;
        for section in &inputs.sections {
            if let Some(range) = self.refresh_section(section, camera, metric, queue) {
                written.start = if written.is_empty() {
                    range.start
                } else {
                    written.start.min(range.start)
                };
                written.end = written.end.max(range.end);
            }
        }
        self.key = Some(key);
        Some(written)
    }

    /// Returns the exact range uploaded, leaving intervening sections on the GPU.
    pub(crate) fn refresh_section(
        &mut self,
        section: &ResidentFaces,
        camera: Vec3,
        metric: TransparentFaceMetric,
        queue: &RenderQueue,
    ) -> Option<Range<usize>> {
        let order = self.orders.get_mut(&section.stamp)?;
        let class = metric.class(section_key(section));
        let held = &mut self.translucent_indices[order.indices.clone()];
        let reusable = order.class == class
            && (matches!(class, FaceOrderClass::Far(_)) || order.camera == camera);
        order.class = class;
        order.camera = camera;
        if reusable || still_ordered(section, metric, held) {
            return None;
        }
        let indices = sorted_indices(section, camera);
        if held == indices.as_slice() {
            return None;
        }
        held.copy_from_slice(&indices);
        queue.write_buffer(
            self.translucent_buffer
                .as_ref()
                .expect("sorted indices have a buffer"),
            (order.indices.start * size_of::<u32>()) as u64,
            bytemuck::cast_slice(held),
        );
        Some(order.indices.clone())
    }

    /// Each section's order class from `eye` and its sorted indices, in the order given:
    /// borrowed where these lists hold them, otherwise sorted, in parallel.
    pub(super) fn section_orders(
        &self,
        sections: &[&ResidentFaces],
        eye: DVec3,
    ) -> Vec<(FaceOrderClass, Cow<'_, [u32]>)> {
        let camera = eye.as_vec3();
        let metric = TransparentFaceMetric::new(camera);
        let mut orders: Vec<_> = sections
            .iter()
            .map(|section| {
                let class = metric.class(section_key(section));
                let held = self
                    .orders
                    .get(&section.stamp)
                    .filter(|order| {
                        order.class == class
                            && (matches!(class, FaceOrderClass::Far(_)) || order.camera == camera)
                    })
                    .map(|order| &self.translucent_indices[order.indices.clone()]);
                (class, Cow::Borrowed(held.unwrap_or_default()))
            })
            .collect();
        // Gathered first so the few sections to sort spread over the threads.
        let unsorted: Vec<_> = sections
            .iter()
            .zip(&mut orders)
            .filter(|(_, order)| order.1.is_empty())
            .collect();
        unsorted.into_par_iter().for_each(|(section, order)| {
            order.1 = Cow::Owned(sorted_indices(section, camera));
        });
        orders
    }
}

/// A sub-quantum move can still swap two faces. Recheck strict distances and re-sort ambiguous ties.
fn still_ordered(section: &ResidentFaces, metric: TransparentFaceMetric, indices: &[u32]) -> bool {
    let metric = metric.for_chunk(section_key(section));
    let start = section.categories[GeometryCategory::Translucent.index()].start;
    let mut last = f32::INFINITY;
    for quad in indices.as_chunks::<{ FACE_INDICES.len() }>().0 {
        let index = quad[0] / 4;
        let Some(face) = section
            .translucent
            .get(index.wrapping_sub(start) as usize)
            .filter(|face| face.index == index)
        else {
            return false;
        };
        let distance = metric.distance(face.centroid);
        if !distance.total_cmp(&last).is_lt() {
            return false;
        }
        last = distance;
    }
    true
}

use bevy::prelude::Vec3;
use protocol::CameraAimAssistTargetMode;
use sim::PaletteWorld;
use std::sync::Arc;

use super::frame::{MAX_BLOCK_SAMPLE_RAYS, vector};
use super::{AimAssistCandidate, AimAssistCategory, AimAssistFrame, AimAssistFrustum, TargetKind};

pub(super) type BlockKey = ([i32; 3], [u64; 6]);

impl AimAssistFrame {
    /// Keep the first sample across both ticks, including its targetability and runtime ID.
    pub(super) fn remember_block(&mut self, hit: sim::CameraBlockHit) {
        let min = hit.selection_bounds.min;
        let max = hit.selection_bounds.max;
        let bounds = [min.x, min.y, min.z, max.x, max.y, max.z];
        // Match floating-point equality: signed zeros coincide and NaNs never do.
        let bits = bounds.map(|v| if v == 0.0 { 0 } else { v.to_bits() });
        if bounds.into_iter().any(f64::is_nan) || self.seen_blocks.insert((hit.block_pos, bits)) {
            self.blocks.push(hit);
        }
    }

    /// Odd ticks sample the upper half; even ticks append the lower half to the same cache.
    pub(super) fn capture_blocks(
        &mut self,
        blocks: &PaletteWorld<'_>,
        frustum: AimAssistFrustum,
        distance: f32,
        odd: bool,
    ) {
        let (right, up, half_width, half_height) = frustum.far_plane(distance);
        let columns = (half_width.ceil() as usize).saturating_mul(2);
        let rows = half_height.ceil() as usize;
        if columns.saturating_mul(rows).saturating_mul(2) > MAX_BLOCK_SAMPLE_RAYS {
            self.skipped_queries += 1;
            return;
        }
        if odd {
            self.seen_blocks.reserve(columns * rows * 2);
        }
        let row_offset = if odd { 0 } else { rows };
        let top_left =
            frustum.origin + frustum.forward * distance + right * half_width + up * half_height;
        for row in row_offset..row_offset + rows {
            for column in 0..columns {
                let end = top_left - right * column as f32 - up * row as f32;
                self.visibility_queries += 1;
                let hit = match blocks.camera_aim_ray(
                    vector(frustum.origin),
                    vector(end),
                    self.max_steps,
                    false,
                    self.target_liquids,
                ) {
                    Ok(hit) => hit,
                    Err(_) => {
                        self.skipped_queries += 1;
                        continue;
                    }
                };
                let Some(hit) = hit else {
                    continue;
                };
                self.remember_block(hit);
            }
        }
    }

    /// Visible face centers compete with actor centers using the same score function.
    pub(super) fn select_blocks<'a>(
        &mut self,
        blocks: &PaletteWorld<'_>,
        frustum: AimAssistFrustum,
        mode: CameraAimAssistTargetMode,
        rules: AimAssistCategory<'_>,
        identifier: impl Fn(u32) -> Option<&'a str>,
        tags: impl Fn(u32) -> &'a [Arc<str>],
    ) {
        self.ranked.clear();
        self.block_priorities.clear();
        for hit in &self.blocks {
            if !hit.targetable {
                continue;
            }
            let priority = self
                .block_priorities
                .entry(hit.runtime_id)
                .or_insert_with(|| {
                    rules.block_priority(identifier(hit.runtime_id)?, tags(hit.runtime_id))
                });
            let Some(priority) = *priority else {
                continue;
            };
            let minimum = render_vector(hit.selection_bounds.min);
            let maximum = render_vector(hit.selection_bounds.max);
            let center = (minimum + maximum) * 0.5;
            let extent = (maximum - minimum) * 0.5;
            for face in 0..6 {
                let normal = face_normal(face);
                let point = center + normal * extent;
                if (frustum.origin - point).dot(normal) <= 0.0 {
                    continue;
                }
                let candidate = AimAssistCandidate {
                    kind: TargetKind::Block {
                        position: hit.block_pos,
                        face,
                    },
                    minimum,
                    maximum,
                    point,
                    priority,
                    obstructed: false,
                };
                if let Some(target) = frustum.select(mode, [candidate])
                    && self.target.is_none_or(|old| target.score < old.score)
                {
                    self.ranked.push((self.ranked.len(), target));
                }
            }
        }
        self.rank_targets();
        for index in 0..self.ranked.len() {
            let (_, target) = self.ranked[index];
            let TargetKind::Block { face, .. } = target.kind else {
                unreachable!()
            };
            let start = target.point + face_normal(face) * 0.01;
            if !self.obstructed(blocks, start, frustum.origin) {
                self.target = Some(target);
                break;
            }
        }
    }
}

/// Converts world geometry into the camera's float coordinate space.
fn render_vector(value: sim::Vec3) -> Vec3 {
    Vec3::new(value.x as f32, value.y as f32, value.z as f32)
}

/// Uses the packet face order down, up, north, south, west, east.
fn face_normal(face: u8) -> Vec3 {
    match face {
        0 => Vec3::NEG_Y,
        1 => Vec3::Y,
        2 => Vec3::NEG_Z,
        3 => Vec3::Z,
        4 => Vec3::NEG_X,
        _ => Vec3::X,
    }
}

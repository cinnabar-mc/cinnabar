//! Smooth light of component block models, whose faces may have any size, angle and place around
//! their cell, unlike the whole block faces ordinary terrain samples light for.

use assets::MATERIAL_FLAG_DISABLE_AO;

use super::{
    HALO_SIDE, LightingInputs, MeshLightSample, add_normal, halo_index, maximum_light, pack_sample,
};
use crate::{LIGHT_SAMPLE_DARKNESS_SHIFT, PackedQuadLighting};

/// Distance in front of a face's centre at which its sample cell is taken.
const SAMPLE_OFFSET: f32 = 0.01;
/// Squared diagonal above which a face takes one light for all its corners.
const LARGEST_SMOOTH_DIAGONAL: f32 = 3.515_625;
/// Squared distance from a corner to the farthest cell centre it draws from.
const FARTHEST_CELL: f32 = 2.25;
/// Squared distance the sample cell weighs in at, wherever the corner lies.
const SAMPLE_CELL_DISTANCE: f32 = 0.75;
/// Keeps the weight of a cell centred on a corner finite.
const DISTANCE_BIAS: f32 = 0.001;
/// How far a cell's centre may lie behind the face and still count.
const BEHIND_FACE: f32 = 0.45;
/// Shade of a cell that darkens its neighbours; others are 1.
const DARKENED_SHADE: f32 = 0.2;
/// Fraction of a light level that must be passed to round up to the next.
const ROUND_UP_ABOVE: f32 = 0.9;

const CELLS: usize = 27;
/// The cells around a sample cell: itself, then those across a face, an edge and a corner.
const OFFSETS: [[i32; 3]; CELLS] = offsets();
/// The cells of [`OFFSETS`] one step nearer the sample cell, as a mask; light reaches a cell
/// through any of them.
const NEARER: [u32; CELLS] = nearer();

const fn offsets() -> [[i32; 3]; CELLS] {
    let mut offsets = [[0; 3]; CELLS];
    let mut length = 0;
    let mut steps = 0;
    while steps <= 3 {
        let mut cell = 0;
        while cell < CELLS as i32 {
            let offset: [i32; 3] = [cell / 9 - 1, cell / 3 % 3 - 1, cell % 3 - 1];
            if offset[0].abs() + offset[1].abs() + offset[2].abs() == steps {
                offsets[length] = offset;
                length += 1;
            }
            cell += 1;
        }
        steps += 1;
    }
    offsets
}

const fn nearer() -> [u32; CELLS] {
    let mut masks = [0; CELLS];
    let mut cell = 0;
    while cell < CELLS {
        let mut other = 0;
        while other < CELLS {
            if is_one_step_nearer(OFFSETS[other], OFFSETS[cell]) {
                masks[cell] |= 1 << other;
            }
            other += 1;
        }
        cell += 1;
    }
    masks
}

/// Whether `near` is `far` with exactly one of its steps undone.
const fn is_one_step_nearer(near: [i32; 3], far: [i32; 3]) -> bool {
    let mut undone = 0;
    let mut axis = 0;
    while axis < 3 {
        if near[axis] != far[axis] {
            if near[axis] != 0 {
                return false;
            }
            undone += 1;
        }
        axis += 1;
    }
    undone == 1
}

/// Bakes the face at `positions`, already turned with its model. `cells` keeps the surroundings
/// of the last face, as most faces of a model share their sample cell.
pub(super) fn bake_quad<I: LightingInputs + ?Sized>(
    inputs: &I,
    block: [i32; 3],
    positions: [[i16; 3]; 4],
    material_flags: u32,
    cells: &mut Option<Surroundings>,
) -> PackedQuadLighting {
    let corners = positions.map(|position| position.map(|value| f32::from(value) / 256.0));
    let normal = unit_normal(corners);
    let sample: [f32; 3] = std::array::from_fn(|axis| {
        corners.iter().map(|corner| corner[axis]).sum::<f32>() * 0.25 + normal[axis] * SAMPLE_OFFSET
    });
    let center = halo_cell(block, sample);
    let diagonal = subtract(corners[2], corners[0]);
    if material_flags & MATERIAL_FLAG_DISABLE_AO != 0
        || dot(diagonal, diagonal) > LARGEST_SMOOTH_DIAGONAL
    {
        let outward = std::array::from_fn(|axis| sample[axis] + normal[axis]);
        let light = maximum_light([
            inputs.sample(center),
            inputs.sample(halo_cell(block, outward)),
        ]);
        return PackedQuadLighting::new([pack_sample(light.block(), light.sky(), 0); 4]);
    }
    let surroundings = match cells.take() {
        Some(surroundings) if surroundings.center == center => surroundings,
        _ => Surroundings::gather(inputs, center),
    };
    let surroundings = cells.insert(surroundings);
    let middle: [f32; 3] = std::array::from_fn(|axis| (center[axis] - block[axis]) as f32 + 0.5);
    PackedQuadLighting::new(
        corners.map(|corner| surroundings.average(subtract(corner, middle), normal)),
    )
}

/// The light and shade of the cells around one sample cell; masks follow [`OFFSETS`].
pub(super) struct Surroundings {
    center: [i32; 3],
    light: [MeshLightSample; CELLS],
    /// Cells that darken their neighbours.
    darkened: u32,
    /// Cells that give no light: solid ones, and hidden ones.
    unlit: u32,
    /// Cells behind solid ones or outside the mesh's halo, which give neither light nor shade.
    hidden: u32,
}

impl Surroundings {
    fn gather<I: LightingInputs + ?Sized>(inputs: &I, center: [i32; 3]) -> Self {
        let mut cells = Self {
            center,
            light: [MeshLightSample::default(); CELLS],
            darkened: 0,
            unlit: 0,
            hidden: 0,
        };
        for (index, offset) in OFFSETS.into_iter().enumerate() {
            let bit = 1_u32 << index;
            let coordinate = add_normal(center, offset);
            let behind_solid = index > 0 && NEARER[index] & !cells.unlit == 0;
            if behind_solid || halo_index(coordinate).is_none() {
                cells.unlit |= bit;
                cells.hidden |= bit;
                continue;
            }
            let cell = inputs.cell(coordinate);
            cells.light[index] = cell.light;
            cells.darkened |= u32::from(cell.shade_darkened) << index;
            cells.unlit |= u32::from(cell.occludes) << index;
        }
        cells
    }

    /// The packed sample of a face corner, relative to the middle of the sample cell: nearby
    /// cells in front of the face, weighted by inverse squared distance.
    fn average(&self, corner: [f32; 3], normal: [f32; 3]) -> u16 {
        let mut skipped = self.hidden;
        let (mut block, mut sky, mut light_weight) = (0.0_f32, 0.0_f32, 0.0_f32);
        let (mut shade, mut shade_weight) = (0.0_f32, 0.0_f32);
        for (index, offset) in OFFSETS.into_iter().enumerate() {
            let bit = 1_u32 << index;
            if skipped & bit != 0 {
                continue;
            }
            let towards: [f32; 3] = std::array::from_fn(|axis| offset[axis] as f32 - corner[axis]);
            let distance = if index == 0 {
                SAMPLE_CELL_DISTANCE
            } else {
                dot(towards, towards)
            };
            if distance > FARTHEST_CELL || (index > 0 && NEARER[index] & !skipped == 0) {
                skipped |= bit;
                continue;
            }
            if dot(towards, normal) < -BEHIND_FACE {
                continue;
            }
            let weight = 1.0 / (distance + DISTANCE_BIAS);
            shade_weight += weight;
            shade += if self.darkened & bit != 0 {
                weight * DARKENED_SHADE
            } else {
                weight
            };
            if self.unlit & bit == 0 {
                light_weight += weight;
                block += weight * f32::from(self.light[index].block());
                sky += weight * f32::from(self.light[index].sky());
            }
        }
        let shade = if shade_weight > 0.0 {
            (shade / shade_weight).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let darkness = ((1.0 - shade) * 255.0).round() as u16;
        pack_sample(level(block, light_weight), level(sky, light_weight), 0)
            | (darkness << LIGHT_SAMPLE_DARKNESS_SHIFT)
    }
}

/// The whole light level of a weighted channel total.
fn level(total: f32, weight: f32) -> u8 {
    if weight <= 0.0 {
        return 0;
    }
    let average = total / weight;
    let whole = average.floor();
    if average - whole > ROUND_UP_ABOVE {
        whole as u8 + 1
    } else {
        whole as u8
    }
}

/// The cell holding `point`, in blocks from `block`, kept within the mesh's one-block halo.
fn halo_cell(block: [i32; 3], point: [f32; 3]) -> [i32; 3] {
    std::array::from_fn(|axis| {
        (block[axis] + point[axis].floor() as i32).clamp(-1, HALO_SIDE as i32 - 2)
    })
}

/// Outward unit normal of a face, or up for one without area.
fn unit_normal(corners: [[f32; 3]; 4]) -> [f32; 3] {
    let [a, b] = [
        subtract(corners[2], corners[0]),
        subtract(corners[3], corners[1]),
    ];
    let normal = [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ];
    let length = dot(normal, normal).sqrt();
    if length > 0.0 {
        normal.map(|value| value / length)
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn subtract(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(test)]
#[path = "component_tests.rs"]
mod tests;

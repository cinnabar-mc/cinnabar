//! Sorts a model's faces by the alpha of the skin they show, so a renderer can draw wholly
//! opaque faces without an alpha test and leave out faces nothing shows on.

use std::{collections::HashMap, ops::Range};

use glam::Vec3;

use super::{ActorRigVertex, ONE_SIDED_BACK_UV, geometry::triangle_normal};

/// Vertex indices of a model's visible faces under one skin, in the model's order. Faces whose
/// texels are all fully transparent are in neither list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkinFaces {
    /// Faces with only fully opaque texels, which look the same drawn before every other face.
    pub solid: Vec<u32>,
    /// Faces that need the alpha test.
    pub cutout: Vec<u32>,
}

impl SkinFaces {
    /// Sorts the triangles of `vertices` by square RGBA8 `texels`; `None` when either is malformed.
    /// Holds for the texture coordinates as stored, so not under a UV animation.
    #[must_use]
    pub fn sort(vertices: &[ActorRigVertex], texels: &[u8]) -> Option<Self> {
        let side = (texels.len() / 4).isqrt();
        if side == 0 || side * side * 4 != texels.len() {
            return None;
        }
        let (triangles, []) = vertices.as_chunks::<3>() else {
            return None;
        };
        let alpha = AlphaCounts::new(texels, side);
        let mut cutouts = CutoutCorners::default();
        let mut faces = Self::default();
        for (index, triangle) in triangles.iter().enumerate() {
            let list = match alpha.triangle(triangle) {
                Coverage::Empty => continue,
                Coverage::Opaque if !cutouts.coincide(triangle) => &mut faces.solid,
                Coverage::Opaque | Coverage::Mixed => {
                    cutouts.insert(triangle);
                    &mut faces.cutout
                }
            };
            let first = index as u32 * 3;
            list.extend(first..first + 3);
        }
        Some(faces)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Coverage {
    Empty,
    Mixed,
    Opaque,
}

/// Opaque and visible texels above and left of each texel corner, so counting any rectangle
/// costs four reads however large the skin is.
struct AlphaCounts {
    side: usize,
    counts: Vec<[u32; 2]>,
}

impl AlphaCounts {
    fn new(texels: &[u8], side: usize) -> Self {
        let stride = side + 1;
        let mut counts = vec![[0; 2]; stride * stride];
        for (y, row) in texels.chunks_exact(side * 4).enumerate() {
            let mut left = [0; 2];
            for (x, texel) in row.as_chunks::<4>().0.iter().enumerate() {
                left[0] += u32::from(texel[3] == u8::MAX);
                left[1] += u32::from(texel[3] != 0);
                let above = counts[y * stride + x + 1];
                counts[(y + 1) * stride + x + 1] = [above[0] + left[0], above[1] + left[1]];
            }
        }
        Self { side, counts }
    }

    /// Coverage of both sides of a triangle; the shaders discard the back of a one-sided plane.
    fn triangle(&self, triangle: &[ActorRigVertex; 3]) -> Coverage {
        let front = self.chart(triangle.map(|vertex| vertex.uv));
        if triangle
            .iter()
            .any(|vertex| vertex.back_uv[0] <= ONE_SIDED_BACK_UV[0])
        {
            return match front {
                Coverage::Empty => Coverage::Empty,
                Coverage::Mixed | Coverage::Opaque => Coverage::Mixed,
            };
        }
        if front == self.chart(triangle.map(|vertex| vertex.back_uv)) {
            front
        } else {
            Coverage::Mixed
        }
    }

    /// Coverage of every texel a triangle with these coordinates touches, bounded as the actor
    /// shader bounds a face's chart.
    fn chart(&self, uvs: [[f32; 2]; 3]) -> Coverage {
        let [columns, rows] = [0, 1].map(|axis| self.touched(uvs.map(|uv| uv[axis])));
        let area = (columns.len() * rows.len()) as u32;
        let count = |kind: usize| {
            let at = |x: usize, y: usize| self.counts[y * (self.side + 1) + x][kind];
            at(columns.end, rows.end) + at(columns.start, rows.start)
                - at(columns.start, rows.end)
                - at(columns.end, rows.start)
        };
        if count(1) == 0 {
            Coverage::Empty
        } else if count(0) == area {
            Coverage::Opaque
        } else {
            Coverage::Mixed
        }
    }

    /// Texels along one axis between the lowest and highest coordinate, at least one.
    fn touched(&self, coordinates: [f32; 3]) -> Range<usize> {
        let texels = coordinates.map(|value| value.clamp(0.0, 1.0) * self.side as f32);
        let low = texels.into_iter().fold(f32::INFINITY, f32::min);
        let high = texels.into_iter().fold(0.0, f32::max);
        let first = (low.floor() as usize).min(self.side - 1);
        first..(high.ceil() as usize).clamp(first + 1, self.side)
    }
}

/// Corners closer than this share a cell, in cells per block.
const CORNER_CELLS: f32 = 4096.0;
/// Planes remembered at one corner; past it every face there counts as coincident.
const MAX_CORNER_PLANES: usize = 16;

/// The corners of sorted cutout faces, with the planes of the faces that meet there.
///
/// Which of two coincident faces shows, such as the sides of a flat cube, depends on their order.
/// An opaque face must therefore not move ahead of an earlier cutout face it coincides with.
#[derive(Default)]
struct CutoutCorners(HashMap<[i32; 3], Vec<Vec3>>);

impl CutoutCorners {
    fn cell(vertex: &ActorRigVertex) -> [i32; 3] {
        vertex
            .position
            .map(|value| (value * CORNER_CELLS).round() as i32)
    }

    /// The triangle's plane, whichever way its corners wind.
    fn plane(triangle: &[ActorRigVertex; 3]) -> Vec3 {
        let [first, second, third] = triangle.map(|vertex| vertex.position);
        Vec3::from_array(triangle_normal(first, second, third))
    }

    fn holds(planes: &[Vec3], plane: Vec3) -> bool {
        planes.len() == MAX_CORNER_PLANES || planes.iter().any(|held| held.dot(plane).abs() > 0.999)
    }

    fn insert(&mut self, triangle: &[ActorRigVertex; 3]) {
        let plane = Self::plane(triangle);
        for vertex in triangle {
            let planes = self.0.entry(Self::cell(vertex)).or_default();
            if !Self::holds(planes, plane) {
                planes.push(plane);
            }
        }
    }

    /// Whether earlier cutout faces in the triangle's plane share all its corners.
    fn coincide(&self, triangle: &[ActorRigVertex; 3]) -> bool {
        let plane = Self::plane(triangle);
        triangle.iter().all(|vertex| {
            self.0
                .get(&Self::cell(vertex))
                .is_some_and(|planes| Self::holds(planes, plane))
        })
    }
}

#[cfg(test)]
#[path = "skin_faces_tests.rs"]
mod tests;

//! Block geometry from pack `.geo.json` files, reduced to axis-aligned cube faces.
//!
//! Geometry X is mirrored relative to world X, as authoring tools export it;
//! face names are world directions. Side faces map `u` to the viewer's right and
//! `v` downward. An up face starts its texture at the south-east corner and a down
//! face at the north-east corner, each with `v` running along Z.

use std::{collections::HashMap, sync::Arc};

use serde_json::Value;

/// Maximum geometry documents admitted from a layered pack stack.
pub const MAX_GEOMETRY_FILES: usize = 4096;
/// Maximum bytes read from one geometry document.
pub const MAX_GEOMETRY_FILE_BYTES: usize = 1024 * 1024;
const MAX_BONES: usize = 256;

/// Share the model's node budget between bones and cubes. At most MAX_BONES squared
/// bone transforms can be inherited across all cubes, even in a single deep chain.
fn cube_budget(bones: usize) -> usize {
    2 * MAX_BONES - bones
}

/// Face order matches `assets::BlockFace`: west, east, down, up, north, south.
pub const FACE_NAMES: [&str; 6] = ["west", "east", "down", "up", "north", "south"];

#[derive(Clone, Debug, PartialEq)]
pub struct FaceUv {
    pub uv: [f32; 2],
    pub size: [f32; 2],
    /// Clockwise quarter turns as seen from outside the cube.
    quarter_turns: usize,
    pub material_instance: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cube {
    /// The bone that owns the cube, which bone visibility hides by name.
    pub bone: Arc<str>,
    /// Position in the bone's authored cube list, shared by the parts of a built-in cross.
    pub index: usize,
    /// Block-local pixel bounds in world orientation (0..16 spans the block).
    pub min: [f32; 3],
    pub max: [f32; 3],
    pub faces: [Option<FaceUv>; 6],
    /// Rotations to apply in order (cube, then each ancestor bone), in block-local pixels:
    /// a pivot and X/Y/Z angles in the world frame's authored convention.
    pub rotations: Vec<([f32; 3], [f32; 3])>,
    /// Authored with per-face UVs, the only mapping a block's legacy top rotation changes.
    pub per_face_uv: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Geometry {
    pub texture_size: [f32; 2],
    pub cubes: Vec<Cube>,
    /// Cubes dropped for non-finite or malformed values.
    pub skipped_cubes: u32,
}

impl Geometry {
    /// Full-block faces for a component that needs position-dependent model displacement.
    ///
    /// Up and down reverse their UVs so the displaced cube samples like an undisplaced one.
    pub fn full_block() -> Self {
        Self {
            texture_size: [16.0; 2],
            cubes: vec![Cube {
                bone: "block".into(),
                index: 0,
                min: [0.0; 3],
                max: [16.0; 3],
                faces: std::array::from_fn(|face| {
                    let (uv, size) = if matches!(face, 2 | 3) {
                        ([16.0; 2], [-16.0; 2])
                    } else {
                        ([0.0; 2], [16.0; 2])
                    };
                    Some(FaceUv {
                        uv,
                        size,
                        quarter_turns: 0,
                        material_instance: None,
                    })
                }),
                rotations: Vec::new(),
                per_face_uv: false,
            }],
            skipped_cubes: 0,
        }
    }

    /// The engine's built-in cross model, which plant-like blocks name by
    /// [`pack_compile_input::CROSS_IDENTIFIER`]: two 20.4-pixel planes turned ±45° about the
    /// block's vertical axis, each side sampling the whole texture.
    pub fn cross() -> Self {
        Self {
            texture_size: [16.0; 2],
            cubes: [45.0, -45.0]
                .map(|turn| Cube {
                    bone: "cube".into(),
                    // Both rendered planes make up one built-in cross part.
                    index: 0,
                    min: [-2.2, 0.0, 8.0],
                    max: [18.2, 16.0, 8.0],
                    faces: FACE_NAMES.map(|face| {
                        matches!(face, "north" | "south").then(|| FaceUv {
                            uv: [0.0; 2],
                            size: [16.0; 2],
                            quarter_turns: 0,
                            material_instance: Some("cross".to_owned()),
                        })
                    }),
                    rotations: vec![([8.0; 3], [0.0, turn, 0.0])],
                    per_face_uv: true,
                })
                .into(),
            skipped_cubes: 0,
        }
    }
}

/// One face ready for quantization: corners in block-local pixels and texture
/// pixel UVs, in the carrier's counter-clockwise corner order.
pub struct FaceQuad {
    pub face: usize,
    pub positions: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    /// Turned off the block axes, so it has no cull face.
    pub rotated: bool,
}

/// Reads one finite authored scalar.
fn number(value: &Value) -> Option<f32> {
    value
        .as_f64()
        .map(|value| value as f32)
        .filter(|value| value.is_finite())
}

/// Reads exactly three finite authored coordinates.
fn vector(value: &Value) -> Option<[f32; 3]> {
    let parts = value.as_array()?;
    if parts.len() != 3 {
        return None;
    }
    Some([number(&parts[0])?, number(&parts[1])?, number(&parts[2])?])
}

/// Reports whether an authored rotation changes the model frame.
fn is_rotated(value: &Value) -> bool {
    vector(value).is_some_and(|rotation| rotation.iter().any(|angle| angle.abs() > f32::EPSILON))
}

/// A geometry-frame pivot in block-local world pixels (X mirrored, Z shifted).
fn world_pivot(pivot: [f32; 3]) -> [f32; 3] {
    [8.0 - pivot[0], pivot[1], pivot[2] + 8.0]
}

/// Authored X/Y/Z rotation as the angles applied in the X-mirrored block frame, X then Y then Z.
///
/// In the authored frame Bedrock turns X and Z opposite to a right-handed rotation (the
/// entity rig's convention). Mirroring X reverses the Y and Z turns, leaving X and Y negated.
fn world_angles(rotation: [f32; 3]) -> [f32; 3] {
    [-rotation[0], -rotation[1], rotation[2]]
}

/// Projects resolved bone cubes into the block coordinate frame.
fn parse_bones(bones: &Value, texture_size: [f32; 2]) -> Geometry {
    let mut geometry = Geometry {
        texture_size,
        ..Geometry::default()
    };
    let Some(bones) = bones.as_array() else {
        return geometry;
    };
    let bones = &bones[..bones.len().min(MAX_BONES)];
    let by_name = bones
        .iter()
        .filter_map(|bone| Some((bone["name"].as_str()?, bone)))
        .collect::<HashMap<_, _>>();
    for bone in bones {
        // Rotations from the bone up through its ancestors, in application order.
        let mut chain = Vec::new();
        let mut current = Some(bone);
        for _ in 0..=by_name.len() {
            let Some(bone) = current else { break };
            if is_rotated(&bone["rotation"]) {
                let pivot = vector(&bone["pivot"]).unwrap_or([0.0; 3]);
                if let Some(rotation) = vector(&bone["rotation"]) {
                    chain.push((world_pivot(pivot), world_angles(rotation)));
                }
            }
            current = bone["parent"]
                .as_str()
                .and_then(|name| by_name.get(name).copied());
        }
        let name: Arc<str> = bone["name"].as_str().unwrap_or_default().into();
        let inflate = number(&bone["inflate"]).unwrap_or(0.0);
        let mirrored = bone["mirror"].as_bool().unwrap_or(false);
        let cubes = bone["cubes"].as_array().map_or(&[][..], Vec::as_slice);
        for (index, cube) in cubes.iter().enumerate() {
            if geometry.cubes.len() >= cube_budget(bones.len()) {
                return geometry;
            }
            let Some(mut parsed) = parse_cube(cube, &name, inflate) else {
                geometry.skipped_cubes = geometry.skipped_cubes.saturating_add(1);
                continue;
            };
            if cube["mirror"].as_bool().unwrap_or(mirrored) {
                parsed.mirror();
            }
            if is_rotated(&cube["rotation"])
                && let Some(rotation) = vector(&cube["rotation"])
            {
                let pivot = vector(&cube["pivot"])
                    .or_else(|| vector(&bone["pivot"]))
                    .unwrap_or([0.0; 3]);
                parsed
                    .rotations
                    .push((world_pivot(pivot), world_angles(rotation)));
            }
            parsed.index = index;
            parsed.rotations.extend(chain.iter().copied());
            geometry.cubes.push(parsed);
        }
    }
    geometry
}

/// Turns `point` by `degrees` about `pivot`: X, then Y, then Z.
fn rotate_around(point: [f32; 3], pivot: [f32; 3], degrees: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = degrees.map(f32::to_radians);
    let (sx, cx) = x.sin_cos();
    let (sy, cy) = y.sin_cos();
    let (sz, cz) = z.sin_cos();
    let v = [
        point[0] - pivot[0],
        point[1] - pivot[1],
        point[2] - pivot[2],
    ];
    let v = [v[0], v[1] * cx - v[2] * sx, v[1] * sx + v[2] * cx];
    let v = [v[0] * cy + v[2] * sy, v[1], -v[0] * sy + v[2] * cy];
    let v = [v[0] * cz - v[1] * sz, v[0] * sz + v[1] * cz, v[2]];
    [v[0] + pivot[0], v[1] + pivot[1], v[2] + pivot[2]]
}

/// Admits a finite cube and its per-face or box UV mapping.
fn parse_cube(cube: &Value, bone: &Arc<str>, bone_inflate: f32) -> Option<Cube> {
    let origin = vector(&cube["origin"])?;
    let size = vector(&cube["size"])?;
    let inflate = number(&cube["inflate"]).unwrap_or(bone_inflate);
    let geo_max = [
        origin[0] + size[0],
        origin[1] + size[1],
        origin[2] + size[2],
    ];
    let min = [
        8.0 - geo_max[0] - inflate,
        origin[1] - inflate,
        origin[2] + 8.0 - inflate,
    ];
    let max = [
        8.0 - origin[0] + inflate,
        geo_max[1] + inflate,
        geo_max[2] + 8.0 + inflate,
    ];
    if !min.iter().chain(&max).all(|value| value.is_finite()) {
        return None;
    }
    let per_face_uv = cube["uv"].is_object();
    let faces = match &cube["uv"] {
        Value::Object(faces) => std::array::from_fn(|index| {
            let face = faces.get(FACE_NAMES[index])?;
            let [w, h, d] = size;
            let uv = face["uv"].as_array()?;
            Some(FaceUv {
                uv: [number(uv.first()?)?, number(uv.get(1)?)?],
                size: face["uv_size"]
                    .as_array()
                    .and_then(|size| Some([number(size.first()?)?, number(size.get(1)?)?]))
                    .unwrap_or([[d, h], [w, d], [w, h]][index / 2]),
                quarter_turns: match face["uv_rotation"].as_i64() {
                    Some(90) => 1,
                    Some(180) => 2,
                    Some(270) => 3,
                    _ => 0,
                },
                material_instance: face["material_instance"].as_str().map(str::to_owned),
            })
        }),
        Value::Array(offset) => box_uv([number(offset.first()?)?, number(offset.get(1)?)?], size),
        _ => return None,
    };
    Some(Cube {
        bone: Arc::clone(bone),
        index: 0,
        min,
        max,
        faces,
        rotations: Vec::new(),
        per_face_uv,
    })
}

/// The conventional box layout: a cross of faces starting at `offset`.
fn box_uv(offset: [f32; 2], size: [f32; 3]) -> [Option<FaceUv>; 6] {
    let [w, h, d] = size.map(f32::floor);
    let [u, v] = offset;
    let face = |uv: [f32; 2], size: [f32; 2]| {
        Some(FaceUv {
            uv,
            size,
            quarter_turns: 0,
            material_instance: None,
        })
    };
    [
        face([u + d + w, v + d], [d, h]),
        face([u, v + d], [d, h]),
        face([u + d + w, v + d], [w, -d]),
        face([u + d, v], [w, d]),
        face([u + d, v + d], [w, h]),
        face([u + d + w + d, v + d], [w, h]),
    ]
}

/// A face's corners between `min` and `max`, counter-clockwise from outside.
pub fn face_corners<T: Copy>(
    face: usize,
    [x0, y0, z0]: [T; 3],
    [x1, y1, z1]: [T; 3],
) -> [[T; 3]; 4] {
    match face {
        0 => [[x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]],
        1 => [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
        2 => [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
        3 => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        4 => [[x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]],
        _ => [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
    }
}

impl Cube {
    /// Flips every face horizontally and swaps the west and east faces, as `mirror` does.
    fn mirror(&mut self) {
        self.faces.swap(0, 1);
        for uv in self.faces.iter_mut().flatten() {
            // The flip applies after the face's own turn, so quarter turns flip `v` instead.
            let axis = uv.quarter_turns % 2;
            uv.uv[axis] += uv.size[axis];
            uv.size[axis] = -uv.size[axis];
        }
    }

    /// Emits every face that has a UV entry and non-zero area; a per-face UV without width or
    /// height hides its face.
    pub fn quads(&self) -> Vec<(FaceQuad, Option<&str>)> {
        let ([x0, y0, z0], [x1, y1, z1]) = (self.min, self.max);
        let mut quads = Vec::with_capacity(6);
        for (face, uv) in self.faces.iter().enumerate() {
            let Some(uv) = uv else {
                continue;
            };
            let mut positions = face_corners(face, self.min, self.max);
            let degenerate = match face {
                0 | 1 => y0 == y1 || z0 == z1,
                2 | 3 => x0 == x1 || z0 == z1,
                _ => x0 == x1 || y0 == y1,
            };
            if degenerate || self.per_face_uv && uv.size.contains(&0.0) {
                continue;
            }
            for &(pivot, angles) in &self.rotations {
                for corner in &mut positions {
                    *corner = rotate_around(*corner, pivot, angles);
                }
            }
            let (u0, v0) = (uv.uv[0], uv.uv[1]);
            let (u1, v1) = (u0 + uv.size[0], v0 + uv.size[1]);
            // Corner UVs per face in the same order as `positions`.
            let mut uvs = match face {
                0 => [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
                1 => [[u1, v1], [u1, v0], [u0, v0], [u0, v1]],
                2 => [[u1, v0], [u0, v0], [u0, v1], [u1, v1]],
                3 => [[u1, v1], [u1, v0], [u0, v0], [u0, v1]],
                4 => [[u1, v1], [u1, v0], [u0, v0], [u0, v1]],
                _ => [[u0, v1], [u1, v1], [u1, v0], [u0, v0]],
            };
            // The quad winds counterclockwise, so a clockwise turn takes the next corner's UV.
            uvs.rotate_left(uv.quarter_turns);
            quads.push((
                FaceQuad {
                    face,
                    positions,
                    uvs,
                    rotated: !self.rotations.is_empty(),
                },
                uv.material_instance.as_deref(),
            ));
        }
        quads
    }
}

mod catalog;
pub use catalog::{BlockGeometryCatalog, parse_geometry_file};

#[cfg(test)]
mod tests;

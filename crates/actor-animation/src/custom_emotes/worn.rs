//! Cuts worn models at the joints a dancing body bends, so armor folds with the limb it covers.
use super::articulated::{faces, split};
use crate::pose::{quat_from_euler, rotate_vector};
use assets::{
    EntityGeometryBone, EntityGeometryCube, EntityGeometryScalar as Scalar, EntityGeometryUv,
};
use std::ops::Range;

/// One bent piece of a limb, measured in pixels from the limb's pivot.
struct Joint {
    name: &'static str,
    /// Where the piece turns.
    pivot: f32,
    /// The heights the piece covers; neighbours overlap to close the hinge.
    covers: Range<f32>,
}

struct Limb {
    bone: &'static str,
    /// Where the piece that keeps the limb's own bone ends.
    upper_end: f32,
    joints: &'static [Joint],
}

const ARM: &[Joint] = &[
    Joint {
        name: "cinnabar_elbow",
        pivot: -5.0,
        covers: -25.0 / 3.0..-25.0 / 6.0,
    },
    Joint {
        name: "cinnabar_wrist",
        pivot: -25.0 / 3.0,
        covers: f32::NEG_INFINITY..-7.5,
    },
];
const LEG: &[Joint] = &[
    Joint {
        name: "cinnabar_knee",
        pivot: -6.0,
        covers: -10.0..-5.0,
    },
    Joint {
        name: "cinnabar_ankle",
        pivot: -10.0,
        covers: f32::NEG_INFINITY..-8.0,
    },
];
const SPINE: &[Joint] = &[Joint {
    name: "cinnabar_spine",
    pivot: -6.0,
    covers: f32::NEG_INFINITY..-5.5,
}];

/// The limbs of the standard player model worn geometry is authored on, cut where
/// `articulated` cuts that body.
const LIMBS: [Limb; 5] = [
    Limb {
        bone: "leftarm",
        upper_end: -35.0 / 6.0,
        joints: ARM,
    },
    Limb {
        bone: "rightarm",
        upper_end: -35.0 / 6.0,
        joints: ARM,
    },
    Limb {
        bone: "leftleg",
        upper_end: -7.0,
        joints: LEG,
    },
    Limb {
        bone: "rightleg",
        upper_end: -7.0,
        joints: LEG,
    },
    Limb {
        bone: "body",
        upper_end: -6.5,
        joints: SPINE,
    },
];

/// Worn bones that hang from a limb without bending along it.
const UNBENT: [&str; 3] = ["head", "leftitem", "rightitem"];

/// Where a generated bone takes its pose from.
#[derive(Clone, Debug, PartialEq)]
pub struct FoldedBone {
    /// The authored bone this piece was cut from.
    pub source: usize,
    /// The body bone the whole limb follows.
    pub limb: &'static str,
    /// The body joint that bends this piece.
    pub joint: Box<str>,
    /// Height of the joint from the limb's pivot, in blocks.
    pub offset: f32,
}

/// A worn model's bones cut at the dance joints.
pub struct FoldedModel {
    /// The authored bones in their order, then one bone per entry of `folded`.
    pub bones: Vec<EntityGeometryBone>,
    pub folded: Vec<FoldedBone>,
}

/// Whether a body with these bones bends at the dance joints.
#[must_use]
pub fn bends(names: &[Box<str>]) -> bool {
    names
        .iter()
        .any(|name| name.eq_ignore_ascii_case("leftleg.cinnabar_knee"))
}

/// Cuts a worn model's cubes at the dance joints, keeping every texel where it was authored.
/// Rotated pieces stay whole on the joint nearest their centre, and polygon or texture meshes
/// stay on their own bone. `None` when nothing lies beyond a joint.
#[must_use]
pub fn fold(source: &[EntityGeometryBone]) -> Option<FoldedModel> {
    let mut bones = source.to_vec();
    let mut added = Vec::new();
    let mut folded = Vec::new();
    for (index, bone) in source.iter().enumerate() {
        let Some((limb, root, hanging)) = limb_of(source, index) else {
            continue;
        };
        let Some(pivot) = root.pivot.filter(|_| !bone.cubes.is_empty()) else {
            continue;
        };
        let height = pivot[1].get();
        // Horizontal cuts cross the limb squarely only where nothing is angled.
        let upright = hanging
            .iter()
            .map(|bone| bone.rotation)
            .chain([bone.bind_pose_rotation])
            .flatten()
            .flatten()
            .all(|angle| angle.get() == 0.0);
        let mut upper = Vec::new();
        let mut pieces = vec![Vec::new(); limb.joints.len()];
        for cube in &bone.cubes {
            if let Some((top, lower)) = upright.then(|| cut(cube, height, limb)).flatten() {
                upper.extend(top);
                for (pieces, piece) in pieces.iter_mut().zip(lower) {
                    pieces.extend(piece);
                }
            } else {
                // A cube that never draws has no centre and stays where it is.
                let joint = centre_height(cube, bone, &hanging).and_then(|centre| {
                    let beyond = |joint: &Joint| centre - height < joint.pivot;
                    limb.joints.iter().rposition(beyond)
                });
                match joint {
                    Some(joint) => pieces[joint].push(cube.clone()),
                    None => upper.push(cube.clone()),
                }
            }
        }
        bones[index].cubes = upper.into();
        for (joint, cubes) in limb.joints.iter().zip(pieces) {
            if cubes.is_empty() {
                continue;
            }
            let mut piece = bone.clone();
            piece.name = format!("{}.{}", bone.name, joint.name).into();
            // Bind rotations turn cubes about their own bone's pivot.
            if bone.bind_pose_rotation.is_none() {
                piece.pivot = Some([pivot[0], Scalar::new(height + joint.pivot)?, pivot[2]]);
            }
            piece.cubes = cubes.into();
            piece.texture_meshes = Box::default();
            piece.poly_mesh = None;
            piece.locators = Box::default();
            added.push(piece);
            folded.push(FoldedBone {
                source: index,
                limb: limb.bone,
                joint: format!("{}.{}", limb.bone, joint.name).into(),
                offset: joint.pivot / 16.0,
            });
        }
    }
    bones.extend(added);
    (!folded.is_empty()).then_some(FoldedModel { bones, folded })
}

/// The limb a worn bone covers, that limb's own bone, and the bones hanging from it down to the
/// worn one, lowest first. The limb's own bone takes the body's pose, so its rotation never draws.
fn limb_of(
    bones: &[EntityGeometryBone],
    index: usize,
) -> Option<(&'static Limb, &EntityGeometryBone, Vec<&EntityGeometryBone>)> {
    let mut bone = &bones[index];
    let mut hanging = Vec::new();
    for _ in 0..bones.len() {
        let named = |name: &str| bone.name.eq_ignore_ascii_case(name);
        if UNBENT.into_iter().any(named) || bone.binding.is_some() {
            return None;
        }
        if let Some(limb) = LIMBS.iter().find(|limb| named(limb.bone)) {
            return Some((limb, bone, hanging));
        }
        hanging.push(bone);
        let parent = bone.parent.as_deref()?;
        bone = bones
            .iter()
            .find(|bone| bone.name.eq_ignore_ascii_case(parent))?;
    }
    None
}

/// The height of a cube's centre as drawn at rest: turned by its own and its bone's bind rotation,
/// then by every bone from there up to the limb.
fn centre_height(
    cube: &EntityGeometryCube,
    bone: &EntityGeometryBone,
    hanging: &[&EntityGeometryBone],
) -> Option<f32> {
    let mut alone = bone.clone();
    alone.parent = None;
    alone.cubes = Box::new([cube.clone()]);
    alone.texture_meshes = Box::default();
    alone.poly_mesh = None;
    let drawn =
        render_model::geometry_from_bones(&[alone], (64, 64), render_model::DIAGNOSTIC_RIG_ID)
            .ok()?;
    let mut centre: [f32; 3] = std::array::from_fn(|axis| {
        let along = drawn.vertices.iter().map(|vertex| vertex.position[axis]);
        along.sum::<f32>() / drawn.vertices.len() as f32
    });
    for bone in hanging {
        let Some(rotation) = bone.rotation else {
            continue;
        };
        // Angles turn as in the rest pose, whose X axis is mirrored.
        let [x, y, z] = rotation.map(Scalar::get);
        let pivot = render_model::bone_bind_pivot(bone);
        let turned = rotate_vector(
            quat_from_euler([-x, -y, z]),
            std::array::from_fn(|axis| centre[axis] - pivot[axis]),
        );
        centre = std::array::from_fn(|axis| turned[axis] + pivot[axis]);
    }
    Some(centre[1] * 16.0)
}

type Pieces = (Option<EntityGeometryCube>, Vec<Option<EntityGeometryCube>>);

/// The parts of an unrotated cube above and beyond each joint, or `None` if it must stay whole.
fn cut(cube: &EntityGeometryCube, height: f32, limb: &Limb) -> Option<Pieces> {
    let mut faces = faces(cube)?;
    if cube.rotation.iter().any(|angle| angle.get() != 0.0)
        || [
            &mut faces.north,
            &mut faces.south,
            &mut faces.east,
            &mut faces.west,
        ]
        .into_iter()
        .flatten()
        .any(|face| face.uv_rotation != Default::default())
    {
        return None;
    }
    // Inflation stretches the texture over the grown cube, so grow it before cutting; inflating
    // the pieces instead would stretch each one apart from its neighbours.
    let grow = cube.inflate.get();
    let mut grown = cube.clone();
    grown.uv = EntityGeometryUv::Faces(faces);
    grown.inflate = Scalar::ZERO;
    for axis in 0..3 {
        grown.origin[axis] = Scalar::new(cube.origin[axis].get() - grow)?;
        grown.size[axis] = Scalar::new(cube.size[axis].get() + 2.0 * grow)?;
    }
    if grown.size.iter().any(|size| size.get() < 0.0) || grown.size[1].get() == 0.0 {
        return None;
    }
    // The body is cut at the same heights, and a skin's outer layer ends 0.25 past each cut. Ends
    // that reach past that, thicker armor further, keep its caps from showing through. The texture still ends at the cut, so no
    // sliver of the next row appears along the edge.
    let reach = 0.3 + 0.1 * grow.max(0.0);
    let between = |covers: &Range<f32>, below: usize| -> Option<Option<EntityGeometryCube>> {
        let [low, high] = [height + covers.start, height + covers.end];
        let bottom = grown.origin[1].get();
        let top = bottom + grown.size[1].get();
        if top <= low || high <= bottom {
            return Some(None);
        }
        let mut piece = grown.clone();
        if high < top {
            piece = split(&piece, high)?.1;
        }
        if bottom < low {
            piece = split(&piece, low)?.0;
        }
        let [start, end] = [bottom.max(low - reach), top.min(high + reach)];
        piece.origin[1] = Scalar::new(start)?;
        piece.size[1] = Scalar::new(end - start)?;
        // Neighbours turn in the plane of their sides, so the higher one is a hair wider and
        // hides the other where they overlap. Vanilla layers sleeves under the torso and legs
        // under the waist by 0.01, so the whole limb stays within that.
        let wider = 0.003 * below as f32;
        for axis in [0, 2] {
            piece.origin[axis] = Scalar::new(piece.origin[axis].get() - wider)?;
            piece.size[axis] = Scalar::new(piece.size[axis].get() + 2.0 * wider)?;
        }
        Some(Some(piece))
    };
    Some((
        between(&(limb.upper_end..f32::INFINITY), limb.joints.len())?,
        limb.joints
            .iter()
            .rev()
            .enumerate()
            .map(|(below, joint)| between(&joint.covers, below))
            .rev()
            .collect::<Option<_>>()?,
    ))
}

#[cfg(test)]
mod tests;

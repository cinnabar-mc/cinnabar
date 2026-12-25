//! Conservative world boxes of block-entity models, measured from the geometry in use.

use assets::block_entity_geometry::{
    chalkboard::ChalkboardSize,
    heads::{HeadBox, HeadModel, STATUE_GEOMETRIES, skull_model},
};
use glam::{Mat4, Vec3};

use super::super::{
    beam::OUTER_RADIUS, chalkboard::ChalkboardModels, heads::HeadModels, skull::SkullKind,
    statue::StatuePose,
};
use super::{BLOCK_ENTITY_REACH_BLOCKS, BlockEntityKind, BlockEntityScene};

/// Low and high world corners of everything a model may draw.
pub type WorldBox = ([f32; 3], [f32; 3]);

/// Blocks added on every side of a measured box.
const MARGIN_BLOCKS: f32 = 1.0 / 16.0;

/// Widens a box past the rounding of its vertices, which grows with distance from the origin.
fn padded(low: Vec3, high: Vec3) -> WorldBox {
    let margin = low.abs().max(high.abs()) * (4.0 * f32::EPSILON) + Vec3::splat(MARGIN_BLOCKS);
    ((low - margin).to_array(), (high + margin).to_array())
}

/// The box `reach` blocks past `block` on every side.
#[must_use]
pub fn block_reach_box(block: [i32; 3], reach: i32) -> WorldBox {
    (
        block.map(|axis| axis.saturating_sub(reach) as f32),
        block.map(|axis| axis.saturating_add(reach + 1) as f32),
    )
}

/// The column of any beam above the beacon at `block`. Beams continue past the dimension's top.
#[must_use]
pub fn beacon_beam_box(block: [i32; 3]) -> WorldBox {
    let base = Vec3::from_array(block.map(|axis| axis as f32)) + Vec3::new(0.5, 0.0, 0.5);
    let top = (assets::beacon::BEACON_SKY_TOP_Y as f32 + 1.0).max(base.y);
    let radius = Vec3::new(OUTER_RADIUS, 0.0, OUTER_RADIUS);
    padded(base - radius, base.with_y(top) + radius)
}

/// A model's box in its own authoring frame.
#[derive(Clone, Copy, Debug)]
struct LocalBox {
    low: Vec3,
    high: Vec3,
}

impl LocalBox {
    /// Encloses every corner of `boxes`; `None` when there are none.
    fn of<'a>(boxes: impl IntoIterator<Item = &'a HeadBox>) -> Option<Self> {
        let mut corners = boxes.into_iter().flat_map(HeadBox::corners);
        let first = corners.next()?;
        let (low, high) = corners.fold((first, first), |(low, high), corner| {
            (low.min(corner), high.max(corner))
        });
        Some(Self { low, high })
    }

    /// The world box after `world_from_model`; `None` when the pose is not finite.
    fn placed(self, world_from_model: Mat4) -> Option<WorldBox> {
        let corners: [Vec3; 8] = std::array::from_fn(|corner| {
            world_from_model.transform_point3(Vec3::from_array(std::array::from_fn(|axis| {
                if corner & (1 << axis) == 0 {
                    self.low[axis]
                } else {
                    self.high[axis]
                }
            })))
        });
        if corners.iter().any(|corner| !corner.is_finite()) {
            return None;
        }
        Some(padded(
            corners.into_iter().reduce(Vec3::min)?,
            corners.into_iter().reduce(Vec3::max)?,
        ))
    }
}

/// Boxes of the installed pack geometry, measured once per install. A missing box belongs to a
/// model with no geometry to draw.
#[derive(Debug, Default)]
pub(super) struct GeometryBoxes {
    /// Every head drawn as a plain cube with an optional hat.
    box_heads: Option<LocalBox>,
    piglin: Option<LocalBox>,
    dragon: Option<LocalBox>,
    statues: [Option<LocalBox>; STATUE_GEOMETRIES.len()],
    bed: Option<LocalBox>,
    chalkboards: [Option<LocalBox>; ChalkboardSize::ALL.len()],
}

impl GeometryBoxes {
    pub(super) fn measure(
        heads: &HeadModels,
        bed: Option<&HeadModel>,
        chalkboards: &ChalkboardModels,
    ) -> Self {
        let box_heads: Vec<HeadBox> = SkullKind::packed_kinds()
            .filter_map(|kind| skull_model(kind as u8, &[]))
            .flat_map(|(model, _)| model.boxes)
            .collect();
        let model = |model: Option<&HeadModel>| LocalBox::of(&model?.boxes);
        Self {
            box_heads: LocalBox::of(&box_heads),
            piglin: model(heads.piglin.as_ref()),
            dragon: model(heads.dragon.as_ref()),
            statues: std::array::from_fn(|pose| model(heads.statues[pose].as_ref())),
            bed: model(bed),
            chalkboards: ChalkboardSize::ALL.map(|size| LocalBox::of(chalkboards.boxes(size))),
        }
    }

    const fn skull(&self, kind: SkullKind) -> Option<LocalBox> {
        match kind {
            SkullKind::Piglin => self.piglin,
            SkullKind::Dragon => self.dragon,
            SkullKind::Skeleton
            | SkullKind::WitherSkeleton
            | SkullKind::Zombie
            | SkullKind::Player
            | SkullKind::Creeper => self.box_heads,
        }
    }

    const fn statue(&self, pose: StatuePose) -> Option<LocalBox> {
        self.statues[pose.index()]
    }
}

impl BlockEntityScene {
    /// Remeasures the installed geometry; call after replacing any of it.
    pub(super) fn measure_geometry(&mut self) {
        self.boxes = GeometryBoxes::measure(&self.heads, self.bed.as_ref(), &self.chalkboards);
    }

    /// A box holding everything `kind` draws at `block`, or `None` when it may draw anywhere.
    #[must_use]
    pub fn cull_box(&self, kind: &BlockEntityKind, block: [i32; 3]) -> Option<WorldBox> {
        let measured = match kind {
            BlockEntityKind::Skull(model) => self
                .boxes
                .skull(model.kind)
                .map(|local| (local, model.world_from_model(block))),
            // The head half draws the whole bed; the foot half draws nothing.
            BlockEntityKind::Bed(model) => self
                .boxes
                .bed
                .filter(|_| model.head)
                .map(|local| (local, model.world_from_model(block))),
            BlockEntityKind::Chalkboard(model) => self.boxes.chalkboards[model.size.index()]
                .map(|local| (local, model.world_from_model(block))),
            BlockEntityKind::Statue(model) => self
                .boxes
                .statue(model.pose)
                .map(|local| (local, model.world_from_model(block))),
            BlockEntityKind::Beacon(_)
            | BlockEntityKind::CrystalBeam(_)
            | BlockEntityKind::LoyaltyRope(_)
            | BlockEntityKind::DragonDeath(_) => return None,
            BlockEntityKind::Chest(_)
            | BlockEntityKind::Shulker(_)
            | BlockEntityKind::PistonArm(_)
            | BlockEntityKind::Banner(_)
            | BlockEntityKind::Sign(_)
            | BlockEntityKind::EnchantTable { .. }
            | BlockEntityKind::Lectern { .. }
            | BlockEntityKind::Bell(_)
            | BlockEntityKind::ItemFrame(_)
            | BlockEntityKind::Conduit(_)
            | BlockEntityKind::DecoratedPot(_)
            | BlockEntityKind::EndPortal
            | BlockEntityKind::EndGateway => None,
        };
        match measured {
            Some((local, world_from_model)) => local.placed(world_from_model),
            None => Some(block_reach_box(block, BLOCK_ENTITY_REACH_BLOCKS)),
        }
    }
}

#[cfg(test)]
#[path = "bounds_tests.rs"]
mod tests;

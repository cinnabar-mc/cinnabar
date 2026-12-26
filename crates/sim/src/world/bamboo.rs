use super::{BlockPhysics, CollisionRegistry, Vec3};
use std::sync::Arc;

pub(super) type Halo = [(i32, i32); 3];

/// Includes owners on either side of each swept axis.
pub(super) fn union_halo(a: Halo, b: Halo) -> Halo {
    std::array::from_fn(|i| (a[i].0.min(b[i].0), a[i].1.max(b[i].1)))
}

impl CollisionRegistry {
    /// Resolves origin-sampled carrier bounds against each bamboo column.
    pub fn set_bamboo_column_offset(&mut self, runtime_id: u32) -> bool {
        self.set_origin_sampled_offset(runtime_id, block_transform::random_offset::BAMBOO)
    }

    /// Resolves origin-sampled pointed dripstone bounds against their owner column.
    pub fn set_dripstone_column_offset(&mut self, runtime_id: u32) -> bool {
        self.set_origin_sampled_offset(
            runtime_id,
            block_transform::random_offset::POINTED_DRIPSTONE,
        )
    }

    /// Retains movement seed coordinates while replacing their sampled column offset.
    fn set_origin_sampled_offset(
        &mut self,
        runtime_id: u32,
        component: block_transform::random_offset::RandomOffsetComponent,
    ) -> bool {
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.random_offset = Some((component, component.offset([0; 3])));
        block.include_offset_halo(&mut self.offset_halo);
        true
    }

    /// Installs an admitted component for shapes authored at their undisplaced local origin.
    pub fn set_random_offset(
        &mut self,
        runtime_id: u32,
        component: block_transform::random_offset::RandomOffsetComponent,
    ) -> bool {
        if !component.is_valid() {
            return false;
        }
        let Some(block) = Arc::make_mut(&mut self.blocks).get_mut(runtime_id) else {
            return false;
        };
        block.random_offset = Some((component, [0.0; 3]));
        block.include_offset_halo(&mut self.offset_halo);
        let include = |shapes: &[super::Aabb], halo: &mut [(i32, i32); 3]| {
            for shape in shapes {
                for (axis, range) in halo.iter_mut().enumerate() {
                    let min = shape.min[axis] + f64::from(component.axes[axis].range[0]);
                    let max = shape.max[axis] + f64::from(component.axes[axis].range[1]);
                    range.0 = range.0.min(1 - max.ceil() as i32);
                    range.1 = range.1.max(-(min.floor() as i32));
                }
            }
        };
        include(&block.shapes, &mut self.collision_halo);
        if let Some(pick) = &block.pick_shapes {
            include(pick, &mut self.selection_halo.displaced);
        }
        true
    }

    /// Translation of a registered block's shapes into its position-dependent world bounds.
    pub fn block_shape_offset(&self, runtime_id: u32, position: [i32; 3]) -> Option<Vec3> {
        self.physics(runtime_id)
            .map(|physics| physics.shape_offset(position))
    }

    /// Bounds candidate sections before their palettes narrow the scan.
    pub(super) fn displaced_collision_halo(&self) -> Halo {
        union_halo(self.collision_halo, self.offset_halo)
    }

    /// Volume scans include at least one neighbouring cell on each side.
    pub(super) fn query_halo(&self) -> [(i32, i32); 3] {
        self.collision_halo.map(|(lo, hi)| (lo.min(-1), hi.max(1)))
    }

    /// Includes every owner cell whose admitted translated shapes can intersect a query.
    /// Both bounds are inclusive block coordinates, rounded down after adding the halo.
    pub(super) fn query_bounds(
        &self,
        query: super::Aabb,
    ) -> Result<[[i32; 3]; 2], super::WorldQueryError> {
        let halo = self.query_halo();
        let min = halo.map(|(lo, _)| f64::from(lo));
        let max = halo.map(|(_, hi)| f64::from(hi));
        Ok([
            super::block_floor(query.min + Vec3::new(min[0], min[1], min[2]))?,
            super::block_floor(query.max + Vec3::new(max[0], max[1], max[2]))?,
        ])
    }
}

impl BlockPhysics {
    /// Rounding the displaced origin before adding the shape can move it a full cell.
    pub(super) fn include_offset_halo(&self, halo: &mut Halo) {
        let Some((component, origin)) = self.random_offset else {
            return;
        };
        if self.shapes.is_empty() && self.door.is_none() {
            return;
        }
        for (i, (lo, hi)) in halo.iter_mut().enumerate() {
            let shift = i32::from(component.axes[i].range != [origin[i]; 2]);
            *lo = (*lo).min(-shift);
            *hi = (*hi).max(shift);
            for shape in &*self.shapes {
                *lo = (*lo).min(-shift - i32::from(shape.max[i] > 1.0));
                *hi = (*hi).max(shift + i32::from(shape.min[i] < 0.0));
            }
        }
    }

    /// Adds the sampled displacement after rounding the owner coordinate to float precision.
    pub(super) fn shape_offset(&self, position: [i32; 3]) -> Vec3 {
        let offset =
            Vec3::new(position[0] as f64, position[1] as f64, position[2] as f64).rounded();
        if let Some((component, origin)) = self.random_offset {
            let column = component.offset(position);
            return offset
                + Vec3::new(
                    f64::from(column[0] - origin[0]),
                    f64::from(column[1] - origin[1]),
                    f64::from(column[2] - origin[2]),
                );
        }
        offset
    }
}

//! Bevy resources for CPU-built block geometry and static item placements.
use bevy::{
    prelude::{Deref, DerefMut, Resource},
    render::extract_resource::ExtractResource,
};
use glam::Mat4;
use render_model::visibility_bounds::box_intersects_view;

/// Mutable block-model cache owned by the main world.
#[derive(Debug, Default, Resource, Deref, DerefMut)]
pub struct BlockEntitySceneResource(pub render_model::BlockEntityScene);

/// Immutable block vertices extracted for the GPU pass.
#[derive(Clone, Debug, Default, Resource, ExtractResource, Deref, DerefMut)]
#[extract_app(bevy::render::RenderApp)]
pub struct BlockEntityFrameResource(pub render_model::BlockEntityFrame);

impl BlockEntityFrameResource {
    /// Publishes `next` unless it repeats the published geometry without portals, the only
    /// layer that reads the frame clock, so extraction skips identical frames.
    pub fn publish(
        frame: &mut impl std::ops::DerefMut<Target = Self>,
        next: &render_model::BlockEntityFrame,
    ) {
        if next.revision != frame.revision || !next.portal.is_empty() {
            frame.0 = next.clone();
        }
    }
}

/// Selection geometry extracted for the overlay pass.
#[derive(Clone, Debug, Default, Resource, ExtractResource, Deref, DerefMut)]
#[extract_app(bevy::render::RenderApp)]
pub struct BlockSelectionFrameResource(pub render_model::BlockSelectionFrame);

/// Static dropped-item placements published with block-entity models.
#[derive(Clone, Debug, Default, PartialEq, Resource, Deref, DerefMut)]
pub struct StaticItemPlacementsResource(pub render_model::StaticItemPlacements);

/// The [`StaticItemPlacementsResource`] items whose holder one camera could not see. Their models
/// stay resident, so turning the camera does not rebuild the item atlas.
///
/// Items are published before their holders are culled, so a reader may draw through a later
/// camera than the one recorded here; [`Self::hides`] accounts for that.
#[derive(Clone, Debug, Default, PartialEq, Resource)]
pub struct CulledItemPlacementsResource {
    /// The camera the holders were culled for.
    clip_from_world: Option<Mat4>,
    /// Ascending by index.
    holders: Vec<CulledHolder>,
}

/// One culled item and the world box of everything its holder may draw.
#[derive(Clone, Copy, Debug, PartialEq)]
struct CulledHolder {
    index: usize,
    low: [f32; 3],
    high: [f32; 3],
}

impl CulledItemPlacementsResource {
    /// A camera change affects visibility only when a holder was actually culled.
    #[must_use]
    pub fn same_visibility(&self, other: &Self) -> bool {
        (self.holders.is_empty() && other.holders.is_empty()) || self == other
    }

    /// Forgets every culled item and starts culling for `clip_from_world`.
    pub fn begin(&mut self, clip_from_world: Option<Mat4>) {
        self.clip_from_world = clip_from_world;
        self.holders.clear();
    }

    /// Culls the items at `indices`, whose holder draws only inside the box from `low` to `high`.
    /// Indices must ascend between calls.
    pub fn cull(&mut self, indices: std::ops::Range<usize>, low: [f32; 3], high: [f32; 3]) {
        self.holders
            .extend(indices.map(|index| CulledHolder { index, low, high }));
    }

    /// Whether the item at `index` stays hidden from the camera `clip_from_world`. Terrain hides
    /// a holder only from the camera it was culled for; any other must have its box out of view.
    #[must_use]
    pub fn hides(&self, index: usize, clip_from_world: Option<Mat4>) -> bool {
        let Some(matrix) = clip_from_world.filter(|matrix| matrix.is_finite()) else {
            return false;
        };
        self.holders
            .binary_search_by_key(&index, |holder| holder.index)
            .is_ok_and(|found| {
                let CulledHolder { low, high, .. } = self.holders[found];
                self.clip_from_world == Some(matrix) || !box_intersects_view(matrix, low, high)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        ecs::change_detection::DetectChanges,
        prelude::{ResMut, World},
    };

    /// Terrain hides a holder only from the camera it was culled for, while one outside a new view
    /// stays hidden; without a usable camera nothing does.
    #[test]
    fn culled_items_reappear_as_soon_as_another_camera_may_see_them() {
        // The identity view holds x and y within one unit and z from zero to one.
        let camera = Mat4::IDENTITY;
        let moved = Mat4::from_translation(glam::Vec3::X * 0.25);
        let turned = Mat4::from_translation(glam::Vec3::X * -5.0);
        let mut culled = CulledItemPlacementsResource::default();
        culled.begin(Some(camera));
        let mut empty = CulledItemPlacementsResource::default();
        empty.begin(Some(moved));
        assert!(culled.same_visibility(&empty));
        let (occluded, outside) = (1, 4);
        culled.cull(occluded..occluded + 1, [-0.5, -0.5, 0.2], [0.5, 0.5, 0.8]);
        assert!(!culled.same_visibility(&empty));
        culled.cull(outside..outside + 2, [4.5, -0.5, 0.2], [5.5, 0.5, 0.8]);
        for (view, hidden) in [
            (Some(camera), &[1, 4, 5][..]),
            (Some(moved), &[4, 5][..]),
            (Some(turned), &[1][..]),
            (None, &[][..]),
            (Some(Mat4::from_cols_array(&[f32::NAN; 16])), &[][..]),
        ] {
            let found: Vec<_> = (0..7).filter(|&index| culled.hides(index, view)).collect();
            assert_eq!(found, hidden, "{view:?}");
        }
        // A frame that culls nothing, as under a shader pack, keeps nothing hidden.
        culled.begin(None);
        assert!((0..7).all(|index| !culled.hides(index, Some(camera))));
    }

    /// Publishes `next` through a fresh change tick and reports whether the resource changed.
    fn publish(world: &mut World, next: &render_model::BlockEntityFrame) -> bool {
        world.clear_trackers();
        world
            .run_system_cached_with(
                |next: bevy::prelude::In<render_model::BlockEntityFrame>,
                 mut frame: ResMut<BlockEntityFrameResource>| {
                    BlockEntityFrameResource::publish(&mut frame, &next);
                },
                next.clone(),
            )
            .unwrap();
        world
            .resource_ref::<BlockEntityFrameResource>()
            .is_changed()
    }

    #[test]
    fn only_new_geometry_or_portal_clocks_republish_the_frame() {
        let mut world = World::new();
        world.init_resource::<BlockEntityFrameResource>();
        let mut next = render_model::BlockEntityFrame {
            revision: 1,
            ..Default::default()
        };
        assert!(publish(&mut world, &next), "new geometry");
        next.portal_time_seconds = 2.0;
        assert!(!publish(&mut world, &next), "a clock without portals");
        assert_eq!(
            world
                .resource::<BlockEntityFrameResource>()
                .portal_time_seconds,
            0.0
        );
        next.portal = vec![Default::default()].into();
        assert!(publish(&mut world, &next), "a portal reads the clock");
        next.revision = 2;
        next.portal = Vec::new().into();
        assert!(publish(&mut world, &next), "new geometry");
    }
}

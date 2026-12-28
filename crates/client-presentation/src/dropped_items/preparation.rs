//! Conservative rejection after model admission and before per-copy publication and lighting.

use super::{ModelCache, ModelKey};
use bevy::{
    ecs::system::SystemParam,
    prelude::{Query, Res, With},
};
use client_world::{DroppedItemView, MAX_DROPPED_ITEM_COPIES};
use render_model::{
    ActorCullView, DroppedItemInstance, DroppedItemModel, DroppedItemPose, DroppedItemShape,
    DroppedItemSpawnPose, dropped_item::DroppedItemFrustum, mod_dropped_item_transform,
    native_dropped_item_transform,
};

/// Sampled frame inputs shared by dropped-item and rope publication.
#[derive(Default)]
pub(crate) struct DroppedItemFrame<'a> {
    pub(crate) partial_tick: f32,
    pub(crate) entity_distance: render_api::EntityDistance,
    pub(crate) fishing_line_anchors:
        &'a [crate::actor_publication::fishing_line::FishingLineAnchor],
    /// Blocks actors carry this frame, drawn with the world's block models.
    pub(crate) carried_blocks: &'a [crate::actor_publication::carried_blocks::CarriedBlock],
    pub(crate) prepared_blocks:
        Option<&'a std::sync::Arc<crate::presentation::equipment::PreparedBlockItems>>,
}

/// A shared draw list may reject against one view only when it has exactly one 3D camera.
pub(super) fn publication_frustum(
    view: Option<ActorCullView>,
    single_view: bool,
) -> Option<DroppedItemFrustum> {
    let view = view
        .filter(|view| single_view && view.max_distance.is_finite() && view.max_distance > 0.0)?;
    DroppedItemFrustum::new(view.clip_from_world, view.camera_position)
}

/// Removes first-render captures only when their actor lifetime is no longer published.
pub(super) fn retain_lifetimes(cache: &mut ModelCache, dropped: &[DroppedItemView]) {
    let live = dropped
        .iter()
        .map(|view| (view.runtime_id, view.spawn_revision))
        .collect::<std::collections::HashSet<_>>();
    cache
        .spawn_poses
        .retain(|lifetime, _| live.contains(lifetime));
}

/// Resizes the drops whose identifier a mod scales, one lookup each.
pub(super) fn apply_item_scales(
    dropped: &mut [DroppedItemView],
    mods: &ui::mod_presentation::Presentation,
) {
    if mods.item_scales.is_empty() {
        return;
    }
    for view in dropped {
        let identifier = view.item.identifier.as_deref();
        if let Some(scale) = identifier.and_then(|identifier| mods.item_scale(identifier)) {
            view.render_scale *= scale;
        }
    }
}

/// Drops items past the Entity Distance setting from this frame. Run after
/// [`retain_lifetimes`], so a hidden item keeps its captured spawn pose.
pub(super) fn retain_near(
    dropped: &mut Vec<DroppedItemView>,
    view: Option<ActorCullView>,
    distance: render_api::EntityDistance,
) {
    if let Some(view) = view.filter(|_| !distance.is_full()) {
        let camera = view.camera_position.to_array();
        dropped.retain(|item| {
            crate::presentation::actors::within_entity_distance(item.position, camera, distance)
        });
    }
}

/// Placed items whose holder the block-entity scene culled. That scene updates after item
/// publication, so its result belongs to the previous frame's camera.
#[derive(SystemParam)]
pub(super) struct HolderCulling<'w, 's> {
    culled: Option<Res<'w, render_scene::CulledItemPlacementsResource>>,
    pack_cameras: Query<'w, 's, (), With<render_scene::shaderpack::ShaderPackRendering>>,
}

impl HolderCulling<'_, '_> {
    /// Whether the holder of the placement at `index` is hidden from this frame's `view`. A
    /// shader pack's shadow map draws unseen items, so nothing is hidden while one renders.
    pub(super) fn hides(&self, index: usize, view: Option<ActorCullView>) -> bool {
        self.culled
            .as_ref()
            .is_some_and(|culled| culled.hides(index, view.map(|view| view.clip_from_world)))
            && self.pack_cameras.is_empty()
    }
}

impl ModelCache {
    /// Whether `model` stays within the reach its holder's cull box assumed.
    pub(super) fn stays_in_holder(&mut self, model: u32) -> bool {
        // Static sprites and cubes are centred and span one unit.
        matches!(
            self.models[model as usize],
            DroppedItemModel::Sprite(_) | DroppedItemModel::Cube(_)
        ) || self
            .bounds(model)
            .is_some_and(|bounds| bounds.within(render_model::PLACED_ITEM_REACH))
    }
}

/// One item's current interpolation and its lifetime's original first-render inputs.
pub(super) struct DropPreparation<'a> {
    pub view: &'a DroppedItemView,
    pub native_origin: [f32; 3],
    pub camera: Option<([f32; 3], f32)>,
    pub frustum: Option<&'a DroppedItemFrustum>,
    /// A mod's retained pose override; while set it replaces the native bob and spin.
    pub mod_transform: Option<ui::mod_presentation::ItemTransform>,
}

/// Successful admission, including items omitted only from this frame's draw list.
pub(super) struct PreparedDrop {
    model: u32,
    position: [f32; 3],
    transforms: [[[f32; 4]; 3]; MAX_DROPPED_ITEM_COPIES],
    /// What 32-bit rounding took from each transform's position.
    remainders: [[f32; 3]; MAX_DROPPED_ITEM_COPIES],
    visible: bool,
    copies: usize,
}

impl DropPreparation<'_> {
    /// Captures the spawn pose only after successful admission. Cold models still resolve in
    /// order, preserving atlas pressure and transient failures even while outside the view.
    pub(super) fn model(
        &self,
        cache: &mut ModelCache,
        key: &ModelKey,
        shape: DroppedItemShape,
        resolve: impl FnOnce(&mut ModelCache) -> Option<u32>,
    ) -> Option<PreparedDrop> {
        let model = cache.resident(key).or_else(|| resolve(cache))?;
        if cache.is_planning() {
            return Some(PreparedDrop {
                model,
                position: self.view.position,
                transforms: [[[0.0; 4]; 3]; MAX_DROPPED_ITEM_COPIES],
                remainders: [[0.0; 3]; MAX_DROPPED_ITEM_COPIES],
                visible: false,
                copies: 0,
            });
        }
        let pose = cache.spawn_pose((self.view.runtime_id, self.view.spawn_revision), || {
            DroppedItemSpawnPose::new(self.native_origin, self.camera)
        });
        let mut position = self.view.position;
        let (mod_pose, yaw) = match self.mod_transform {
            Some(transform) => {
                position[1] += transform.offset_y;
                (
                    Some(DroppedItemPose {
                        pitch: transform.pitch_degrees.to_radians(),
                        yaw: transform.yaw_degrees.to_radians(),
                        roll: transform.roll_degrees.to_radians(),
                    }),
                    0.0,
                )
            }
            None => {
                position[1] += pose.bob(self.view.age_ticks, self.view.bob_phase, shape)
                    * self.view.bob_multiplier;
                (None, pose.yaw(self.view.yaw_radians))
            }
        };
        let mut transforms = [[[0.0; 4]; 3]; MAX_DROPPED_ITEM_COPIES];
        let mut remainders = [[0.0; 3]; MAX_DROPPED_ITEM_COPIES];
        let count = if shape == DroppedItemShape::Shield {
            1
        } else {
            usize::from(self.view.copy_count).min(MAX_DROPPED_ITEM_COPIES)
        };
        for ((rows, remainder), offset) in transforms
            .iter_mut()
            .zip(&mut remainders)
            .zip(&self.view.copy_offsets)
            .take(count)
        {
            let offset = if shape == DroppedItemShape::Shield {
                [0.0; 3]
            } else {
                *offset
            };
            let placed = |origin| {
                let scale = self.view.render_scale;
                match mod_pose {
                    Some(rotation) => {
                        mod_dropped_item_transform(origin, rotation, offset, scale, shape)
                    }
                    None => native_dropped_item_transform(origin, yaw, offset, scale, shape),
                }
            };
            *rows = placed(position);
            // The copy's offset turns with the item, so it rounds apart from the position.
            let turned = placed([0.0; 3]);
            *remainder = std::array::from_fn(|axis| {
                let exact = f64::from(position[axis]) + f64::from(turned[axis][3]);
                (exact - f64::from(rows[axis][3])) as f32 + self.view.position_remainder[axis]
            });
        }
        let hidden = self.valid_inputs()
            && self
                .frustum
                .and_then(|frustum| cache.bounds(model).map(|bounds| (frustum, bounds)))
                .is_some_and(|(frustum, bounds)| {
                    transforms[..count].iter().all(|rows| {
                        bounds
                            .transformed(*rows)
                            .is_some_and(|bounds| frustum.rejects(bounds))
                    })
                });
        Some(PreparedDrop {
            model,
            position,
            transforms,
            remainders,
            visible: !hidden,
            copies: count,
        })
    }

    /// Invalid animation data or copy counts cannot prove that a draw is outside the view.
    fn valid_inputs(&self) -> bool {
        let view = self.view;
        (1..=MAX_DROPPED_ITEM_COPIES).contains(&usize::from(view.copy_count))
            && view
                .position
                .into_iter()
                .chain(self.native_origin)
                .all(f32::is_finite)
            && [
                view.age_ticks,
                view.bob_phase,
                view.bob_multiplier,
                view.render_scale,
                view.yaw_radians,
            ]
            .into_iter()
            .all(f32::is_finite)
            && self
                .camera
                .is_none_or(|(eye, yaw)| eye.into_iter().chain([yaw]).all(f32::is_finite))
            && view.copy_offsets[..usize::from(view.copy_count)]
                .iter()
                .flatten()
                .all(|v| v.is_finite())
    }
}

impl PreparedDrop {
    /// Samples light only for surviving items, retaining copy order and item glint flags.
    pub(super) fn append(
        self,
        view: &DroppedItemView,
        instances: &mut Vec<DroppedItemInstance>,
        light: impl FnOnce([f32; 3]) -> (u8, u8),
    ) {
        let Self {
            model,
            position,
            transforms,
            remainders,
            visible,
            copies,
        } = self;
        if !visible {
            return;
        }
        let (block_level, sky_level) = light(position);
        for (world_from_item, position_remainder) in
            transforms.into_iter().zip(remainders).take(copies)
        {
            instances.push(DroppedItemInstance {
                model,
                world_from_item,
                position_remainder,
                block_level: u32::from(block_level),
                sky_level: u32::from(sky_level),
                overlay_rgba8: 0,
                glint: view.item.enchanted || view.item.glint.enabled().unwrap_or(false),
            });
        }
    }
}

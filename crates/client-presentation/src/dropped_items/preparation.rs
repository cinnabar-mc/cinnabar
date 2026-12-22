//! Conservative rejection after model admission and before per-copy publication and lighting.

use super::{ModelCache, ModelKey};
use bevy::{
    asset::Assets,
    camera::RenderTarget,
    ecs::system::SystemParam,
    image::Image,
    prelude::{Camera, Camera3d, Entity, Has, Query, Res, With},
    render::camera::TemporalJitter,
    window::{PrimaryWindow, Window, WindowRef},
};
use client_world::{DroppedItemView, MAX_DROPPED_ITEM_COPIES};
use render_model::{
    ActorCullView, DroppedItemInstance, DroppedItemShape, DroppedItemSpawnPose,
    dropped_item::DroppedItemFrustum, native_dropped_item_transform,
};

/// The 3D cameras and outputs that decide whether publication culls.
#[derive(SystemParam)]
pub(super) struct PublicationCameras<'w, 's> {
    cameras: Query<
        'w,
        's,
        (&'static Camera, &'static RenderTarget, Has<TemporalJitter>),
        With<Camera3d>,
    >,
    primary: Query<'w, 's, (Entity, &'static Window), With<PrimaryWindow>>,
    images: Option<Res<'w, Assets<Image>>>,
}

impl PublicationCameras<'_, '_> {
    /// Retains draws for multiple cameras, and for jitter, subviews or output shapes absent from
    /// the publication view.
    pub(super) fn frustum(&self, view: Option<ActorCullView>) -> Option<DroppedItemFrustum> {
        publication_frustum(
            view,
            self.cameras.single().is_ok_and(|(camera, target, jitter)| {
                !jitter
                    && camera.sub_camera_view.is_none()
                    && camera.viewport.is_none()
                    && self.has_primary_window_shape(target)
            }),
        )
    }

    /// The publication view has the primary window's aspect ratio. Bevy reshapes the drawn view
    /// to the camera's own output after publication, so any other output may show more.
    fn has_primary_window_shape(&self, target: &RenderTarget) -> bool {
        match target {
            RenderTarget::Window(WindowRef::Primary) => true,
            RenderTarget::Window(WindowRef::Entity(window)) => self
                .primary
                .single()
                .is_ok_and(|(primary, _)| primary == *window),
            RenderTarget::Image(output) => self
                .images
                .as_deref()
                .and_then(|images| images.get(&output.handle))
                .zip(self.primary.single().ok())
                .is_some_and(|(image, (_, window))| image.size() == window.physical_size()),
            RenderTarget::TextureView(_) | RenderTarget::None { .. } => false,
        }
    }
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

/// Whether every copy of an admitted model lies outside the only view that draws it. A missing
/// view, unknown bounds or a non-finite transform cannot prove that.
pub(super) fn outside_view(
    cache: &mut ModelCache,
    model: u32,
    transforms: &[[[f32; 4]; 3]],
    frustum: Option<&DroppedItemFrustum>,
) -> bool {
    frustum
        .and_then(|frustum| cache.bounds(model).map(|bounds| (frustum, bounds)))
        .is_some_and(|(frustum, bounds)| {
            transforms
                .iter()
                .all(|rows| frustum.rejects_placed(bounds, *rows))
        })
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

/// One item's current interpolation and its lifetime's original first-render inputs.
pub(super) struct DropPreparation<'a> {
    pub view: &'a DroppedItemView,
    pub native_origin: [f32; 3],
    pub camera: Option<([f32; 3], f32)>,
    pub frustum: Option<&'a DroppedItemFrustum>,
}

/// Successful admission, including items omitted only from this frame's draw list.
pub(super) struct PreparedDrop {
    model: u32,
    position: [f32; 3],
    transforms: [[[f32; 4]; 3]; MAX_DROPPED_ITEM_COPIES],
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
                visible: false,
                copies: 0,
            });
        }
        let pose = cache.spawn_pose((self.view.runtime_id, self.view.spawn_revision), || {
            DroppedItemSpawnPose::new(self.native_origin, self.camera)
        });
        let mut position = self.view.position;
        position[1] +=
            pose.bob(self.view.age_ticks, self.view.bob_phase, shape) * self.view.bob_multiplier;
        let yaw = pose.yaw(self.view.yaw_radians);
        let mut transforms = [[[0.0; 4]; 3]; MAX_DROPPED_ITEM_COPIES];
        let count = if shape == DroppedItemShape::Shield {
            1
        } else {
            usize::from(self.view.copy_count).min(MAX_DROPPED_ITEM_COPIES)
        };
        for (rows, offset) in transforms
            .iter_mut()
            .zip(&self.view.copy_offsets)
            .take(count)
        {
            *rows = native_dropped_item_transform(
                position,
                yaw,
                if shape == DroppedItemShape::Shield {
                    [0.0; 3]
                } else {
                    *offset
                },
                self.view.render_scale,
                shape,
            );
        }
        let hidden =
            self.valid_inputs() && outside_view(cache, model, &transforms[..count], self.frustum);
        Some(PreparedDrop {
            model,
            position,
            transforms,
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
            visible,
            copies,
        } = self;
        if !visible {
            return;
        }
        let (block_level, sky_level) = light(position);
        for world_from_item in transforms.into_iter().take(copies) {
            instances.push(DroppedItemInstance {
                model,
                world_from_item,
                block_level: u32::from(block_level),
                sky_level: u32::from(sky_level),
                overlay_rgba8: 0,
                glint: view.item.enchanted || view.item.glint.enabled().unwrap_or(false),
            });
        }
    }
}

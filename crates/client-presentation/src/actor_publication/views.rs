use bevy::prelude::Projection;
use render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS;

/// Rigs this far outside the view on every side still animate, so only a turn faster than this
/// in one tick shows a rig its held pose for that tick.
const ANIMATION_GUARD_DEGREES: f32 = 30.0;

/// Converts the camera orientation to the actor animation query angles.
pub(super) fn actor_camera_rotation(rotation: bevy::math::Quat) -> [f32; 2] {
    let (yaw, pitch, _) = rotation.to_euler(bevy::math::EulerRot::YXZ);
    [
        -pitch.to_degrees(),
        (180.0 - yaw.to_degrees()).rem_euclid(360.0),
    ]
}

/// Captures the close-item presentation heading at its first visible position.
pub(super) fn dropped_item_camera(
    position: [f32; 3],
    rotation: bevy::math::Quat,
) -> ([f32; 3], f32) {
    (position, actor_camera_rotation(rotation)[1])
}

/// The camera's frustum widened by the guard band, with the render distances.
pub(super) fn animation_view(
    transform: &bevy::prelude::Transform,
    projection: &Projection,
) -> Option<actor_animation::ActorAnimationView> {
    let Projection::Perspective(perspective) = projection else {
        return None;
    };
    let (guard, limit) = (ANIMATION_GUARD_DEGREES.to_radians(), 85f32.to_radians());
    let half_vertical = perspective.fov * 0.5;
    let half_horizontal = (half_vertical.tan() * perspective.aspect_ratio).atan();
    let (half_vertical, half_horizontal) = (
        (half_vertical + guard).min(limit),
        (half_horizontal + guard).min(limit),
    );
    let clip = glam::camera::rh::proj::directx::perspective_infinite_reverse(
        half_vertical * 2.0,
        half_horizontal.tan() / half_vertical.tan(),
        perspective.near,
    ) * transform.to_matrix().inverse();
    let [x, y, z, w] = [0, 1, 2, 3].map(|row| clip.row(row));
    let planes = [w + x, w - x, w + y, w - y, z, w - z].map(|plane| plane.to_array());
    planes
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then(|| actor_animation::ActorAnimationView {
            planes,
            camera: transform.translation.to_array(),
            player_distance: MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
            entity_radius: render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS,
        })
}

/// Stops animating non-players past the drawn entity distance; players are unaffected.
pub(super) fn limit_entities(
    view: actor_animation::ActorAnimationView,
    distance: render_api::EntityDistance,
) -> actor_animation::ActorAnimationView {
    actor_animation::ActorAnimationView {
        entity_radius: distance.scale(view.entity_radius),
        ..view
    }
}

/// The last animation view with the camera it was built from; an unchanged camera reuses it.
#[derive(Default)]
pub(super) struct AnimationViewMemo(
    Option<(
        [u32; 10],
        [u32; 3],
        Option<actor_animation::ActorAnimationView>,
    )>,
);

impl AnimationViewMemo {
    /// [`animation_view`] for this camera, rebuilt only when its transform or perspective changes.
    pub(super) fn view(
        &mut self,
        transform: &bevy::prelude::Transform,
        projection: &Projection,
    ) -> Option<actor_animation::ActorAnimationView> {
        let Projection::Perspective(perspective) = projection else {
            return animation_view(transform, projection);
        };
        // The fields `animation_view` reads.
        let perspective =
            [perspective.fov, perspective.aspect_ratio, perspective.near].map(f32::to_bits);
        // Compared by bits, so signed zeros and other equal floats that build different views
        // never share one.
        let placement = [
            transform.translation.x,
            transform.translation.y,
            transform.translation.z,
            transform.rotation.x,
            transform.rotation.y,
            transform.rotation.z,
            transform.rotation.w,
            transform.scale.x,
            transform.scale.y,
            transform.scale.z,
        ]
        .map(f32::to_bits);
        if let Some((cached_placement, cached_perspective, view)) = &self.0
            && *cached_placement == placement
            && *cached_perspective == perspective
        {
            #[cfg(any(test, debug_assertions))]
            {
                let fresh = animation_view(transform, projection);
                assert!(
                    crate::reuse_check::same_debug(view, &fresh),
                    "a reused animation view must match a fresh one: {view:?} != {fresh:?}"
                );
            }
            return *view;
        }
        let view = animation_view(transform, projection);
        self.0 = Some((placement, perspective, view));
        view
    }
}

impl super::ActorPresentationState<'_, '_> {
    /// Keeps the hand's independent perspective through the world's portal projection.
    pub(super) fn hand_camera_fov(&self) -> Option<f32> {
        self.camera
            .single()
            .ok()
            .and_then(|(_, projection)| crate::camera::first_person_hand_fov(projection))
    }

    /// Whether the world camera draws through a shader pack, whose shadow pass also needs the
    /// local body that first person hides from the camera.
    pub(super) fn shader_pack_rendering(&self) -> bool {
        !self.pack_cameras.is_empty()
    }

    /// Captures the active render camera's actor admission bounds.
    pub(super) fn cull_view(&self) -> Option<render_model::ActorCullView> {
        self.camera
            .single()
            .ok()
            .map(|(transform, projection)| render_model::ActorCullView {
                clip_from_world: projection.get_clip_from_view() * transform.to_matrix().inverse(),
                camera_position: transform.translation,
                max_distance: MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
            })
    }
}

/// Applies admitted local swings and camera rotation without advancing actor ticks.
pub(super) fn refresh_interpolation(
    stream: Option<&mut chunk_pipeline::WorldStream>,
    swing_progress: Option<actor_animation::LocalSwingProgress>,
    rotation: bevy::math::Quat,
) {
    if let Some(stream) = stream {
        if let Some(progress) = swing_progress {
            stream.sync_local_swing(progress);
        }
        stream.set_actor_camera_rotation(actor_camera_rotation(rotation));
        stream.advance_actor_interpolation_frame(0);
    }
}

#[cfg(test)]
#[path = "views_tests.rs"]
mod tests;

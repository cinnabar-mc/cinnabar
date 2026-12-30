//! The projection every world shader shares, and the exact eye it projects from.

use bevy::{
    asset::{load_internal_asset, uuid_handle},
    ecs::query::Has,
    prelude::{
        App, Camera3d, Commands, Component, DetectChangesMut, GlobalTransform, Handle,
        IntoScheduleConfigs, Mat4, Plugin, Query, Shader, Vec3, With,
    },
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems, sync_world::RenderEntity,
        view::ExtractedView,
    },
};
use render_scene::{CameraPositionRemainder, shaderpack::ShaderPackRendering};

/// Registers the camera-relative projection for every pipeline that imports it. Repeated calls
/// replace the same asset.
pub(crate) fn install_shader(app: &mut App) {
    const SHADER: Handle<Shader> = uuid_handle!("b6411dfb-6a07-4283-ab58-3aedb7cdb856");
    load_internal_asset!(
        app,
        SHADER,
        "world_projection.wesl",
        crate::shader_safety::from_wesl
    );
}

/// Draws each camera from its exact position instead of the 32-bit one its transform holds, whose
/// steps shake the picture far from the origin.
///
/// Only the projection moves: `view.world_position` stays the rounded position that shaders
/// subtract from their equally rounded world positions without error. A camera drawn by a shader
/// pack keeps its rounded eye, because the pack places its own geometry and reprojection there.
pub struct ExactCameraPositionPlugin;

impl Plugin for ExactCameraPositionPlugin {
    fn build(&self, app: &mut App) {
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };
        render_app
            .add_systems(ExtractSchedule, extract_remainders)
            .add_systems(Render, offset_eyes.in_set(RenderSystems::CreateViews));
    }
}

/// World-space distance from a view's rounded position to its exact eye.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
struct EyeRemainder(Vec3);

type RemainderCameras<'w, 's> = Query<
    'w,
    's,
    (
        RenderEntity,
        &'static GlobalTransform,
        &'static CameraPositionRemainder,
        Has<ShaderPackRendering>,
    ),
    With<Camera3d>,
>;

/// Resolves each remainder against the transform the camera is drawn with.
fn extract_remainders(
    mut commands: Commands,
    cameras: Extract<RemainderCameras>,
    mut extracted: Query<&mut EyeRemainder>,
) {
    for (entity, transform, remainder, shader_pack) in &cameras {
        let remainder = EyeRemainder(if shader_pack {
            Vec3::ZERO
        } else {
            remainder.at(transform.translation())
        });
        match extracted.get_mut(entity) {
            Ok(mut current) => {
                current.set_if_neq(remainder);
            }
            Err(_) => {
                commands.entity(entity).insert(remainder);
            }
        }
    }
}

/// Runs once on each frame's freshly extracted views, before anything reads their projection.
fn offset_eyes(mut views: Query<(&mut ExtractedView, &EyeRemainder)>) {
    for (mut view, remainder) in &mut views {
        if remainder.0 != Vec3::ZERO && view.clip_from_world.is_none() {
            offset_eye(&mut view, remainder.0);
        }
    }
}

/// Moves the eye by `remainder` in world space, leaving the view's own position unchanged.
fn offset_eye(view: &mut ExtractedView, remainder: Vec3) {
    let offset = view.world_from_view.affine().matrix3.inverse() * remainder;
    view.clip_from_view *= Mat4::from_translation(-offset);
}

/// The eye that `clip_from_view` projects from, in view space. It lies beside the origin when
/// [`offset_eye`] moved it. An orthographic projection has none.
pub(crate) fn projection_eye(clip_from_view: Mat4) -> Option<Vec3> {
    // Every depth projects the eye to one homogeneous point without x, y or w.
    let eye = clip_from_view.inverse().z_axis;
    let eye = eye.truncate() / eye.w;
    eye.is_finite().then_some(eye)
}

#[cfg(test)]
#[path = "world_projection/exact_position_tests.rs"]
mod exact_position_tests;
#[cfg(test)]
#[path = "world_projection/tests.rs"]
mod tests;

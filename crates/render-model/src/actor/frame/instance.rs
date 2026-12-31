//! The per-instance record that `actor.wesl` reads, and what keeps broken input out of it.

use bytemuck::{Pod, Zeroable};

/// The `uv_anim` of a draw without one.
pub const IDENTITY_UV_ANIM: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// A remainder only refines a position, so a broken one must not hide its actor.
pub(super) fn finite_or_zero(remainder: [f32; 3]) -> [f32; 3] {
    if remainder.iter().all(|value| value.is_finite()) {
        remainder
    } else {
        [0.0; 3]
    }
}

/// `uv_anim` with [`IDENTITY_UV_ANIM`] in place of each value that is not finite.
pub(super) fn sanitized_uv_anim(uv_anim: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|axis| {
        if uv_anim[axis].is_finite() {
            uv_anim[axis]
        } else {
            IDENTITY_UV_ANIM[axis]
        }
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct ActorGpuInstance {
    pub world_from_actor: [[f32; 4]; 3],
    pub previous_bone_base: u32,
    pub current_bone_base: u32,
    pub geometry_id: u32,
    pub texture_layer: u32,
    pub partial_tick: f32,
    pub reset_generation: u32,
    pub tint: u32,
    pub overlay_rgba8: u32,
    pub uv_anim: [f32; 4],
    pub light: u32,
    /// Two more samplers of a native multitexture material; MAX names no additional sampler.
    pub multitexture_layers: [u32; 2],
    pub material: u32,
    pub dissolve_multiplier: f32,
    pub light_color_multiplier: f32,
    pub glint: [f32; 6],
    /// Index into [`super::ActorRigRenderFrame::rasters`].
    pub raster: u32,
    /// Glow and emissive mask layers on the instance's page; MAX names no mask.
    pub mask_layers: [u32; 2],
    pub mask_strength: f32,
    /// [`super::ActorRigSubmission::position_remainder`].
    pub position_remainder: [f32; 3],
    /// Tick displacement, signed yaw in radians and fraction of the uploaded placement.
    pub placement_motion: [f32; 5],
}

impl ActorGpuInstance {
    /// Refreshes the draw's changing values while preserving the validated geometry and offsets.
    pub(super) fn refresh(
        &mut self,
        submission: &super::ActorRigSubmission,
        location: Option<super::ActorArtworkLocation>,
        partial_tick: f32,
    ) {
        *self = Self {
            world_from_actor: submission.world_from_actor,
            texture_layer: submission.texture_layer,
            partial_tick,
            tint: submission.tint,
            uv_anim: sanitized_uv_anim(submission.uv_anim),
            light: submission.light,
            overlay_rgba8: submission.overlay_rgba8,
            multitexture_layers: location
                .and_then(|location| location.multitexture)
                .unwrap_or([u32::MAX; 2]),
            material: submission.material.gpu_word(),
            glint: submission.material.glint.parameters(),
            dissolve_multiplier: if submission.material.dissolve_multiplier.is_finite() {
                submission.material.dissolve_multiplier.max(0.0)
            } else {
                1.0
            },
            light_color_multiplier: if submission.material.light_color_multiplier.is_finite() {
                submission.material.light_color_multiplier
            } else {
                1.0
            },
            mask_layers: [
                submission.material.masks.glow_layer,
                submission.material.masks.emissive_layer,
            ],
            mask_strength: if submission.material.masks.strength.is_finite() {
                submission.material.masks.strength
            } else {
                0.0
            },
            position_remainder: finite_or_zero(submission.position_remainder),
            placement_motion: [0.0; 5],
            ..*self
        };
    }
}

impl Default for ActorGpuInstance {
    fn default() -> Self {
        Self {
            light_color_multiplier: 1.0,
            mask_layers: [u32::MAX; 2],
            ..Self::zeroed()
        }
    }
}

pub const ACTOR_GPU_INSTANCE_WORDS: usize = std::mem::size_of::<ActorGpuInstance>() / 4;
const _: () = assert!(std::mem::size_of::<ActorGpuInstance>() == ACTOR_GPU_INSTANCE_WORDS * 4);

const _: () = assert!(std::mem::offset_of!(ActorGpuInstance, placement_motion) == 43 * 4);

//! Retained portal parameters for the block-entity pass.

use super::BlockEntityGpu;
use crate::upload_staging::FrameUploads;

/// Updates portal fog and animation only when the shader-visible words change.
pub(super) fn prepare(
    gpu: &mut BlockEntityGpu,
    uploads: &FrameUploads,
    frame: &render_scene::BlockEntityFrameResource,
    atmosphere: render_scene::AtmosphereFrame,
) {
    let [red, green, blue] = atmosphere.fog_color();
    let portal_parameters = [
        frame.portal_star_rect,
        [frame.portal_time_seconds, 0.0, 0.0, 0.0],
        [red, green, blue, atmosphere.fog_start()],
        [atmosphere.fog_end(), 0.0, 0.0, 0.0],
    ];
    if gpu.portal_parameters.as_ref().map(bytemuck::bytes_of)
        != Some(bytemuck::bytes_of(&portal_parameters))
    {
        uploads.write(
            &gpu.portal_uniform,
            0,
            bytemuck::cast_slice(&portal_parameters),
        );
        gpu.portal_parameters = Some(portal_parameters);
        #[cfg(test)]
        {
            gpu.portal_uploads += 1;
        }
    }
}

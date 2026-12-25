// Projects shared world corners through one camera-relative path for identical clip coordinates.
// Integer block subtraction preserves precision far from the origin.

/// Returns local relative to camera, subtracting whole section blocks as integers first.
/// Shared corners remain identical across sections and precise far from the origin.
fn section_camera_offset(section_origin: vec3<i32>, local: vec3<f32>, camera: vec3<f32>) -> vec3<f32> {
    let camera_block = vec3<i32>(floor(camera));
    return vec3<f32>(section_origin - camera_block) + local - (camera - vec3<f32>(camera_block));
}

/// Clip position of a point `offset` from `view.world_position`.
/// `camera_clip` is `view.clip_from_view[3]`, where that position itself projects. It carries the
/// part of the eye that 32-bit world coordinates round away, and multiplying an absolute position
/// by `clip_from_world` would instead cancel huge terms and shake the picture far from the origin.
/// Declare position outputs invariant to preserve matching arithmetic across world passes.
/// Absolute positions pass `world - view.world_position` so overlays align with terrain.
/// Pass a matrix read from its binding. Startup crashes in an Adreno Vulkan shader compiler
/// coincided with forwarding a matrix parameter to another function, so avoid that pattern.
fn camera_offset_clip(clip_from_world: mat4x4<f32>, camera_clip: vec4<f32>, offset: vec3<f32>) -> vec4<f32> {
    return clip_from_world * vec4(offset, 0.0) + camera_clip;
}

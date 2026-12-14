import render::chunk_records::{chunk_origins, animations, animation_frames, clock};

import render::material::{MaterialGpu, materials, positional_material_id, texture_layer, texture_page, texture_cube_uv, texture_gradient_scale, material_face_is_visible, material_uses_native_leaf_colour, material_uses_overlay_mask, material_uv_flags, material_ao_shade, material_mask_varyings, material_mask_reference};
@if(ENHANCED_SHADOW)
import render::enhanced::caster::caster_clip;
import bevy_render::view::View;
import render::biome_tint::{blended_biome_tint, blended_biome_tint_gamma, positional_uniform_tint_gamma, uniform_biome_tint_gamma};
import render::world_projection::{section_camera_offset, camera_offset_clip};
import render::lighting::{light_ao_factor, light_colour, lit_colour, material_ambient_occlusion, material_face_shade, point_lit_terrain_light_colour, tint_to_gamma, tint_to_linear, terrain_light_levels};
@if(ALPHA_TO_COVERAGE)
import render::lighting::{CutoutSample, cutout_alpha_array, cutout_mix};
@if(ENHANCED)
import render::enhanced::view::{sky_illumination, material_class, shade_surface, waved_position};

const TERRAIN_ALPHA_THRESHOLD: f32 = 0.5;

struct PackedQuad {
    geometry: u32,
    material_id: u32,
}

struct AtmosphereUniform {
    sun_direction_daylight: vec4<f32>,
    moon_direction_phase: vec4<f32>,
    sky_zenith_rain: vec4<f32>,
    sky_horizon_thunder: vec4<f32>,
    fog_color_start: vec4<f32>,
    fog_end_time: vec4<f32>,
    sunrise_band: vec4<f32>,
    sky_extra: vec4<f32>,
    liquid_distance: vec4<f32>,
    fog_gamma: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> quads: array<PackedQuad>;
@group(0) @binding(4) var block_textures_page_0: texture_2d_array<f32>;
@group(0) @binding(5) var block_textures_page_1: texture_2d_array<f32>;
@group(0) @binding(19) var block_textures_page_2: texture_2d_array<f32>;
@group(0) @binding(20) var block_textures_page_3: texture_2d_array<f32>;
@group(0) @binding(21) var block_textures_page_4: texture_2d_array<f32>;
@group(0) @binding(6) var block_sampler: sampler;
@group(0) @binding(13) var<storage, read> geometry_streams: array<u32>;
@group(0) @binding(15) var<uniform> atmosphere: AtmosphereUniform;
@group(0) @binding(NATIVE_LEAF_TEXTURE_BINDING_0) var native_leaf_textures_page_0: texture_2d_array<f32>;
@group(0) @binding(NATIVE_LEAF_TEXTURE_BINDING_1) var native_leaf_textures_page_1: texture_2d_array<f32>;
@group(0) @binding(NATIVE_LEAF_TEXTURE_BINDING_2) var native_leaf_textures_page_2: texture_2d_array<f32>;
@group(0) @binding(NATIVE_LEAF_TEXTURE_BINDING_3) var native_leaf_textures_page_3: texture_2d_array<f32>;
@group(0) @binding(NATIVE_LEAF_TEXTURE_BINDING_4) var native_leaf_textures_page_4: texture_2d_array<f32>;
@group(0) @binding(NATIVE_LEAF_SAMPLER_BINDING) var native_leaf_sampler: sampler;

struct AnimationFrameSampleGpu {
    current_texture: u32,
    next_texture: u32,
    blend: f32,
}

fn select_animation_frames_gpu(material: MaterialGpu) -> AnimationFrameSampleGpu {
    if (material.animation == 0xffffffffu) {
        return AnimationFrameSampleGpu(material.texture, material.texture, 0.0);
    }
    let animation = animations(material.animation);
    let current_index =
        (clock.tick / animation.ticks_per_frame) % animation.frame_count;
    let current_texture = animation_frames(animation.frame_start + current_index);
    if ((animation.flags & 1u) == 0u || animation.frame_count == 1u) {
        return AnimationFrameSampleGpu(current_texture, current_texture, 0.0);
    }
    let next_index = (current_index + 1u) % animation.frame_count;
    let next_texture = animation_frames(animation.frame_start + next_index);
    let frame_tick = clock.tick % animation.ticks_per_frame;
    let blend = (f32(frame_tick) + clamp(clock.partial_tick, 0.0, 0.99999994)) /
        f32(animation.ticks_per_frame);
    return AnimationFrameSampleGpu(current_texture, next_texture, blend);
}

struct VertexOutput {
    @builtin(position) @invariant clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) current_texture: u32,
    // Face, extents and UV turn of the quad; see `pack_quad_shape`.
    @location(2) @interpolate(flat) quad_shape: u32,
    @location(3) @interpolate(flat) material_flags: u32,
    @location(4) local_position: vec3<f32>,
    @location(5) @interpolate(flat) biome_record: u32,
    @location(6) @interpolate(flat) next_texture: u32,
    @location(7) @interpolate(flat) frame_blend: f32,
    @location(8) world_position: vec3<f32>,
    // Only Enhanced shading reads the baked lightmap colour; vanilla samples the
    // native table from `native_light_levels` per fragment.
    @if(ENHANCED)
    @location(9) lighting: vec3<f32>,
    @if(ENHANCED)
    @location(10) sky_light: f32,
    @if(ENHANCED)
    @location(11) ambient_occlusion: f32,
    @if(ENHANCED)
    @location(12) @interpolate(flat) surface_class: u32,
    @if(!ENHANCED)
    @location(10) native_light_levels: vec2<f32>,
    @if(!ENHANCED)
    @location(11) native_ao_face: f32,
    @if(!ENHANCED)
    @location(12) @interpolate(flat) uniform_tint_gamma: vec4<f32>,
    // Cinnabar masks: inverted glow and emissive references (zero names none) and strength bits.
    @if(!ENHANCED)
    @location(13) @interpolate(flat) masks: vec3<u32>,
}

fn quad_corner(face: u32, corner: u32, origin: vec3<f32>, width: f32, height: f32) -> vec3<f32> {
    var corners = array<vec3<f32>, 4>(origin, origin, origin, origin);
    switch face {
        case 0u: {
            corners = array<vec3<f32>, 4>(
                origin,
                origin + vec3(0.0, 0.0, width),
                origin + vec3(0.0, height, width),
                origin + vec3(0.0, height, 0.0),
            );
        }
        case 1u: {
            let base = origin + vec3(1.0, 0.0, 0.0);
            corners = array<vec3<f32>, 4>(
                base,
                base + vec3(0.0, height, 0.0),
                base + vec3(0.0, height, width),
                base + vec3(0.0, 0.0, width),
            );
        }
        case 2u: {
            corners = array<vec3<f32>, 4>(
                origin,
                origin + vec3(width, 0.0, 0.0),
                origin + vec3(width, 0.0, height),
                origin + vec3(0.0, 0.0, height),
            );
        }
        case 3u: {
            let base = origin + vec3(0.0, 1.0, 0.0);
            corners = array<vec3<f32>, 4>(
                base,
                base + vec3(0.0, 0.0, height),
                base + vec3(width, 0.0, height),
                base + vec3(width, 0.0, 0.0),
            );
        }
        case 4u: {
            corners = array<vec3<f32>, 4>(
                origin,
                origin + vec3(0.0, height, 0.0),
                origin + vec3(width, height, 0.0),
                origin + vec3(width, 0.0, 0.0),
            );
        }
        default: {
            let base = origin + vec3(0.0, 0.0, 1.0);
            corners = array<vec3<f32>, 4>(
                base,
                base + vec3(width, 0.0, 0.0),
                base + vec3(width, height, 0.0),
                base + vec3(0.0, height, 0.0),
            );
        }
    }
    return corners[corner];
}

fn face_normal(face: u32) -> vec3<f32> {
    switch face {
        case 0u: { return vec3(-1.0, 0.0, 0.0); }
        case 1u: { return vec3(1.0, 0.0, 0.0); }
        case 2u: { return vec3(0.0, -1.0, 0.0); }
        case 3u: { return vec3(0.0, 1.0, 0.0); }
        case 4u: { return vec3(0.0, 0.0, -1.0); }
        default: { return vec3(0.0, 0.0, 1.0); }
    }
}

/// Texture coordinates at in-quad `position` (see `quad_position`). The map is
/// affine, so positions just outside the quad continue its texture mapping.
fn greedy_uv(face: u32, position: vec2<f32>, width: f32, height: f32, flags: u32) -> vec2<f32> {
    // Native cube UV axes: West +Z/-Y, East -Z/-Y, North -X/-Y,
    // South +X/-Y, Down +X/-Z, Up +X/+Z. Opposing cutout faces
    // must not share the same projected alpha mask.
    var uv = vec2(position.x, height - position.y);
    switch face {
        case 1u, 4u: { uv = vec2(width - position.x, height - position.y); }
        case 3u: { uv = position; }
        default: {}
    }

    var extents = vec2(width, height);
    switch flags & 3u {
        case 1u: {
            uv = vec2(uv.y, width - uv.x);
            extents = vec2(height, width);
        }
        case 2u: {
            uv = vec2(width - uv.x, height - uv.y);
        }
        case 3u: {
            uv = vec2(height - uv.y, uv.x);
            extents = vec2(height, width);
        }
        default: {}
    }
    if ((flags & 4u) != 0u) {
        uv.x = extents.x - uv.x;
    }
    if ((flags & 8u) != 0u) {
        uv.y = extents.y - uv.y;
    }
    return uv;
}

/// The two in-plane world axes of a cube face: the quad's width axis, then its height axis.
fn quad_axes(face: u32) -> array<vec3<f32>, 2> {
    switch face / 2u {
        case 0u: { return array<vec3<f32>, 2>(vec3(0.0, 0.0, 1.0), vec3(0.0, 1.0, 0.0)); }
        case 1u: { return array<vec3<f32>, 2>(vec3(1.0, 0.0, 0.0), vec3(0.0, 0.0, 1.0)); }
        default: { return array<vec3<f32>, 2>(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0)); }
    }
}

/// In-quad coordinates, in blocks along the width and height axes, of an
/// offset from the quad's origin block corner such as `quad_corner` returns.
fn quad_position(face: u32, offset: vec3<f32>) -> vec2<f32> {
    let axes = quad_axes(face);
    return vec2(dot(offset, axes[0]), dot(offset, axes[1]));
}

// Pulls clamped texture coordinates inside the quad's last texel, which
// repeat addressing would otherwise wrap to the opposite edge.
const CUBE_UV_EDGE_INSET: f32 = 1.0 / 16384.0;

/// Largest texture coordinates that still sample a quad's own last texels.
fn greedy_uv_limit(width: f32, height: f32, flags: u32) -> vec2<f32> {
    let extents = select(vec2(width, height), vec2(height, width), (flags & 1u) != 0u);
    return extents - vec2(CUBE_UV_EDGE_INSET);
}

/// One flat word of what fragments read about a quad: the face in bits 0-2, width and height
/// less one in bits 3-6 and 7-10, and the UV quarter-turn bit of `uv_flags` in bit 11. It
/// replaces an interpolated normal and two flat UV limits with exact integer fields.
fn pack_quad_shape(face: u32, width: f32, height: f32, uv_flags: u32) -> u32 {
    return face | ((u32(width) - 1u) << 3u) | ((u32(height) - 1u) << 7u) | ((uv_flags & 1u) << 11u);
}

fn quad_shape_normal(shape: u32) -> vec3<f32> {
    return face_normal(shape & 7u);
}

/// `greedy_uv_limit` of a packed quad.
fn quad_shape_uv_limit(shape: u32) -> vec2<f32> {
    let width = f32(((shape >> 3u) & 15u) + 1u);
    let height = f32(((shape >> 7u) & 15u) + 1u);
    return greedy_uv_limit(width, height, shape >> 11u);
}

// Consecutive units share an instance; reject padding before fetching a descriptor or geometry.
@if(TERRAIN_UNITS)
@group(2) @binding(0) var<storage, read> terrain_units: array<vec4<u32>>;

@if(TERRAIN_UNITS)
@vertex
fn vertex_unit(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    // Header locates packed visibility references beside stable descriptor slots.
    let unit_index = instance_index * TERRAIN_UNITS_PER_INSTANCE
        + vertex_index / (TERRAIN_UNIT_QUADS * 4u);
    if (unit_index >= terrain_units[0].y) {
        var invisible: VertexOutput;
        invisible.clip_position = vec4(2.0, 2.0, 2.0, 1.0);
        return invisible;
    }
    let references = terrain_units[0].x;
    let slot = terrain_units[references + unit_index / 4u][unit_index % 4u];
    let unit = terrain_units[1u + slot];
    let quad = (vertex_index / 4u) % TERRAIN_UNIT_QUADS;
    if (quad >= unit.y || unit.w != 0u) {
        var invisible: VertexOutput;
        invisible.clip_position = vec4(2.0, 2.0, 2.0, 1.0);
        return invisible;
    }
    return cube_vertex(unit.z * 4u + vertex_index % 4u, unit.x + quad);
}

// Per-section and indirect draws fetch their vertex index and first instance from vertex
// buffer 0, offset by the base vertex on every backend. GPU-culled commands bind the
// cull kernel's draw offsets (`chunk/gpu_cull/cull.wgsl`), CPU-planned draws an identity buffer
// whose instance part is zero, keeping their builtin first instance.
@vertex
fn vertex(
    @location(0) offsets: vec2<u32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    return cube_vertex(offsets.x, offsets.y + instance_index);
}

// Expand cube edges within their face to cover T-junction gaps from subpixel snapping.
const CUBE_SEAM_SEAL_PIXELS: f32 = 1.0 / 64.0;
// Dampen nearly parallel projected edges so a thin face grows by at most a quarter pixel.
const CUBE_SEAM_MIN_EDGE_SINE: f32 = 1.0 / 16.0;
// Largest in-plane step per unit of clip w, reached only when an edge points
// along the view ray and moving along it barely changes the screen position.
const CUBE_SEAM_MAX_STEP: f32 = CUBE_SEAM_MAX_STEP_VALUE;

/// Returns bounded in-plane corner steps that advance both projected edges by seal_pixels.
/// Reverses steps behind the camera to preserve sealing after near-plane clipping.
fn seal_steps(clip: vec4<f32>, du: vec4<f32>, dv: vec4<f32>, seal_pixels: f32) -> vec2<f32> {
    // Screen pixels moved per world unit along each axis, times w squared.
    let half_viewport = 0.5 * view.viewport.zw;
    let screen_u = (du.xy * clip.w - clip.xy * du.w) * half_viewport;
    let screen_v = (dv.xy * clip.w - clip.xy * dv.w) * half_viewport;
    let length_u = length(screen_u);
    let length_v = length(screen_v);
    let spanned = abs(screen_u.x * screen_v.y - screen_u.y * screen_v.x);
    let area = max(max(spanned, CUBE_SEAM_MIN_EDGE_SINE * length_u * length_v), 1e-30);
    // A step along one axis moves the edge running along the other axis
    // outward, perpendicular to itself, by the seal width.
    let scale = seal_pixels * clip.w * abs(clip.w) / area;
    let bound = CUBE_SEAM_MAX_STEP * abs(clip.w);
    return clamp(scale * vec2(length_v, length_u), vec2(-bound), vec2(bound));
}

/// A cube quad corner with its seams sealed by `CUBE_SEAM_SEAL_PIXELS`.
fn cube_vertex(vertex_index: u32, instance_index: u32) -> VertexOutput {
    return sealed_cube_vertex(vertex_index, instance_index, CUBE_SEAM_SEAL_PIXELS);
}

/// A packed cube quad and its section, decoded as every cube program reads it.
struct CubeQuad {
    /// Block corner of the quad's origin block, relative to the section origin.
    local_origin: vec3<f32>,
    face: u32,
    /// Extent in blocks along the face's width and height axes (`quad_axes`).
    width: f32,
    height: f32,
    /// Section origin in blocks, and the section's biome record in `w`.
    chunk_origin: vec4<i32>,
    /// Record index of the quad's four corner light samples in `geometry_streams`.
    lighting_record_index: u32,
    material_id: u32,
    /// `material_id` after positional variation at the origin block.
    selected_material_id: u32,
}

/// Decodes packed quad `instance_index` of the section in origin slot `metadata_index`.
fn cube_quad(instance_index: u32, metadata_index: u32) -> CubeQuad {
    let quad = quads[instance_index];
    let geometry = quad.geometry;
    let local_origin = vec3<f32>(
        f32(geometry & 0x1fu),
        f32((geometry >> 5u) & 0x1fu),
        f32((geometry >> 10u) & 0x1fu),
    );
    let chunk_origin = chunk_origins(metadata_index);
    let local_quad_index = instance_index - chunk_origin.stream_bases.x;
    return CubeQuad(
        local_origin,
        (geometry >> 15u) & 0x7u,
        f32(((geometry >> 18u) & 0xfu) + 1u),
        f32(((geometry >> 22u) & 0xfu) + 1u),
        chunk_origin.value,
        chunk_origin.stream_bases.y + local_quad_index,
        quad.material_id,
        positional_material_id(quad.material_id, chunk_origin.value.xyz + vec3<i32>(local_origin)),
    );
}

/// Packed light sample of `corner`: block light in bits 0-3, sky light in bits 4-7, the
/// ambient-occlusion level in bits 8-10 and the emitting-face flag in bit 11. Model samples
/// may add a shade face in bits 12-14 (see `model_shade_normal`).
fn cube_light_sample(lighting_record_index: u32, corner: u32) -> u32 {
    let lighting_word = geometry_streams[lighting_record_index * 2u + corner / 2u];
    return select(lighting_word & 0xffffu, lighting_word >> 16u, (corner & 1u) != 0u);
}

// Per-quad blended tints of one-block faces, baked by `terrain_tint_bake.wesl`: gamma RGB bits
// with 1 in `w`, or zero where the face takes no blend (`chunk/gpu/tint_cache.rs`).
@if(TERRAIN_TINT_CACHE)
@group(0) @binding(TERRAIN_TINT_CACHE_BINDING) var<storage, read> tint_cache: array<vec4<u32>>;

/// Whether a face of `width` x `height` blocks with `material_flags`, whose record yielded
/// `uniform_tint_gamma`, takes the one-block vertex blend instead of a uniform or fragment tint.
fn takes_one_block_blend(uniform_tint_gamma: vec4<f32>, material_flags: u32, width: f32, height: f32) -> bool {
    return uniform_tint_gamma.a == 0.0 && (material_flags & 0x30u) != 0u && width == 1.0 && height == 1.0;
}

/// The vertex blend of a one-block face's block.
fn one_block_blend(material_flags: u32, record: u32, local_origin: vec3<f32>, chunk_origin: vec3<i32>) -> vec3<f32> {
    return blended_biome_tint_gamma(material_flags & 0x30u, material_flags, record, local_origin + vec3(0.5), vec3<f32>(chunk_origin)).rgb;
}

/// The cache entry of packed quad `quad_index` in origin slot `metadata_index`: its one-block
/// blend's bits with 1 in `w`, or zero when the face takes no such blend.
fn tint_cache_entry(quad_index: u32, metadata_index: u32) -> vec4<u32> {
    let cube = cube_quad(quad_index, metadata_index);
    let material = materials(cube.selected_material_id);
    let record = u32(cube.chunk_origin.w);
    let uniform_tint = uniform_biome_tint_gamma(material.flags & 0x30u, material.flags, record);
    if (!takes_one_block_blend(uniform_tint, material.flags, cube.width, cube.height)) { return vec4(0u); }
    return vec4(bitcast<vec3<u32>>(one_block_blend(material.flags, record, cube.local_origin, cube.chunk_origin.xyz)), 1u);
}

/// The one-block blend of packed quad `quad_index`, read from its baked cache entry when there
/// is one, which holds the bits this same code computes. The cached program is selected only
/// while a complete cache is bound, so its misses are always entries still waiting to bake.
fn one_block_tint_gamma(quad_index: u32, material_flags: u32, record: u32, local_origin: vec3<f32>, chunk_origin: vec3<i32>) -> vec3<f32> {
    @if(TERRAIN_TINT_CACHE) {
        if (quad_index < arrayLength(&tint_cache)) {
            let entry = tint_cache[quad_index];
            if (entry.w == 1u) { return bitcast<vec3<f32>>(entry.xyz); }
        }
        // The bake records ahead of every camera pass and reaches all but a
        // streamed backlog in the frame its allocation uploads, so a miss here
        // is transient; compiling the lattice blend into the vertex shader for
        // it costs more than the flash. Draws without a complete cache bind
        // take the uncached program below, which keeps the blend.
        return vec3(1.0);
    }
    return one_block_blend(material_flags, record, local_origin, chunk_origin);
}

/// Builds a cube vertex with the requested seal width; zero retains block-grid corners.
/// vertex_index / 4 selects its origin, and instance_index selects the packed quad.
fn sealed_cube_vertex(vertex_index: u32, instance_index: u32, seal_pixels: f32) -> VertexOutput {
    let cube = cube_quad(instance_index, vertex_index / 4u);
    let local_origin = cube.local_origin;
    let face = cube.face;
    let width = cube.width;
    let height = cube.height;
    let corner = vertex_index & 3u;
    let light_sample = cube_light_sample(cube.lighting_record_index, corner);
    let local_position = quad_corner(face, corner, local_origin, width, height);
    let world_position = vec3<f32>(cube.chunk_origin.xyz) + local_position;
    let camera_offset = section_camera_offset(cube.chunk_origin.xyz, local_position, view.world_position);
    let material = materials(cube.selected_material_id);
    let animation_sample = select_animation_frames_gpu(material);

    var out: VertexOutput;
    out.clip_position = camera_offset_clip(view.clip_from_world, view.world_position, camera_offset);
    @if(ENHANCED_SHADOW)
    out.clip_position = caster_clip(world_position, cube.material_id, 1.0);
    let uv_flags = material_uv_flags(material.flags, cube.chunk_origin.xyz + vec3<i32>(local_origin));
    let corner_position = quad_position(face, local_position - local_origin);
    out.uv = greedy_uv(face, corner_position, width, height, uv_flags);
    out.frame_blend = animation_sample.blend;
    out.quad_shape = pack_quad_shape(face, width, height, uv_flags);
    out.current_texture = animation_sample.current_texture;
    out.material_flags = material.flags;
    @if(!ENHANCED)
    out.masks = material_mask_varyings(material);
    out.local_position = local_position;
    out.biome_record = u32(cube.chunk_origin.w);
    out.next_texture = animation_sample.next_texture;
    out.world_position = world_position;
    let ao = material_ambient_occlusion(light_ao_factor((light_sample >> 8u) & 7u), material.flags);
    let dimming = material_face_shade(face_normal(face), (light_sample & 2048u) != 0u, material.flags);
    @if(ENHANCED)
    out.lighting = light_colour(light_sample) * material_ao_shade(ao * dimming, material.ao_exponent);
    @if(ENHANCED)
    out.sky_light = sky_illumination(light_sample);
    @if(ENHANCED)
    out.ambient_occlusion = ao;
    // Native RenderChunk samples its gamma lightmap after applying vertex AO.
    // Retain separate level and AO interpolants: table lookup occurs in the
    // fragment stage, not before interpolating its nonlinear RGB output.
    @if(!ENHANCED)
    out.native_light_levels = terrain_light_levels(light_sample);
    @if(!ENHANCED)
    out.native_ao_face = material_ao_shade(ao * dimming, material.ao_exponent);
    @if(!ENHANCED)
    out.uniform_tint_gamma = vec4(0.0);
    @if(!ENHANCED && !ENHANCED_SHADOW && !OPAQUE_OVERDRAW)
    out.uniform_tint_gamma = uniform_biome_tint_gamma(material.flags & 0x30u, material.flags, out.biome_record);
    // A one-block face owns a single block's blend, so evaluate it here once rather than per
    // fragment. Mixed records mesh tinted faces one block wide for exactly this.
    @if(!ENHANCED && !ENHANCED_SHADOW && !OPAQUE_OVERDRAW)
    if (takes_one_block_blend(out.uniform_tint_gamma, material.flags, width, height)) {
        out.uniform_tint_gamma = vec4(one_block_tint_gamma(
            instance_index,
            material.flags,
            out.biome_record,
            local_origin,
            cube.chunk_origin.xyz,
        ), 1.0);
    }
    @if(ENHANCED)
    out.surface_class = material_class(cube.material_id);
    @if(ENHANCED)
    out.world_position = waved_position(world_position, out.surface_class, 1.0);
    @if(ENHANCED)
    out.clip_position = camera_offset_clip(
        view.clip_from_world,
        view.world_position,
        camera_offset + (out.world_position - world_position),
    );
    // Grow within the face plane, moving positions and UVs while retaining corner light samples.
    // World-axis motions project through the corresponding clip_from_world columns.
    @if(!ENHANCED_SHADOW)
    let outward = sign(2.0 * corner_position - vec2(width, height));
    @if(!ENHANCED_SHADOW)
    let normal_axis = face / 2u;
    @if(!ENHANCED_SHADOW)
    let du = select(view.clip_from_world[0], view.clip_from_world[2], normal_axis == 0u) * outward.x;
    @if(!ENHANCED_SHADOW)
    let dv = select(view.clip_from_world[1], view.clip_from_world[2], normal_axis == 1u) * outward.y;
    @if(!ENHANCED_SHADOW)
    let steps = seal_steps(out.clip_position, du, dv, seal_pixels);
    @if(!ENHANCED_SHADOW)
    out.clip_position += du * steps.x + dv * steps.y;
    @if(!ENHANCED_SHADOW)
    let moved = outward * steps;
    @if(!ENHANCED_SHADOW)
    let axes = quad_axes(face);
    @if(!ENHANCED_SHADOW)
    let shift = axes[0] * moved.x + axes[1] * moved.y;
    @if(!ENHANCED_SHADOW)
    out.uv = greedy_uv(face, corner_position + moved, width, height, uv_flags);
    @if(!ENHANCED_SHADOW)
    out.local_position += shift;
    @if(!ENHANCED_SHADOW)
    out.world_position += shift;
    return out;
}

fn apply_material_tint(
    sampled: vec4<f32>,
    material_flags: u32,
    biome_record: u32,
    local_position: vec3<f32>,
    normal: vec3<f32>,
    world_origin: vec3<f32>,
) -> vec4<f32> {
    let tint_kind = material_flags & 0x30u;
    if (tint_kind != 0u) {
        let tinted = sampled.rgb * blended_biome_tint(
            tint_kind,
            material_flags,
            biome_record,
            local_position - normal * 0.001,
            world_origin,
        ).rgb;
        if (material_uses_overlay_mask(material_flags)) {
            // Grass-side alpha is an overlay weight, not transparency. Its
            // alpha-zero RGB contains the opaque dirt base.
            return vec4(mix(sampled.rgb, tinted, sampled.a), 1.0);
        }
        return vec4(tinted, 1.0);
    }
    return vec4(sampled.rgb, 1.0);
}

fn sample_texture_ref(
    texture_ref: u32,
    uv: vec2<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
) -> vec4<f32> {
    let page = texture_page(texture_ref);
    let layer = texture_layer(texture_ref);
    @if(ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_0, 0));
        return textureSampleGrad(block_textures_page_0, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_1, 0));
        return textureSampleGrad(block_textures_page_1, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_2, 0));
        return textureSampleGrad(block_textures_page_2, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_3, 0));
        return textureSampleGrad(block_textures_page_3, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_4, 0));
    @if(ENHANCED)
    return textureSampleGrad(block_textures_page_4, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    // Mips and animation frames interpolate the original encoded texture bytes.
    @if(!ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_0, 0));
        return textureSampleGrad(native_leaf_textures_page_0, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(!ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_1, 0));
        return textureSampleGrad(native_leaf_textures_page_1, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(!ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_2, 0));
        return textureSampleGrad(native_leaf_textures_page_2, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(!ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_3, 0));
        return textureSampleGrad(native_leaf_textures_page_3, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    @if(!ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_4, 0));
    @if(!ENHANCED)
    return textureSampleGrad(native_leaf_textures_page_4, block_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
}

fn sample_material_texture_ref(
    texture_ref: u32,
    uv: vec2<f32>,
    uv_dx: vec2<f32>,
    uv_dy: vec2<f32>,
    material_flags: u32,
) -> vec4<f32> {
    @if(!ENHANCED)
    if (material_uses_native_leaf_colour(material_flags)) {
        let layer = texture_layer(texture_ref);
        let page = texture_page(texture_ref);
        if (page == 0u) {
            let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_0, 0));
            return textureSampleGrad(native_leaf_textures_page_0, native_leaf_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
        }
        if (page == 1u) {
            let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_1, 0));
            return textureSampleGrad(native_leaf_textures_page_1, native_leaf_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
        }
        if (page == 2u) {
            let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_2, 0));
            return textureSampleGrad(native_leaf_textures_page_2, native_leaf_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
        }
        if (page == 3u) {
            let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_3, 0));
            return textureSampleGrad(native_leaf_textures_page_3, native_leaf_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
        }
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_4, 0));
        return textureSampleGrad(native_leaf_textures_page_4, native_leaf_sampler, texture_cube_uv(texture_ref, uv), layer, uv_dx * scale, uv_dy * scale);
    }
    return sample_texture_ref(texture_ref, uv, uv_dx, uv_dy);
}

fn distance_fog_amount(world_position: vec3<f32>) -> f32 {
    let distance_to_camera = distance(world_position, view.world_position);
    return clamp(
        (distance_to_camera - atmosphere.fog_color_start.w)
            / max(atmosphere.fog_end_time.x - atmosphere.fog_color_start.w, 0.0001),
        0.0,
        1.0,
    );
}

fn apply_distance_fog(colour: vec3<f32>, world_position: vec3<f32>) -> vec3<f32> {
    return mix(colour, atmosphere.fog_color_start.rgb, distance_fog_amount(world_position));
}

// Current atlas creation/upload uses RGBA8_UNORM,
// and vanilla Metal swapchain uses BGRA8_UNORM.
// Installed 1.26.51.01 RenderChunk Metal applies palette, AO and lightmap,
// then gamma fog, without a transfer function. Preserve Bevy's existing
// sRGB texture/output contract at the renderer boundary, not in its lighting.
fn native_leaf_colour(
    texture_gamma: vec3<f32>,
    tint_gamma: vec3<f32>,
    ao_face: f32,
    lightmap_gamma: vec3<f32>,
    fog_gamma: vec3<f32>,
    fog_amount: f32,
) -> vec3<f32> {
    let lit_gamma = ((texture_gamma * tint_gamma) * ao_face) * lightmap_gamma;
    return tint_to_linear(vec4(mix(lit_gamma, fog_gamma, fog_amount), 1.0)).rgb;
}

// Cinnabar material masks of a face: glow RGB added after lighting, and the weight with which
// the face draws unlit.
struct CubeMasks {
    glow: vec3<f32>,
    unlit: f32,
}

// Callers supply the UV derivatives from uniform control flow, as browsers require.
@if(!ENHANCED)
fn cube_masks(@if(!ENHANCED)
in: VertexOutput, @if(!ENHANCED)
uv_dx: vec2<f32>, @if(!ENHANCED)
uv_dy: vec2<f32>) -> CubeMasks {
    var masks = CubeMasks(vec3(0.0), 0.0);
    let strength = bitcast<f32>(in.masks.z);
    let uv = clamp(in.uv, vec2(0.0), quad_shape_uv_limit(in.quad_shape));
    // Explicit gradients keep these samples valid inside the branches.
    if (in.masks.x != 0u) {
        let glow = sample_material_texture_ref(material_mask_reference(in.masks.x), uv, uv_dx, uv_dy, 0u);
        masks.glow = glow.rgb * glow.a * strength;
    }
    if (in.masks.y != 0u) {
        let emissive = sample_material_texture_ref(material_mask_reference(in.masks.y), uv, uv_dx, uv_dy, 0u);
        masks.unlit = clamp(emissive.a * strength, 0.0, 1.0);
    }
    return masks;
}

// Terrain lighting operates on encoded RGB before the framebuffer conversion.
fn native_cube_colour(
    texture: vec4<f32>, flags: u32, tint_gamma: vec3<f32>,
    ao_face: f32, lightmap_gamma: vec3<f32>, fog_gamma: vec3<f32>, fog_amount: f32,
) -> vec4<f32> {
    return native_masked_cube_colour(texture, flags, tint_gamma, ao_face, lightmap_gamma, fog_gamma, fog_amount, CubeMasks(vec3(0.0), 0.0));
}

// `native_cube_colour` with a face's Cinnabar masks applied.
fn native_masked_cube_colour(
    texture: vec4<f32>, flags: u32, tint_gamma: vec3<f32>,
    ao_face: f32, lightmap_gamma: vec3<f32>, fog_gamma: vec3<f32>, fog_amount: f32,
    masks: CubeMasks,
) -> vec4<f32> {
    let texture_gamma = texture.rgb;
    // Current atlas overlay and installed near-version opaque
    // RenderChunk agree: alpha masks the RGB tint, then output is opaque.
    // Apply this in the same gamma domain as the native terrain product.
    let overlay = material_uses_overlay_mask(flags);
    let masked_tint = select(tint_gamma, mix(vec3(1.0), tint_gamma, texture.a), overlay);
    // Emissive texels skip the face shade and lightmap; glow adds after lighting, before fog.
    let lit_gamma = ((texture_gamma * masked_tint) * mix(ao_face, 1.0, masks.unlit))
        * mix(lightmap_gamma, vec3(1.0), masks.unlit) + masks.glow;
    let colour = tint_to_linear(vec4(mix(lit_gamma, fog_gamma, fog_amount), 1.0)).rgb;
    let alpha = select(texture.a, 1.0, overlay || material_uses_native_leaf_colour(flags));
    return vec4(colour, alpha);
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let uv_dx = dpdx(in.uv);
    let uv_dy = dpdy(in.uv);
    if (!material_face_is_visible(in.material_flags, front)) { discard; }
    var sampled = sample_cube_texture(in, uv_dx, uv_dy);
    @if(!ALPHA_TO_COVERAGE)
    if ((in.material_flags & (1u << 8u)) != 0u && sampled.a < TERRAIN_ALPHA_THRESHOLD) {
        discard;
    }
    @if(ALPHA_TO_COVERAGE)
    var coverage = 1.0;
    @if(ALPHA_TO_COVERAGE)
    if ((in.material_flags & (1u << 8u)) != 0u) {
        // Same face-clamped coordinates as the colour sample, so sealed edges never reach outside the face.
        let uv = clamp(in.uv, vec2(0.0), quad_shape_uv_limit(in.quad_shape));
        let frame_blend = in.frame_blend;
        var cutout = cube_alpha_footprint(in.current_texture, uv, uv_dx, uv_dy, sampled, in.material_flags);
        if (frame_blend > 0.0) {
            cutout = cutout_mix(cutout, cube_alpha_footprint(in.next_texture, uv, uv_dx, uv_dy, sampled, in.material_flags), frame_blend);
        }
        coverage = cutout.coverage;
        if (sampled.a < TERRAIN_ALPHA_THRESHOLD && coverage > 0.0) { sampled = cutout.colour; }
    }
    @if(OPAQUE_OVERDRAW)
    return vec4(1.0);
    @if(!OPAQUE_OVERDRAW)
    let shaded = shade_cube(in, sampled, uv_dx, uv_dy);
    @if(!OPAQUE_OVERDRAW && ALPHA_TO_COVERAGE)
    return vec4(shaded.rgb, coverage);
    @if(!OPAQUE_OVERDRAW && !ALPHA_TO_COVERAGE)
    return shaded;
}

// Coverage shares color addressing and gradients for the source image on the selected page.
@if(ALPHA_TO_COVERAGE)
fn cube_alpha_footprint(@if(ALPHA_TO_COVERAGE)
texture_ref: u32, @if(ALPHA_TO_COVERAGE)
uv: vec2<f32>, @if(ALPHA_TO_COVERAGE)
dx: vec2<f32>, @if(ALPHA_TO_COVERAGE)
dy: vec2<f32>, @if(ALPHA_TO_COVERAGE)
sampled: vec4<f32>, @if(ALPHA_TO_COVERAGE)
flags: u32) -> CutoutSample {
    // World leaves use alpha as a cutoff, then cover every surviving sample.
    // Fractional mip alpha must not turn a dense canopy into partial MSAA coverage.
    @if(!ENHANCED)
    if (material_uses_native_leaf_colour(flags)) {
        return CutoutSample(select(0.0, 1.0, sampled.a >= TERRAIN_ALPHA_THRESHOLD), sampled);
    }
    let layer = texture_layer(texture_ref);
    let coordinate = texture_cube_uv(texture_ref, uv);
    let page = texture_page(texture_ref);
    @if(ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_0, 0));
        return cutout_alpha_array(block_textures_page_0, coordinate, layer, dx * scale, dy * scale, sampled, true, TERRAIN_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_1, 0));
        return cutout_alpha_array(block_textures_page_1, coordinate, layer, dx * scale, dy * scale, sampled, true, TERRAIN_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_2, 0));
        return cutout_alpha_array(block_textures_page_2, coordinate, layer, dx * scale, dy * scale, sampled, true, TERRAIN_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_3, 0));
        return cutout_alpha_array(block_textures_page_3, coordinate, layer, dx * scale, dy * scale, sampled, true, TERRAIN_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_4, 0));
    @if(ENHANCED)
    return cutout_alpha_array(block_textures_page_4, coordinate, layer, dx * scale, dy * scale, sampled, true, TERRAIN_ALPHA_THRESHOLD);
    @if(!ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_0, 0));
        return cutout_alpha_array(native_leaf_textures_page_0, coordinate, layer, dx * scale, dy * scale, sampled, !material_uses_native_leaf_colour(flags), TERRAIN_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_1, 0));
        return cutout_alpha_array(native_leaf_textures_page_1, coordinate, layer, dx * scale, dy * scale, sampled, !material_uses_native_leaf_colour(flags), TERRAIN_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_2, 0));
        return cutout_alpha_array(native_leaf_textures_page_2, coordinate, layer, dx * scale, dy * scale, sampled, !material_uses_native_leaf_colour(flags), TERRAIN_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_3, 0));
        return cutout_alpha_array(native_leaf_textures_page_3, coordinate, layer, dx * scale, dy * scale, sampled, !material_uses_native_leaf_colour(flags), TERRAIN_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(native_leaf_textures_page_4, 0));
    @if(!ENHANCED)
    return cutout_alpha_array(native_leaf_textures_page_4, coordinate, layer, dx * scale, dy * scale, sampled, !material_uses_native_leaf_colour(flags), TERRAIN_ALPHA_THRESHOLD);
}

// Single-sided opaque runs: back-face culling and the mesher's material partition
// stand in for both discards, keeping early depth and hidden-surface removal.
@fragment
fn fragment_solid(in: VertexOutput) -> @location(0) vec4<f32> {
    @if(OPAQUE_OVERDRAW)
    return vec4(1.0);
    @if(!OPAQUE_OVERDRAW)
    let uv_dx = dpdx(in.uv);
    @if(!OPAQUE_OVERDRAW)
    let uv_dy = dpdy(in.uv);
    @if(!OPAQUE_OVERDRAW)
    return shade_cube(in, sample_cube_texture(in, uv_dx, uv_dy), uv_dx, uv_dy);
}

// Sealed quad edges extend past the face, so their pixels clamp to its edge texels.
fn sample_cube_texture(in: VertexOutput, uv_dx: vec2<f32>, uv_dy: vec2<f32>) -> vec4<f32> {
    let uv = clamp(in.uv, vec2(0.0), quad_shape_uv_limit(in.quad_shape));
    let frame_blend = in.frame_blend;
    let current_sample = sample_material_texture_ref(in.current_texture, uv, uv_dx, uv_dy, in.material_flags);
    var sampled = current_sample;
    if (frame_blend > 0.0) {
        let next_sample = sample_material_texture_ref(in.next_texture, uv, uv_dx, uv_dy, in.material_flags);
        sampled = mix(current_sample, next_sample, frame_blend);
    }
    return sampled;
}

// Mixed records mesh one-block faces the vertex blend owns, so fragments skip the lattice.
@if(!ENHANCED)
fn ordinary_cube_tint_gamma(@if(!ENHANCED)
in: VertexOutput) -> vec3<f32> {
    if (in.uniform_tint_gamma.a != 0.0) { return in.uniform_tint_gamma.rgb; }
    var tint_gamma = vec3(1.0);
    let tint_kind = in.material_flags & 0x30u;
    if (tint_kind != 0u) {
        tint_gamma = positional_uniform_tint_gamma(
            tint_kind,
            in.material_flags,
            in.biome_record,
            in.local_position - quad_shape_normal(in.quad_shape) * 0.001,
            in.world_position - in.local_position,
        ).rgb;
    }
    return tint_gamma;
}

// `uv_dx` and `uv_dy` come from the fragment entry, before any discard.
fn shade_cube(in: VertexOutput, sampled: vec4<f32>, uv_dx: vec2<f32>, uv_dy: vec2<f32>) -> vec4<f32> {
    @if(ENHANCED)
    let colour = apply_material_tint(
        sampled,
        in.material_flags,
        in.biome_record,
        in.local_position,
        quad_shape_normal(in.quad_shape),
        in.world_position - in.local_position,
    );
    @if(ENHANCED)
    let shaded = shade_surface(
        colour.rgb,
        quad_shape_normal(in.quad_shape),
        in.world_position,
        in.clip_position.xy,
        in.lighting,
        in.sky_light,
        in.ambient_occlusion,
        in.surface_class,
    );
    @if(ENHANCED)
    return vec4(apply_distance_fog(shaded, in.world_position), colour.a);
    @if(!ENHANCED)
    let tint_gamma = ordinary_cube_tint_gamma(in);
    @if(!ENHANCED)
    let masks = cube_masks(in, uv_dx, uv_dy);
    @if(!ENHANCED)
    let native_colour = native_masked_cube_colour(
        sampled,
        in.material_flags,
        tint_gamma,
        in.native_ao_face,
        point_lit_terrain_light_colour(in.native_light_levels, in.world_position),
        atmosphere.fog_gamma.rgb,
        distance_fog_amount(in.world_position),
        masks,
    );
    @if(!ENHANCED)
    return native_colour;
}

// Alpha-tested terrain depth; opaque texels cast independently of baked light.
@if(ENHANCED_SHADOW)
@fragment
fn fragment_shadow(@if(ENHANCED_SHADOW)
in: VertexOutput, @if(ENHANCED_SHADOW)
@builtin(front_facing) front: bool) {
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    if (!material_face_is_visible(in.material_flags, front)) { discard; }
    var sampled = sample_material_texture_ref(in.current_texture, in.uv, dx, dy, in.material_flags);
    if (in.frame_blend > 0.0) {
        sampled = mix(sampled, sample_material_texture_ref(in.next_texture, in.uv, dx, dy, in.material_flags), in.frame_blend);
    }
    if ((in.material_flags & (1u << 8u)) != 0u && sampled.a < TERRAIN_ALPHA_THRESHOLD) { discard; }
}

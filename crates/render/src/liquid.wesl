import render::chunk_bindings::{
    view, chunk_origins, block_sampler, terrain_gamma_page_0, terrain_gamma_page_1,
    terrain_gamma_page_2, terrain_gamma_page_3, terrain_gamma_page_4,
    animations, animation_frames, clock,
    geometry_streams, atmosphere, transparent_refs,
    LIQUID_FACE_INSET, LIQUID_TOP_INSET_BIT, LIQUID_DEPTH_WRITE_BIT, LIQUID_TWO_SIDED_BIT,
    TRANSPARENT_WATER_RECORD_FLAG,
};
import render::material::{MaterialGpu, materials, positional_material_id, texture_layer, texture_page, terrain_texture_address};
import render::world_projection::{section_camera_offset, camera_offset_clip};
@if(!DEPTH_WRITING_LIQUID)
import render::biome_tint::blended_biome_tint;
import render::lighting::{face_shade, point_lit_terrain_light_colour, tint_to_gamma, tint_to_linear, terrain_light_levels};

struct FrameSample { current: u32, next: u32, blend: f32 }

// Each component packs four corner bits per face, starting at the least significant bit.
// This avoids runtime indexing of constant arrays in the GLES liquid program.
const LIQUID_FACE_XZ: vec2<u32> = vec2(0xc36cf0u, 0xf0c63cu);
const LIQUID_BASE_UV: vec2<u32> = vec2(0xcc6cccu, 0x00c600u);
// Native angle and UVs, expressed in our NW/NE/SE/SW order.
const FLOW_ANGLE_DIRECTION: f32 = -1.0;
const FLOW_ANGLE_OFFSET: f32 = 1.5707963267948966;
const SIDE_HEIGHT_BIAS: f32 = 1.0;
const SIDE_HEIGHT_SCALE: f32 = -1.0;
const FLOW_FACE: u32 = 3u;
const SIDE_FACE_MASK: u32 = 51u;
const LIQUID_MATERIAL_MASK: u32 = ~(LIQUID_DEPTH_WRITE_BIT | LIQUID_TOP_INSET_BIT | LIQUID_TWO_SIDED_BIT);
// Transparent vertices from this index on belong to a section's water sheet, in the order
// `chunk/water_sheet.rs` indexes them; ordinary faces only name corners 0 to 3.
const SHEET_FIRST_VERTEX: u32 = 4u;
const SHEET_SIDE: u32 = 16u;

struct VertexOutput {
    @builtin(position) @invariant clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    // Current and next animation frames share one flat slot.
    @location(1) @interpolate(flat) textures: vec2<u32>,
    @location(3) @interpolate(flat) frame_blend: f32,
    @if(!DEPTH_WRITING_LIQUID)
    @location(4) @interpolate(flat) face_tint: vec3<f32>,
    // Faded by distance already, except on a sheet, whose fragments fade it themselves.
    @if(!DEPTH_WRITING_LIQUID)
    @location(5) water_alpha: f32,
    @if(!DEPTH_WRITING_LIQUID)
    @location(6) @interpolate(flat) sheet: u32,
    @location(8) @interpolate(flat) depth_write_route: u32,
    @location(9) world_position: vec3<f32>,
    @location(12) native_light_levels: vec2<f32>,
    @location(13) @interpolate(flat) native_face_shade: f32,
    @location(2) @interpolate(flat) two_sided: u32,
}

fn animation_sample(material: MaterialGpu) -> FrameSample {
    if (material.animation == 0xffffffffu) {
        return FrameSample(material.texture, material.texture, 0.0);
    }
    let animation = animations(material.animation);
    let current_index = (clock.tick / animation.ticks_per_frame) % animation.frame_count;
    let current = animation_frames(animation.frame_start + current_index);
    if ((animation.flags & 1u) == 0u || animation.frame_count == 1u) {
        return FrameSample(current, current, 0.0);
    }
    let next_index = (current_index + 1u) % animation.frame_count;
    let next = animation_frames(animation.frame_start + next_index);
    let blend = (
        f32(clock.tick % animation.ticks_per_frame) +
        clamp(clock.partial_tick, 0.0, 0.99999994)
    ) / f32(animation.ticks_per_frame);
    return FrameSample(current, next, blend);
}

fn signed_i8(word: u32, shift: u32) -> i32 {
    return bitcast<i32>((word >> shift) << 24u) >> 24u;
}

/// Decodes a pair of binary coordinates in packed face and corner order.
fn liquid_corner_bits(coordinates: vec2<u32>, face: u32, corner: u32) -> vec2<f32> {
    return vec2<f32>((coordinates >> vec2(face * 4u + corner)) & vec2(1u));
}

// Task 12 winding: top NW/NE/SE/SW; bottom NW/SW/SE/NE;
// -X bottom-N/top-N/top-S/bottom-S; +X bottom-S/top-S/top-N/bottom-N;
// -Z bottom-E/top-E/top-W/bottom-W; +Z bottom-W/top-W/top-E/bottom-E.
fn liquid_corner(geometry: u32, height_word: u32, corner: u32, packed_material: u32) -> vec3<f32> {
    let face = (geometry >> 12u) & 7u;
    let origin = vec3<f32>(
        f32(geometry & 15u),
        f32((geometry >> 4u) & 15u),
        f32((geometry >> 8u) & 15u),
    );
    var height = f32((height_word >> (corner * 8u)) & 255u) / 255.0;
    var xz = liquid_corner_bits(LIQUID_FACE_XZ, face, corner);
    // Vanilla lowers exposed tops in-place; side upper vertices reuse them.
    // Covered tops retain their heights. The ordinary bottom face is untouched.
    if ((packed_material & LIQUID_TOP_INSET_BIT) != 0u && face != 2u && (face == 3u || corner == 1u || corner == 2u)) {
        height -= LIQUID_FACE_INSET;
    }
    if (face == 0u) { xz.x += LIQUID_FACE_INSET; }
    if (face == 1u) { xz.x -= LIQUID_FACE_INSET; }
    if (face == 4u) { xz.y += LIQUID_FACE_INSET; }
    if (face == 5u) { xz.y -= LIQUID_FACE_INSET; }
    return origin + vec3(xz.x, height, xz.y);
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

/// Texture coordinates of a liquid corner. Flipbook tiles already hold what a block shows (the
/// pack compiler crops replicated frames), so axis-aligned faces span the whole tile. A rotated
/// flow shrinks just enough to keep its corners inside the tile.
fn liquid_uv(
    face: u32,
    corner: u32,
    height: f32,
    flow_x: i32,
    flow_z: i32,
) -> vec2<f32> {
    var uv = liquid_corner_bits(LIQUID_BASE_UV, face, corner);
    if (((SIDE_FACE_MASK >> face) & 1u) != 0u) {
        uv.y = SIDE_HEIGHT_BIAS + SIDE_HEIGHT_SCALE * height;
    }
    if (face == FLOW_FACE) {
        if (flow_x != 0 || flow_z != 0) {
            let radians = FLOW_ANGLE_DIRECTION * atan2(f32(flow_z), f32(flow_x)) + FLOW_ANGLE_OFFSET;
            let cosine = cos(radians);
            let sine = sin(radians);
            let centered = (uv - vec2(0.5)) / (abs(cosine) + abs(sine));
            uv = vec2(
                centered.x * cosine - centered.y * sine,
                centered.x * sine + centered.y * cosine,
            ) + vec2(0.5);
        }
    }
    // Native falling states animate their flipbook, not a second timed UV scroll.
    return uv;
}

// Ordinary RenderChunk Transparent vertex shader (installed near-version Metal).
// Its distance parameter is native camera fade distance, not the fog end.
fn liquid_vertex_alpha(alpha: f32, camera_distance: f32, fade_distance: f32) -> f32 {
    if (fade_distance <= 0.0) { return alpha; }
    if (alpha < 0.95) {
        return mix(alpha, 1.0, clamp(camera_distance / max(fade_distance, 0.0001), 0.0, 1.0));
    }
    return alpha;
}

/// Section-local `xz` of a water sheet vertex: one per block edge around the section, clockwise
/// from its north-west corner, then the four vertices one block inside the corners. Whole numbers
/// keep the border bit-identical to the corners of ordinary faces.
@if(!DEPTH_WRITING_LIQUID)
fn sheet_position(vertex: u32) -> vec2<f32> {
    let inner = vertex >= 4u * SHEET_SIDE;
    let side = select(vertex / SHEET_SIDE, vertex - 4u * SHEET_SIDE, inner);
    let start = liquid_corner_bits(LIQUID_FACE_XZ, FLOW_FACE, side);
    if (inner) {
        return start * f32(SHEET_SIDE - 2u) + vec2(1.0);
    }
    let end = liquid_corner_bits(LIQUID_FACE_XZ, FLOW_FACE, (side + 1u) & 3u);
    return start * f32(SHEET_SIDE) + (end - start) * f32(vertex % SHEET_SIDE);
}

/// The liquid record a transparent water instance draws: the record itself when the draw carries
/// `TRANSPARENT_WATER_RECORD_FLAG`, else the record its sorted ref slot names. Both routes draw at
/// base vertex zero, since some drivers misreport the builtin vertex index under other base
/// vertices. Transparent liquid draws through `transparent_terrain.wesl`, which calls this with
/// the instance index stripped of `TRANSPARENT_WATER_DRAW_FLAG`.
fn liquid_record(instance_index: u32) -> u32 {
    if ((instance_index & TRANSPARENT_WATER_RECORD_FLAG) != 0u) {
        return instance_index & ~TRANSPARENT_WATER_RECORD_FLAG;
    }
    return transparent_refs(instance_index).liquid_record_index;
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
    return depth_vertex(unit.z * 4u + vertex_index % 4u, unit.x + quad);
}

// Fetches the vertex index and first instance from vertex buffer 0, as `chunk.wesl` describes.
@vertex
fn vertex_depth(
    @location(0) offsets: vec2<u32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    return depth_vertex(offsets.x, offsets.y + instance_index);
}

fn depth_vertex(vertex_index: u32, instance_index: u32) -> VertexOutput {
    // The base vertex offsets this index by the metadata slot, so only its corner is meaningful.
    return vertex_for_record(instance_index, vertex_index & 3u);
}

/// One corner of a liquid record, decoded as every liquid program reads it.
struct LiquidCorner {
    face: u32,
    /// Corner position relative to the section origin.
    local_position: vec3<f32>,
    /// The liquid block, relative to the section origin.
    block_coordinate: vec3<u32>,
    /// Texture coordinates in the material's texture, before its page scale.
    uv: vec2<f32>,
    /// Section origin in blocks, and the section's biome record in `w`.
    chunk_origin: vec4<i32>,
    /// Packed light sample, laid out as `cube_light_sample` describes in `chunk.wesl`.
    light_sample: u32,
    packed_material: u32,
    /// The record's material after positional variation at its block.
    selected_material_id: u32,
}

/// Decodes corner `corner` of liquid record `record_index`. The record names its own origin
/// slot, and its lighting record sits at the same offset from the origin's liquid lighting base
/// as the record does from its liquid base.
fn liquid_record_corner(record_index: u32, corner: u32) -> LiquidCorner {
    let liquid_word = record_index * 4u;
    let geometry = geometry_streams[liquid_word];
    let height_word = geometry_streams[liquid_word + 1u];
    let packed_material = geometry_streams[liquid_word + 2u];
    let chunk_origin = chunk_origins(geometry_streams[liquid_word + 3u]);
    let lighting_record_index = chunk_origin.stream_bases.w + record_index - chunk_origin.stream_bases.z;
    let lighting_word = geometry_streams[lighting_record_index * 2u + corner / 2u];
    let light_sample = select(
        lighting_word & 0xffffu,
        lighting_word >> 16u,
        (corner & 1u) != 0u,
    );
    let face = (geometry >> 12u) & 7u;
    let local_position = liquid_corner(geometry, height_word, corner, packed_material);
    let block_coordinate = vec3<u32>(
        geometry & 15u,
        (geometry >> 4u) & 15u,
        (geometry >> 8u) & 15u,
    );
    let uv = liquid_uv(
        face,
        corner,
        local_position.y - f32(block_coordinate.y),
        signed_i8(geometry, 16u),
        signed_i8(geometry, 24u),
    );
    let selected_material_id = positional_material_id(packed_material & LIQUID_MATERIAL_MASK, chunk_origin.value.xyz + vec3<i32>(block_coordinate));
    return LiquidCorner(face, local_position, block_coordinate, uv, chunk_origin.value, light_sample, packed_material, selected_material_id);
}

/// Projects corner `vertex_index` of liquid record `record_index`. Transparent indices past the
/// corners project the water sheet that stands for every record of the section instead.
fn vertex_for_record(record_index: u32, vertex_index: u32) -> VertexOutput {
    var decoded = liquid_record_corner(record_index, vertex_index & 3u);
    @if(!DEPTH_WRITING_LIQUID)
    let sheet = vertex_index >= SHEET_FIRST_VERTEX;
    @if(!DEPTH_WRITING_LIQUID) {
        if (sheet) {
            // A still top's UV is its block position, so the texture repeats once per block.
            decoded.uv = sheet_position(vertex_index - SHEET_FIRST_VERTEX);
            decoded.local_position = vec3(decoded.uv.x, decoded.local_position.y, decoded.uv.y);
        }
    }
    let light_sample = decoded.light_sample;
    let packed_material = decoded.packed_material;
    let face = decoded.face;
    let local_position = decoded.local_position;
    let world_position = vec3<f32>(decoded.chunk_origin.xyz) + local_position;
    let camera_offset = section_camera_offset(decoded.chunk_origin.xyz, local_position, view.world_position);
    let material = materials(decoded.selected_material_id);
    let frame = animation_sample(material);

    var out: VertexOutput;
    out.clip_position = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], camera_offset);
    out.uv = decoded.uv;
    out.textures.x = frame.current;
    out.textures.y = frame.next;
    out.frame_blend = frame.blend;
    out.native_light_levels = terrain_light_levels(light_sample);
    out.native_face_shade = face_shade(face_normal(face), (light_sample & 2048u) != 0u);
    // Depth-writing liquids use white tint, full opacity and fragment lighting.
    @if(!DEPTH_WRITING_LIQUID) {
        let tint = blended_biome_tint(
            0x30u,
            0u,
            u32(decoded.chunk_origin.w),
            vec3<f32>(decoded.block_coordinate),
            vec3<f32>(decoded.chunk_origin.xyz),
        );
        out.face_tint = liquid_face_tint(tint.rgb, out.native_face_shade);
        out.water_alpha = tint.a;
        if (!sheet) {
            out.water_alpha = liquid_vertex_alpha(tint.a, distance(world_position, view.world_position), atmosphere.liquid_distance.x);
        }
        out.sheet = u32(sheet);
    }
    out.depth_write_route = packed_material >> 31u;
    out.two_sided = u32((packed_material & LIQUID_TWO_SIDED_BIT) != 0u);
    out.world_position = world_position;
    return out;
}

/// Samples a liquid texture; `tiled` repeats it once per whole UV unit.
fn sample_texture_ref(texture_ref: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, tiled: bool) -> vec4<f32> {
    let layer = texture_layer(texture_ref);
    let page = texture_page(texture_ref);
    if (page == 0u) {
        let address = terrain_texture_address(terrain_gamma_page_0, texture_ref, uv, dx, dy, tiled);
        return textureSampleGrad(terrain_gamma_page_0, block_sampler, address.uv, layer, address.dx, address.dy);
    }
    if (page == 1u) {
        let address = terrain_texture_address(terrain_gamma_page_1, texture_ref, uv, dx, dy, tiled);
        return textureSampleGrad(terrain_gamma_page_1, block_sampler, address.uv, layer, address.dx, address.dy);
    }
    if (page == 2u) {
        let address = terrain_texture_address(terrain_gamma_page_2, texture_ref, uv, dx, dy, tiled);
        return textureSampleGrad(terrain_gamma_page_2, block_sampler, address.uv, layer, address.dx, address.dy);
    }
    if (page == 3u) {
        let address = terrain_texture_address(terrain_gamma_page_3, texture_ref, uv, dx, dy, tiled);
        return textureSampleGrad(terrain_gamma_page_3, block_sampler, address.uv, layer, address.dx, address.dy);
    }
    let address = terrain_texture_address(terrain_gamma_page_4, texture_ref, uv, dx, dy, tiled);
    return textureSampleGrad(terrain_gamma_page_4, block_sampler, address.uv, layer, address.dx, address.dy);
}

// Native liquid vertex colours are byte-quantized tint * face shade, without AO.
fn liquid_face_tint(tint_linear: vec3<f32>, shade: f32) -> vec3<f32> {
    let tint_gamma = tint_to_gamma(vec4(tint_linear, 1.0)).rgb;
    return floor(clamp(tint_gamma * shade, vec3(0.0), vec3(1.0)) * 255.0 + vec3(0.0001)) / 255.0;
}

// Ordinary RenderChunk composes texture, tint, lightmap and fog in gamma, then
// Native ordinary terrain blends these gamma values into an UNORM framebuffer.
fn native_liquid_colour(sampled_gamma: vec3<f32>, face_tint: vec3<f32>, in: VertexOutput) -> vec3<f32> {
    let base_gamma = sampled_gamma * face_tint * point_lit_terrain_light_colour(in.native_light_levels, in.world_position);
    let distance_to_camera = distance(in.world_position, view.world_position);
    let fog = clamp((distance_to_camera - atmosphere.fog_color_start.w) / max(atmosphere.fog_end_time.x - atmosphere.fog_color_start.w, 0.0001), 0.0, 1.0);
    return mix(base_gamma, atmosphere.fog_gamma.rgb, fog);
}

@if(!DEPTH_WRITING_LIQUID)
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    return shade_liquid(in, front_facing, dpdx(in.uv), dpdy(in.uv));
}

// Ordinary transparent liquid colour; `front_facing` follows the packed clockwise winding and
// `dx`/`dy` are the UV derivatives, taken by the caller in uniform control flow.
@if(!DEPTH_WRITING_LIQUID)
fn shade_liquid(in: VertexOutput, front_facing: bool, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    if (in.depth_write_route != 0u) { discard; }
    // Vanilla duplicates only faces marked by the liquid tessellator.
    // In particular, the bottom never has a reverse face at the ice surface.
    if (!front_facing && in.two_sided == 0u) { discard; }
    let sheet = in.sheet != 0u;
    let current_sample = sample_texture_ref(in.textures.x, in.uv, dx, dy, sheet);
    var sampled = current_sample;
    if (in.frame_blend > 0.0) {
        let next_sample = sample_texture_ref(in.textures.y, in.uv, dx, dy, sheet);
        sampled = mix(current_sample, next_sample, in.frame_blend);
    }
    var alpha = in.water_alpha;
    if (sheet) {
        // Distance bends too much between a sheet's far-apart vertices to interpolate the fade.
        alpha = liquid_vertex_alpha(alpha, distance(in.world_position, view.world_position), atmosphere.liquid_distance.x);
    }
    // The background is fogged by the same transfer, so preserving source
    // alpha composes to one fog application instead of double-counting it.
    @if(NATIVE_GAMMA_BLEND)
    return vec4(native_liquid_colour(sampled.rgb, in.face_tint, in), sampled.a * alpha);
    @if(!NATIVE_GAMMA_BLEND)
    return tint_to_linear(vec4(native_liquid_colour(sampled.rgb, in.face_tint, in), sampled.a * alpha));
}

@fragment
fn fragment_depth(in: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    // Derivatives come first: after a non-uniform discard, browsers reject them.
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    if (in.depth_write_route == 0u) { discard; }
    if (!front_facing && in.two_sided == 0u) { discard; }
    let current_sample = sample_texture_ref(in.textures.x, in.uv, dx, dy, false);
    var sampled = current_sample;
    if (in.frame_blend > 0.0) {
        let next_sample = sample_texture_ref(in.textures.y, in.uv, dx, dy, false);
        sampled = mix(current_sample, next_sample, in.frame_blend);
    }
    let face_tint = liquid_face_tint(vec3(1.0), in.native_face_shade);
    return tint_to_linear(vec4(native_liquid_colour(sampled.rgb, face_tint, in), 1.0));
}

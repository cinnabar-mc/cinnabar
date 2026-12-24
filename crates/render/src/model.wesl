import render::chunk_bindings::{
    view, chunk_origins, block_textures_page_0, block_textures_page_1, block_textures_page_2,
    block_textures_page_3, block_textures_page_4, block_sampler, terrain_gamma_page_0,
    terrain_gamma_page_1, terrain_gamma_page_2, terrain_gamma_page_3, terrain_gamma_page_4,
    model_sampler, animations, animation_frames,
    clock, model_templates, model_templates_length, geometry_streams, atmosphere,
};
import render::material::{MaterialGpu, materials, positional_material_id, texture_layer, texture_page, material_uv_flags, texture_model_uv, texture_gradient_scale, material_ao_shade, material_uses_overlay_mask, material_mask_varyings, material_mask_reference};
@if(ENHANCED_SHADOW)
import render::enhanced::caster::caster_clip;
import render::world_projection::{section_camera_offset, camera_offset_clip};
import render::biome_tint::{blended_biome_tint, blended_biome_tint_gamma};
import render::lighting::{light_ao_factor, light_colour, material_ambient_occlusion, material_face_shade, point_lit_terrain_light_colour, tint_to_linear, terrain_light_levels};
@if(ALPHA_TO_COVERAGE)
import render::lighting::{CutoutSample, cutout_alpha_array, cutout_mix};
@if(ENHANCED)
import render::enhanced::view::{sky_illumination, material_class, shade_surface, waved_position};

const MODEL_ALPHA_THRESHOLD: f32 = 0.5;

// BAMBOO_CONSTANTS

struct VertexOutput {
    @builtin(position) @invariant clip_position: vec4<f32>,
    // Partially covered MSAA pixels must sample inside the authored quad.
    @location(0) @interpolate(perspective, centroid) uv: vec2<f32>,
    // Current and next animation frames share one flat slot.
    @location(1) @interpolate(flat) textures: vec2<u32>,
    @location(2) normal: vec3<f32>,
    @location(3) @interpolate(flat) material_flags: u32,
    @location(4) @interpolate(flat) local_position: vec3<f32>,
    @location(5) @interpolate(flat) biome_record: u32,
    @location(7) @interpolate(flat) frame_blend: f32,
    // x: visibility and sidedness flags; y: the exact f32 bits of the Cinnabar mask strength;
    // zw: inverted Cinnabar glow and emissive mask references (zero names none).
    @location(8) @interpolate(flat) visibility: vec4<u32>,
    @location(9) lighting: vec3<f32>,
    @if(ENHANCED)
    @location(11) sky_light: f32,
    @if(ENHANCED)
    @location(6) ambient_occlusion: f32,
    @if(!ENHANCED)
    @location(11) native_light_levels: vec2<f32>,
    @if(!ENHANCED)
    @location(6) native_ao_face: f32,
    @location(10) @interpolate(flat) world_origin: vec3<f32>,
    @location(12) world_position: vec3<f32>,
    @if(ENHANCED)
    @location(13) @interpolate(flat) surface_class: u32,
    @if(!ENHANCED)
    @location(13) @interpolate(flat) tint_gamma: vec3<f32>,
}

struct FrameSample { current: u32, next: u32, blend: f32 }
// Visibility also carries the admitted tile policy without another interpolator.
const MODEL_VISIBLE: u32 = 1u;
const MODEL_BOUNDED_TILE: u32 = 2u;
// Every UV stays inside one tile, so cutout coverage must not borrow texels across its edges.
const MODEL_UNIT_TILE: u32 = 4u;
// Back faces draw too.
const MODEL_TWO_SIDED: u32 = 8u;

/// The flat visibility varying: `flags` in x and a material's mask varyings
/// (`material_mask_varyings`) in yzw, keeping the strength's full f32 bits as cube faces do.
fn model_visibility(flags: u32, masks: vec3<u32>) -> vec4<u32> {
    return vec4(flags, masks.z, masks.x, masks.y);
}

/// The Cinnabar mask strength `model_visibility` carries.
fn model_mask_strength(visibility: vec4<u32>) -> f32 {
    return bitcast<f32>(visibility.y);
}

fn invisible_vertex() -> VertexOutput {
    var invisible: VertexOutput;
    invisible.clip_position = vec4(2.0, 2.0, 2.0, 1.0);
    invisible.uv = vec2(0.0);
    invisible.textures.x = 0u;
    invisible.normal = vec3(0.0);
    invisible.material_flags = 0u;
    invisible.local_position = vec3(0.0);
    invisible.biome_record = 0u;
    invisible.textures.y = 0u;
    invisible.frame_blend = 0.0;
    invisible.visibility.x = 0u;
    invisible.lighting = vec3(0.0);
    @if(ENHANCED)
    invisible.sky_light = 0.0;
    @if(ENHANCED)
    invisible.ambient_occlusion = 0.0;
    @if(ENHANCED)
    invisible.surface_class = 0u;
    @if(!ENHANCED)
    invisible.native_light_levels = vec2(0.0);
    @if(!ENHANCED)
    invisible.native_ao_face = 0.0;
    @if(!ENHANCED)
    invisible.tint_gamma = vec3(1.0);
    invisible.visibility.y = 0u;
    invisible.world_origin = vec3(0.0);
    invisible.world_position = vec3(0.0);
    return invisible;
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
    let partial = (f32(clock.tick % animation.ticks_per_frame) + clamp(clock.partial_tick, 0.0, 0.99999994)) /
        f32(animation.ticks_per_frame);
    return FrameSample(current, animation_frames(animation.frame_start + next_index), partial);
}

fn signed_i16(word: u32, high: bool) -> i32 {
    if (high) { return bitcast<i32>(word) >> 16u; }
    return bitcast<i32>(word << 16u) >> 16u;
}

fn packed_i16(words: u32, component: u32) -> i32 {
    let word = model_templates(words + component / 2u);
    return signed_i16(word, (component & 1u) != 0u);
}

fn packed_u16(words: u32, component: u32) -> u32 {
    let word = model_templates(words + component / 2u);
    return select(word & 0xffffu, word >> 16u, (component & 1u) != 0u);
}

fn rotate_cross(position: vec3<f32>, transform: u32) -> vec3<f32> {
    let centered = position - vec3(0.5, 0.0, 0.5);
    var rotated = centered;
    switch transform & 3u {
        case 1u: { rotated = vec3(-centered.z, centered.y, centered.x); }
        case 2u: { rotated = vec3(-centered.x, centered.y, -centered.z); }
        case 3u: { rotated = vec3(centered.z, centered.y, -centered.x); }
        default: {}
    }
    return rotated + vec3(0.5, 0.0, 0.5);
}

/// Turns a template-space position by a model turn: its quarter turns about x (bits 2-3), each
/// taking +y to +z about the block centre, then its quarter turns about y (bits 0-1) as
/// `rotate_cross` makes them. Overlays turn to their face this way.
fn rotate_model_turn(position: vec3<f32>, turn: u32) -> vec3<f32> {
    var turned = position;
    for (var x_turn = 0u; x_turn < ((turn >> 2u) & 3u); x_turn += 1u) {
        turned = vec3(turned.x, 1.0 - turned.z, turned.y);
    }
    return rotate_cross(turned, turn);
}

// Current lily-pad tessellator: unsigned wrapping position hash.
fn lily_pad_rotation(position: vec3<i32>) -> u32 {
    let h = (bitcast<u32>(position.z) * 0x6ebfff5u) ^
        (bitcast<u32>(position.x) * 0x2fc20fu) ^ bitcast<u32>(position.y);
    return (((h * 0x285b825u + 11u) * h) >> 16u) & 3u;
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
    return model_vertex(unit.z * 4u + vertex_index % 4u, unit.x + quad);
}

// Fetches the vertex index and first instance from vertex buffer 0, as `chunk.wesl` describes.
@vertex
fn vertex(
    @location(0) offsets: vec2<u32>,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    return model_vertex(offsets.x, offsets.y + instance_index);
}

/// One quad of a placed model, decoded as every model program reads it. Its flags are 0 or 1
/// in `u32`s: older Mali compilers fault on bool struct members merged across returns.
struct ModelQuad {
    /// Zero when the draw ref, model ref, template or lighting record is out of range, or
    /// the quad is hidden by its ref's visibility mask; no other field is meaningful then.
    valid: u32,
    template_quad_base: u32,
    quad_index: u32,
    surface_patch: u32,
    packed_transform: u32,
    lighting_base_index: u32,
    /// Placed block corner, relative to the section origin.
    block_position: vec3<f32>,
    /// Quarter turns about the block's vertical centre line, after bamboo and lily-pad rules.
    rotation: u32,
    is_lily_pad: u32,
    is_bamboo: u32,
    /// Bamboo's packed placement offset, added to template corners before `rotation`.
    template_offset: vec3<f32>,
    /// Bamboo leaf plane inset, added after `template_offset` and before `rotation`.
    leaf_inset: vec3<f32>,
    /// Random placement offset, added after `rotation`.
    placement_offset: vec3<f32>,
    material_id: u32,
    quad_flags: u32,
    /// `material_id` after positional variation at the placed block.
    selected_material_id: u32,
    /// Section origin in blocks, and the section's biome record in `w`.
    chunk_origin: vec4<i32>,
}

fn invalid_model_quad() -> ModelQuad {
    var quad: ModelQuad;
    quad.valid = 0u;
    return quad;
}

/// Decodes the model quad that draw-ref record `instance_index` names, in origin slot
/// `metadata_index`, validating every address it reads.
fn model_quad(instance_index: u32, metadata_index: u32) -> ModelQuad {
    let geometry_word_count = arrayLength(&geometry_streams);
    if (instance_index > 0x7fffffffu) {
        return invalid_model_quad();
    }
    let draw_ref_word = instance_index * 2u;
    if (draw_ref_word + 1u >= geometry_word_count) {
        return invalid_model_quad();
    }
    let model_ref_index = geometry_streams[draw_ref_word];
    let quad_index = geometry_streams[draw_ref_word + 1u];
    return model_quad_at(model_ref_index, quad_index, metadata_index);
}

/// Admits a bare template quad index, or one carrying a partition tile and a non-zero border
/// inside the draw word, as `PackedModelDrawRef::valid_surface_tile` does on upload.
fn surface_draw_word_valid(encoded_quad: u32) -> bool {
    return encoded_quad <= SURFACE_QUAD_INDEX_MASK
        || (encoded_quad <= SURFACE_DRAW_WORD_MASK
            && (encoded_quad >> SURFACE_BORDER_SHIFT) != 0u
            && ((encoded_quad >> SURFACE_TILE_SHIFT) & SURFACE_TILE_MASK) < SURFACE_TILE_COUNT);
}

/// Decodes a stable model-ref address and template quad in an origin slot, validating all reads.
fn model_quad_at(model_ref_index: u32, encoded_quad: u32, metadata_index: u32) -> ModelQuad {
    let quad_index = encoded_quad & SURFACE_QUAD_INDEX_MASK;
    let geometry_word_count = arrayLength(&geometry_streams);
    if (!surface_draw_word_valid(encoded_quad) || model_ref_index > 0x3fffffffu) {
        return invalid_model_quad();
    }
    let ref_word = model_ref_index * 4u;
    if (ref_word + 3u >= geometry_word_count) {
        return invalid_model_quad();
    }
    let packed_transform = geometry_streams[ref_word];
    let template_id = geometry_streams[ref_word + 1u];
    let lighting_base_index = geometry_streams[ref_word + 2u];
    let visible_quad_mask = geometry_streams[ref_word + 3u];
    let template_word_count = model_templates_length();
    if (template_word_count < 4u) {
        return invalid_model_quad();
    }
    let template_count = model_templates(0);
    if (template_count > (template_word_count - 1u) / 3u || template_id >= template_count) {
        return invalid_model_quad();
    }
    let descriptor = 1u + template_id * 3u;
    let quad_start = model_templates(descriptor);
    let quad_count = model_templates(descriptor + 1u);
    if (quad_count == 0u || quad_index >= quad_count) {
        return invalid_model_quad();
    }
    if (((visible_quad_mask >> quad_index) & 1u) == 0u) {
        return invalid_model_quad();
    }
    let template_quad_words = 1u + template_count * 3u;
    let stored_quad_count = (template_word_count - template_quad_words) / 12u;
    if (quad_start >= stored_quad_count || quad_index >= stored_quad_count - quad_start) {
        return invalid_model_quad();
    }
    var quad: ModelQuad;
    quad.valid = 1u;
    quad.template_quad_base = template_quad_words + (quad_start + quad_index) * 12u;
    quad.quad_index = quad_index;
    quad.surface_patch = encoded_quad >> SURFACE_TILE_SHIFT;
    quad.packed_transform = packed_transform;
    quad.lighting_base_index = lighting_base_index;
    quad.block_position = vec3<f32>(
        f32(packed_transform & 15u),
        f32((packed_transform >> 4u) & 15u),
        f32((packed_transform >> 8u) & 15u),
    );
    quad.chunk_origin = chunk_origins(metadata_index).value;
    quad.is_lily_pad = select(0u, 1u, (model_templates(descriptor + 2u) & MODEL_LILY_PAD_FLAG) != 0u);
    quad.is_bamboo = select(0u, 1u, (model_templates(descriptor + 2u) & MODEL_BAMBOO_FLAG) != 0u);
    let has_offset = (packed_transform & MODEL_RANDOM_OFFSET_FLAG) != 0u;
    quad.rotation = packed_transform >> 12u;
    if (quad.is_bamboo != 0u) {
        if (!has_offset) {
            quad.template_offset.x = BAMBOO_OFFSET_MIN + f32(quad.rotation & 15u) * BAMBOO_OFFSET_STEP;
            quad.template_offset.z = BAMBOO_OFFSET_MIN + f32((quad.rotation >> 4u) & 15u) * BAMBOO_OFFSET_STEP;
        }
        if (quad_index == BAMBOO_POSITIVE_X_LEAF_QUAD) { quad.leaf_inset.z = BAMBOO_LEAF_PLANE_INSET; }
        if (quad_index == BAMBOO_POSITIVE_Z_LEAF_QUAD) { quad.leaf_inset.x = BAMBOO_LEAF_PLANE_INSET; }
        quad.rotation = 0u;
    }
    if (quad.is_lily_pad != 0u) {
        quad.rotation = lily_pad_rotation(quad.chunk_origin.xyz + vec3<i32>(quad.block_position));
    }
    if (has_offset) {
        if (lighting_base_index < 2u || lighting_base_index > geometry_word_count / 2u) { return invalid_model_quad(); }
        let offset_word = lighting_base_index * 2u - 4u;
        quad.placement_offset = vec3<f32>(bitcast<f32>(geometry_streams[offset_word]),
            bitcast<f32>(geometry_streams[offset_word + 1u]), bitcast<f32>(geometry_streams[offset_word + 2u]));
    }
    quad.material_id = model_templates(quad.template_quad_base + 10u);
    quad.quad_flags = model_templates(quad.template_quad_base + 11u);
    quad.selected_material_id = positional_material_id(quad.material_id, quad.chunk_origin.xyz + vec3<i32>(quad.block_position));
    if (lighting_base_index >= geometry_word_count / 2u || quad_index >= geometry_word_count / 2u - lighting_base_index) {
        return invalid_model_quad();
    }
    return quad;
}

/// Reads the original pack geometry, independently of any surface partition.
fn raw_model_position(quad: ModelQuad, corner: u32) -> vec3<f32> {
    let component = corner * 3u;
    return vec3<f32>(f32(packed_i16(quad.template_quad_base, component)),
        f32(packed_i16(quad.template_quad_base, component + 1u)),
        f32(packed_i16(quad.template_quad_base, component + 2u))) / 256.0;
}

/// Reads an authored UV without rotation or surface cropping.
fn raw_model_uv(quad: ModelQuad, corner: u32) -> vec2<f32> {
    return vec2<f32>(f32(packed_u16(quad.template_quad_base + 6u, corner * 2u)),
        f32(packed_u16(quad.template_quad_base + 6u, corner * 2u + 1u))) / 4096.0;
}

/// Positive physical face axes, shared with the mesher's neighbour conditions.
fn surface_axes(quad: ModelQuad, position: vec3<f32>) -> vec2<f32> {
    let face = quad.quad_flags & 7u;
    if (face <= 2u) { return position.xz; }
    if (face <= 4u) { return position.zy; }
    return position.xy;
}

/// Cropped position of an original corner within the block face.
fn patch_coordinate(quad: ModelQuad, corner: u32) -> vec2<f32> {
    let tile = quad.surface_patch & SURFACE_TILE_MASK;
    let border = f32(quad.surface_patch >> SURFACE_BORDER_REL_SHIFT) / 256.0;
    let edges = array(0.0, border, 1.0 - border, 1.0);
    let cell = vec2<u32>(tile % 3u, tile / 3u);
    let original = surface_axes(quad, raw_model_position(quad, corner));
    return mix(vec2(edges[cell.x], edges[cell.y]),
        vec2(edges[cell.x + 1u], edges[cell.y + 1u]), original);
}

/// Bilinear weights preserve the pack's UV mapping when a face is cropped.
fn patch_weight(quad: ModelQuad, corner: u32, point: vec2<f32>) -> f32 {
    let original = surface_axes(quad, raw_model_position(quad, corner));
    let weight = mix(vec2(1.0) - point, point, original);
    return weight.x * weight.y;
}

/// Template-space position of `corner` (block units from the placed block corner), after the
/// quad's offsets and rotation.
fn model_corner_position(quad: ModelQuad, corner: u32) -> vec3<f32> {
    var template_position = raw_model_position(quad, corner);
    if (quad.surface_patch != 0u) {
        let point = patch_coordinate(quad, corner);
        template_position = vec3(0.0);
        for (var source = 0u; source < 4u; source += 1u) {
            template_position += raw_model_position(quad, source) * patch_weight(quad, source, point);
        }
    }
    return rotate_model_turn(template_position + quad.template_offset + quad.leaf_inset, quad.rotation) + quad.placement_offset;
}

/// Whether every authored corner UV of `quad` lies within a single tile, so the quad never repeats.
fn model_quad_within_tile(quad: ModelQuad) -> bool {
    var within = true;
    for (var component = 0u; component < 8u; component += 1u) {
        within = within && packed_u16(quad.template_quad_base + 6u, component) <= 4096u;
    }
    return within;
}

/// Texture coordinates of `corner` in the material's texture, before its page scale.
fn model_corner_uv(quad: ModelQuad, material: MaterialGpu, corner: u32) -> vec2<f32> {
    var uv = raw_model_uv(quad, corner);
    if (quad.surface_patch != 0u) {
        let point = patch_coordinate(quad, corner);
        uv = vec2(0.0);
        for (var source = 0u; source < 4u; source += 1u) {
            uv += raw_model_uv(quad, source) * patch_weight(quad, source, point);
        }
    }
    // Mirrors `assets::world_aligned_uv`: undo the model's y turns on world-aligned faces.
    let turns = quad.rotation & 3u;
    if ((quad.quad_flags & MODEL_WORLD_ALIGNED_UV_FLAG) != 0u && turns != 0u) {
        let up = (quad.quad_flags & 7u) == 2u;
        if (turns == 2u) {
            uv = vec2(1.0) - uv;
        } else if ((turns == 1u) == up) {
            uv = vec2(1.0 - uv.y, uv.x);
        } else {
            uv = vec2(uv.y, 1.0 - uv.x);
        }
    }
    // World rotation acts on the authored UV rectangle, independently of model geometry.
    if ((material.flags & MATERIAL_ISOTROPIC_FLAG) != 0u) {
        let uv_flags = material_uv_flags(material.flags, quad.chunk_origin.xyz + vec3<i32>(quad.block_position));
        switch uv_flags & 3u {
            case 1u: { uv = vec2(uv.y, 1.0 - uv.x); }
            case 2u: { uv = vec2(1.0) - uv; }
            case 3u: { uv = vec2(1.0 - uv.y, uv.x); }
            default: {}
        }
    }
    if (quad.is_bamboo != 0u && ((BAMBOO_STEM_SIDE_QUAD_MASK >> quad.quad_index) & 1u) != 0u) {
        uv.x += f32((quad.packed_transform >> 20u) & 3u) * BAMBOO_STEM_UV_STRIDE;
    }
    return uv;
}

/// Packed light sample of `corner`, laid out as `cube_light_sample` describes in `chunk.wesl`.
fn model_light_sample(quad: ModelQuad, corner: u32) -> u32 {
    let light_word = geometry_streams[(quad.lighting_base_index + quad.quad_index) * 2u + corner / 2u];
    return select(light_word & 0xffffu, light_word >> 16u, (corner & 1u) != 0u);
}

/// Unit normal of a model-carrier face id; zero for faceless quads.
fn model_face_normal(face: u32) -> vec3<f32> {
    let normals = array(vec3(0.0), vec3(0.0,-1.0,0.0), vec3(0.0,1.0,0.0), vec3(-1.0,0.0,0.0), vec3(1.0,0.0,0.0), vec3(0.0,0.0,-1.0), vec3(0.0,0.0,1.0));
    return normals[face & 7u];
}

/// The quad's authored shading normal, turned with the model.
fn model_quad_normal(quad: ModelQuad) -> vec3<f32> {
    return rotate_model_turn(model_face_normal(quad.quad_flags) + vec3(0.5), quad.rotation) - vec3(0.5);
}

/// The quad's normal from its own corners, turned with the model; up for a collapsed quad.
fn model_corner_normal(quad: ModelQuad) -> vec3<f32> {
    let origin = raw_model_position(quad, 0u);
    let face = cross(raw_model_position(quad, 1u) - origin, raw_model_position(quad, 3u) - origin);
    if (dot(face, face) < 1.0e-10) {
        return vec3(0.0, 1.0, 0.0);
    }
    return rotate_model_turn(normalize(face) + vec3(0.5), quad.rotation) - vec3(0.5);
}

/// Normal whose face coefficient shades the quad: the shade face `light_sample` carries for a
/// detail quad that keeps the colour of the cuboid face drawn before it, the corners' normal
/// for a material that dims by it, else the authored one.
fn model_shade_normal(quad: ModelQuad, light_sample: u32, material_flags: u32) -> vec3<f32> {
    let face = (light_sample >> MODEL_SHADE_FACE_SHIFT) & 7u;
    if (face != 0u) {
        return model_face_normal(face);
    }
    if ((material_flags & MATERIAL_NORMAL_DIMMING_FLAG) != 0u) {
        return model_corner_normal(quad);
    }
    return model_quad_normal(quad);
}

fn model_vertex(vertex_index: u32, instance_index: u32) -> VertexOutput {
    let corner = vertex_index & 3u;
    let quad = model_quad(instance_index, vertex_index / 4u);
    if (quad.valid == 0u) {
        return invisible_vertex();
    }
    let template_position = model_corner_position(quad, corner);
    let block_position = quad.block_position;
    let local_position = block_position + template_position;
    let material_id = quad.material_id;
    let quad_flags = quad.quad_flags;
    let rotation = quad.rotation;
    let is_lily_pad = quad.is_lily_pad != 0u;
    let is_bamboo = quad.is_bamboo != 0u;
    let material = materials(quad.selected_material_id);
    let frame = animation_sample(material);
    let light_sample = model_light_sample(quad, corner);
    var out: VertexOutput;
    let world = vec3<f32>(quad.chunk_origin.xyz) + local_position;
    let camera_offset = section_camera_offset(quad.chunk_origin.xyz, local_position, view.world_position);
    out.clip_position = camera_offset_clip(view.clip_from_world, view.world_position, camera_offset);
    @if(ENHANCED_SHADOW)
    out.clip_position = caster_clip(world, material_id, clamp(template_position.y, 0.0, 1.0));
    out.uv = model_corner_uv(quad, material, corner);
    out.textures.x = frame.current;
    out.normal = model_quad_normal(quad);
    out.material_flags = material.flags;
    out.local_position = block_position;
    out.biome_record = u32(quad.chunk_origin.w);
    out.textures.y = frame.next;
    out.frame_blend = frame.blend;
    @if(!ENHANCED)
    let masks = material_mask_varyings(material);
    @if(ENHANCED)
    let masks = vec3(0u);
    out.visibility = model_visibility(
        MODEL_VISIBLE
            | select(0u, MODEL_BOUNDED_TILE, is_bamboo)
            | select(0u, MODEL_UNIT_TILE, model_quad_within_tile(quad))
            | select(0u, MODEL_TWO_SIDED, (quad_flags & 8u) != 0u),
        masks,
    );
    // Vanilla uses white top vertices and RGB 0x0f on the reverse
    // plane. Apply it after sampling, without another 8-bit atlas quantization.
    let pad_shade = select(1.0, 15.0 / 255.0, out.normal.y < 0.0);
    let ao = material_ambient_occlusion(light_ao_factor((light_sample >> 8u) & 7u), material.flags);
    let dimming = material_face_shade(model_shade_normal(quad, light_sample, material.flags), (light_sample & 2048u) != 0u, material.flags);
    let terrain_shade = select(material_ao_shade(ao * dimming, material.ao_exponent), pad_shade, is_lily_pad);
    out.lighting = light_colour(light_sample) * terrain_shade;
    @if(ENHANCED)
    out.sky_light = sky_illumination(light_sample);
    @if(ENHANCED)
    out.ambient_occlusion = ao;
    @if(!ENHANCED)
    out.native_light_levels = terrain_light_levels(light_sample);
    @if(!ENHANCED)
    out.native_ao_face = terrain_shade;
    // Crop the decoded attributes at the same coordinates as geometry and UVs.
    // Keeping these as floats avoids repeating or quantizing a whole-face gradient.
    if (quad.surface_patch != 0u) {
        let point = patch_coordinate(quad, corner);
        out.lighting = vec3(0.0);
        @if(ENHANCED)
        out.sky_light = 0.0;
        @if(ENHANCED)
        out.ambient_occlusion = 0.0;
        @if(!ENHANCED)
        out.native_light_levels = vec2(0.0);
        @if(!ENHANCED)
        out.native_ao_face = 0.0;
        for (var source = 0u; source < 4u; source += 1u) {
            let weight = patch_weight(quad, source, point);
            let sample = model_light_sample(quad, source);
            let source_ao = material_ambient_occlusion(light_ao_factor((sample >> 8u) & 7u), material.flags);
            let source_dimming = material_face_shade(model_shade_normal(quad, sample, material.flags), (sample & 2048u) != 0u, material.flags);
            let source_shade = material_ao_shade(source_ao * source_dimming, material.ao_exponent);
            out.lighting += weight * light_colour(sample) * source_shade;
            @if(ENHANCED)
            out.sky_light += weight * sky_illumination(sample);
            @if(ENHANCED)
            out.ambient_occlusion += weight * source_ao;
            @if(!ENHANCED)
            out.native_light_levels += weight * terrain_light_levels(sample);
            @if(!ENHANCED)
            out.native_ao_face += weight * source_shade;
        }
    }
    out.world_position = world;
    out.world_origin = vec3<f32>(quad.chunk_origin.xyz);
    @if(!ENHANCED)
    out.tint_gamma = stem_colour(material.flags);
    // Every corner belongs to the same block; keep its exact tint flat across the model.
    @if(!ENHANCED && !ENHANCED_SHADOW && !OPAQUE_OVERDRAW)
    let tint_kind = material.flags & 0x30u;
    @if(!ENHANCED && !ENHANCED_SHADOW && !OPAQUE_OVERDRAW)
    if (tint_kind != 0u) {
        out.tint_gamma = blended_biome_tint_gamma(tint_kind, material.flags, out.biome_record, block_position, out.world_origin).rgb;
    }
    @if(ENHANCED)
    out.surface_class = material_class(material_id);
    @if(ENHANCED)
    out.world_position = waved_position(world, out.surface_class, clamp(template_position.y, 0.0, 1.0));
    @if(ENHANCED)
    out.clip_position = camera_offset_clip(
        view.clip_from_world,
        view.world_position,
        camera_offset + (out.world_position - world),
    );
    @if(ENHANCED)
    out.normal = template_quad_normal(quad.template_quad_base, rotation);
    return out;
}

// Decode a rotated model corner for its geometric normal.
@if(ENHANCED)
fn template_corner(@if(ENHANCED)
template_quad_base: u32, @if(ENHANCED)
corner: u32, @if(ENHANCED)
transform: u32) -> vec3<f32> {
    let component = corner * 3u;
    return rotate_model_turn(vec3<f32>(
        f32(packed_i16(template_quad_base, component)),
        f32(packed_i16(template_quad_base, component + 1u)),
        f32(packed_i16(template_quad_base, component + 2u)),
    ) / 256.0, transform);
}

// Counter-clockwise front faces make this cross product point outward.
@if(ENHANCED)
fn template_quad_normal(@if(ENHANCED)
template_quad_base: u32, @if(ENHANCED)
transform: u32) -> vec3<f32> {
    let origin = template_corner(template_quad_base, 0u, transform);
    let face = cross(
        template_corner(template_quad_base, 1u, transform) - origin,
        template_corner(template_quad_base, 3u, transform) - origin,
    );
    if (dot(face, face) < 1.0e-10) {
        return vec3(0.0, 1.0, 0.0);
    }
    return normalize(face);
}

// STEM_COLOURS

fn tinted(sampled: vec4<f32>, flags: u32, record: u32, position: vec3<f32>, world_origin: vec3<f32>) -> vec4<f32> {
    if ((flags & MATERIAL_STEM_FLAG) != 0u) {
        return vec4(sampled.rgb * tint_to_linear(vec4(stem_colour(flags), 1.0)).rgb, sampled.a);
    }
    let tint_kind = flags & 0x30u;
    if (tint_kind == 0u) { return vec4(sampled.rgb, sampled.a); }
    let tinted = sampled.rgb * blended_biome_tint(tint_kind, flags, record, position, world_origin).rgb;
    // Alpha-masked tint: alpha weights the tint and the face stays opaque, as on cube faces.
    if (material_uses_overlay_mask(flags)) { return vec4(mix(sampled.rgb, tinted, sampled.a), 1.0); }
    return vec4(tinted, sampled.a);
}

fn sample_ref(texture_ref: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let layer = texture_layer(texture_ref);
    let page = texture_page(texture_ref);
    @if(ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_0, 0));
        return textureSampleGrad(block_textures_page_0, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_1, 0));
        return textureSampleGrad(block_textures_page_1, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_2, 0));
        return textureSampleGrad(block_textures_page_2, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_3, 0));
        return textureSampleGrad(block_textures_page_3, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_4, 0));
    @if(ENHANCED)
    return textureSampleGrad(block_textures_page_4, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    @if(!ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_0, 0));
        return textureSampleGrad(terrain_gamma_page_0, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_1, 0));
        return textureSampleGrad(terrain_gamma_page_1, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_2, 0));
        return textureSampleGrad(terrain_gamma_page_2, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_3, 0));
        return textureSampleGrad(terrain_gamma_page_3, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_4, 0));
    @if(!ENHANCED)
    return textureSampleGrad(terrain_gamma_page_4, model_sampler, texture_model_uv(texture_ref, uv), layer, dx * scale, dy * scale);
}

// Bamboo's atlas rectangle includes replicated border texels. Other model UVs retain their addressing.
fn sample_model_ref(in: VertexOutput, texture_ref: u32, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    if ((in.visibility.x & MODEL_BOUNDED_TILE) != 0u) {
        return sample_ref(texture_ref, in.uv, dx, dy);
    }
    let layer = texture_layer(texture_ref);
    let page = texture_page(texture_ref);
    @if(ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_0, 0));
        return textureSampleGrad(block_textures_page_0, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_1, 0));
        return textureSampleGrad(block_textures_page_1, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_2, 0));
        return textureSampleGrad(block_textures_page_2, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_3, 0));
        return textureSampleGrad(block_textures_page_3, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_4, 0));
    @if(ENHANCED)
    return textureSampleGrad(block_textures_page_4, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    @if(!ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_0, 0));
        return textureSampleGrad(terrain_gamma_page_0, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_1, 0));
        return textureSampleGrad(terrain_gamma_page_1, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_2, 0));
        return textureSampleGrad(terrain_gamma_page_2, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_3, 0));
        return textureSampleGrad(terrain_gamma_page_3, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
    }
    @if(!ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_4, 0));
    @if(!ENHANCED)
    return textureSampleGrad(terrain_gamma_page_4, block_sampler, texture_model_uv(texture_ref, in.uv), layer, dx * scale, dy * scale);
}

// Coverage shares the authored UV rectangle and gradients for the source image with color.
@if(ALPHA_TO_COVERAGE)
fn model_alpha_footprint(@if(ALPHA_TO_COVERAGE)
texture_ref: u32, @if(ALPHA_TO_COVERAGE)
uv: vec2<f32>, @if(ALPHA_TO_COVERAGE)
dx: vec2<f32>, @if(ALPHA_TO_COVERAGE)
dy: vec2<f32>, @if(ALPHA_TO_COVERAGE)
sampled: vec4<f32>, @if(ALPHA_TO_COVERAGE)
repeat_uv: bool) -> CutoutSample {
    let layer = texture_layer(texture_ref);
    let page = texture_page(texture_ref);
    let coordinate = texture_model_uv(texture_ref, uv);
    @if(ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_0, 0));
        return cutout_alpha_array(block_textures_page_0, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_1, 0));
        return cutout_alpha_array(block_textures_page_1, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_2, 0));
        return cutout_alpha_array(block_textures_page_2, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_3, 0));
        return cutout_alpha_array(block_textures_page_3, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(block_textures_page_4, 0));
    @if(ENHANCED)
    return cutout_alpha_array(block_textures_page_4, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    @if(!ENHANCED)
    if (page == 0u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_0, 0));
        return cutout_alpha_array(terrain_gamma_page_0, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 1u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_1, 0));
        return cutout_alpha_array(terrain_gamma_page_1, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 2u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_2, 0));
        return cutout_alpha_array(terrain_gamma_page_2, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    if (page == 3u) {
        let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_3, 0));
        return cutout_alpha_array(terrain_gamma_page_3, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
    }
    @if(!ENHANCED)
    let scale = texture_gradient_scale(texture_ref, textureDimensions(terrain_gamma_page_4, 0));
    @if(!ENHANCED)
    return cutout_alpha_array(terrain_gamma_page_4, coordinate, layer, dx * scale, dy * scale, sampled, repeat_uv, MODEL_ALPHA_THRESHOLD);
}

// Repeating quads read the neighbouring tile across a seam; single-tile quads stop at their edge.
@if(ALPHA_TO_COVERAGE)
fn model_cutout(@if(ALPHA_TO_COVERAGE)
in: VertexOutput, @if(ALPHA_TO_COVERAGE)
texture_ref: u32, @if(ALPHA_TO_COVERAGE)
dx: vec2<f32>, @if(ALPHA_TO_COVERAGE)
dy: vec2<f32>, @if(ALPHA_TO_COVERAGE)
sampled: vec4<f32>) -> CutoutSample {
    return model_alpha_footprint(texture_ref, in.uv, dx, dy, sampled, (in.visibility.x & MODEL_UNIT_TILE) == 0u);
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

// Current TopSnow tessellator -> ordinary terrain ->
// AO/flat lighting. A bounded world model is not an entity material:
// RenderChunk multiplies atlas/palette, vertex AO and lightmap in gamma RGB.
// Encode only at our existing Bevy sRGB framebuffer boundary.
@if(!ENHANCED)
// Callers supply the UV derivatives from uniform control flow, as browsers require.
fn ordinary_world_model_gamma_colour(@if(!ENHANCED)
in: VertexOutput, @if(!ENHANCED)
sampled_gamma: vec4<f32>, @if(!ENHANCED)
dx: vec2<f32>, @if(!ENHANCED)
dy: vec2<f32>) -> vec4<f32> {
    // Alpha-masked tint: alpha weights the tint and the face stays opaque, as on cube faces.
    let overlay = material_uses_overlay_mask(in.material_flags);
    let tint_gamma = select(in.tint_gamma, mix(vec3(1.0), in.tint_gamma, sampled_gamma.a), overlay);
    // Cinnabar masks: emissive texels skip shade and lightmap; glow adds before fog.
    let strength = model_mask_strength(in.visibility);
    var glow = vec3(0.0);
    var unlit = 0.0;
    if (in.visibility.z != 0u) {
        let mask = sample_model_ref(in, material_mask_reference(in.visibility.z), dx, dy);
        glow = mask.rgb * mask.a * strength;
    }
    if (in.visibility.w != 0u) {
        unlit = clamp(sample_model_ref(in, material_mask_reference(in.visibility.w), dx, dy).a * strength, 0.0, 1.0);
    }
    let lit_gamma = ((sampled_gamma.rgb * tint_gamma) * mix(in.native_ao_face, 1.0, unlit))
        * mix(point_lit_terrain_light_colour(in.native_light_levels, in.world_position), vec3(1.0), unlit) + glow;
    return vec4(mix(lit_gamma, atmosphere.fog_gamma.rgb, distance_fog_amount(in.world_position)), select(sampled_gamma.a, 1.0, overlay));
}

@if(!ENHANCED)
fn ordinary_world_model_colour(@if(!ENHANCED)
in: VertexOutput, @if(!ENHANCED)
sampled_gamma: vec4<f32>, @if(!ENHANCED)
dx: vec2<f32>, @if(!ENHANCED)
dy: vec2<f32>) -> vec4<f32> {
    return tint_to_linear(ordinary_world_model_gamma_colour(in, sampled_gamma, dx, dy));
}

@fragment
fn fragment(
    in: VertexOutput,
    @builtin(front_facing) front_facing: bool,
) -> @location(0) vec4<f32> {
    // Derivatives come first: after a non-uniform discard, browsers reject them.
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    if (in.visibility.x == 0u) { discard; }
    if (!front_facing && (in.visibility.x & MODEL_TWO_SIDED) == 0u) { discard; }
    // Both views already hold the working colour space, so frames blend before the alpha test.
    var sampled = sample_model_ref(in, in.textures.x, dx, dy);
    if (in.frame_blend > 0.0) {
        sampled = mix(sampled, sample_model_ref(in, in.textures.y, dx, dy), in.frame_blend);
    }
    let alpha_cutout = (in.material_flags & MATERIAL_ALPHA_CUTOUT_FLAG) != 0u;
    @if(!ALPHA_TO_COVERAGE)
    if (alpha_cutout && sampled.a < MODEL_ALPHA_THRESHOLD) { discard; }
    @if(ALPHA_TO_COVERAGE)
    if (alpha_cutout) {
        var cutout = model_cutout(in, in.textures.x, dx, dy, sampled);
        if (in.frame_blend > 0.0) {
            cutout = cutout_mix(cutout, model_cutout(in, in.textures.y, dx, dy, sampled), in.frame_blend);
        }
        if (sampled.a < MODEL_ALPHA_THRESHOLD && cutout.coverage > 0.0) { sampled = cutout.colour; }
        sampled.a = cutout.coverage;
    }
    let output_alpha = select(1.0, sampled.a, alpha_cutout);
    @if(OPAQUE_OVERDRAW)
    return vec4(1.0);
    @if(!OPAQUE_OVERDRAW && ENHANCED)
    let colour = tinted(sampled, in.material_flags, in.biome_record, in.local_position, in.world_origin);
    @if(!OPAQUE_OVERDRAW && ENHANCED)
    let shaded = shade_surface(
        colour.rgb,
        in.normal,
        in.world_position,
        in.clip_position.xy,
        in.lighting,
        in.sky_light,
        in.ambient_occlusion,
        in.surface_class,
    );
    @if(!OPAQUE_OVERDRAW && ENHANCED)
    return vec4(apply_distance_fog(shaded, in.world_position), output_alpha);
    @if(!OPAQUE_OVERDRAW && !ENHANCED)
    let colour = ordinary_world_model_colour(in, sampled, dx, dy);
    @if(!OPAQUE_OVERDRAW && !ENHANCED)
    return vec4(colour.rgb, output_alpha);
}

@fragment
fn fragment_blend(
    in: VertexOutput,
    @builtin(front_facing) front_facing: bool,
) -> @location(0) vec4<f32> {
    return shade_blend(in, front_facing, dpdx(in.uv), dpdy(in.uv));
}

// Blended transparent model colour; `dx`/`dy` are the UV derivatives, taken by the caller in
// uniform control flow.
fn shade_blend(in: VertexOutput, front_facing: bool, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    if (in.visibility.x == 0u) { discard; }
    if (!front_facing && (in.visibility.x & MODEL_TWO_SIDED) == 0u) { discard; }
    var sampled = sample_model_ref(in, in.textures.x, dx, dy);
    if (in.frame_blend > 0.0) {
        sampled = mix(sampled, sample_model_ref(in, in.textures.y, dx, dy), in.frame_blend);
    }
    if ((in.material_flags & MATERIAL_CAULDRON_WATER_FLAG) != 0u) {
        @if(ENHANCED)
        sampled *= tint_to_linear(CAULDRON_WATER_COLOUR);
        @if(!ENHANCED)
        sampled *= CAULDRON_WATER_COLOUR;
    }
    // The background is fogged by the same transfer, so preserving source
    // alpha composes to one fog application instead of double-counting it.
    @if(ENHANCED)
    let colour = tinted(sampled, in.material_flags, in.biome_record, in.local_position, in.world_origin);
    @if(ENHANCED)
    let shaded = shade_surface(
        colour.rgb,
        in.normal,
        in.world_position,
        in.clip_position.xy,
        in.lighting,
        in.sky_light,
        in.ambient_occlusion,
        in.surface_class,
    );
    @if(ENHANCED)
    return vec4(apply_distance_fog(shaded, in.world_position), colour.a);
    @if(!ENHANCED && NATIVE_GAMMA_BLEND)
    return ordinary_world_model_gamma_colour(in, sampled, dx, dy);
    @if(!ENHANCED && !NATIVE_GAMMA_BLEND)
    return ordinary_world_model_colour(in, sampled, dx, dy);
}

// Alpha-tested terrain depth; opaque texels cast independently of baked light.
@if(ENHANCED_SHADOW)
@fragment
fn fragment_shadow(@if(ENHANCED_SHADOW)
in: VertexOutput) {
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    var sampled = sample_model_ref(in, in.textures.x, dx, dy);
    if (in.frame_blend > 0.0) {
        sampled = mix(sampled, sample_model_ref(in, in.textures.y, dx, dy), in.frame_blend);
    }
    if (in.visibility.x == 0u || ((in.material_flags & MATERIAL_ALPHA_CUTOUT_FLAG) != 0u && sampled.a < MODEL_ALPHA_THRESHOLD)) { discard; }
}

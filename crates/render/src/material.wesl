@if(PACKED_TERRAIN)
import render::terrain_tables::{terrain_word, terrain_length};


struct MaterialGpu {
    texture: u32,
    flags: u32,
    animation: u32,
    variation_start: u32,
    variation_count: u32,
    variation_weight: u32,
    // Cinnabar mask texture references and the f32 bits of their strength.
    glow_mask: u32,
    emissive_mask: u32,
    mask_strength: u32,
    // f32 bits of the authored AO exponent; 1 draws vanilla AO.
    ao_exponent: u32,
}

@if(!PACKED_TERRAIN)
@group(0) @binding(3) var<storage, read> materials_data: array<MaterialGpu>;

// Reads the same typed record from either terrain layout.
fn materials(index: u32) -> MaterialGpu {
    @if(!PACKED_TERRAIN) return materials_data[index];
    @if(PACKED_TERRAIN) {
        if (index >= materials_length()) { var empty: MaterialGpu; return empty; }
        let base = index * MATERIAL_RECORD_WORDS;
        return MaterialGpu(terrain_word(3u, base + 0u), terrain_word(3u, base + 1u), terrain_word(3u, base + 2u), terrain_word(3u, base + 3u), terrain_word(3u, base + 4u), terrain_word(3u, base + 5u), terrain_word(3u, base + 6u), terrain_word(3u, base + 7u), terrain_word(3u, base + 8u), terrain_word(3u, base + 9u));
    }
}

// Returns the record count without including adjacent packed tables.
fn materials_length() -> u32 {
    @if(!PACKED_TERRAIN) return arrayLength(&materials_data);
    @if(PACKED_TERRAIN) return terrain_length(3u) / MATERIAL_RECORD_WORDS;
}

const NO_MASK: u32 = MATERIAL_NO_MASK;

// Mask references travel bit-inverted so a zeroed varying names no mask.
fn material_mask_varyings(material: MaterialGpu) -> vec3<u32> {
    return vec3(~material.glow_mask, ~material.emissive_mask, material.mask_strength);
}

fn material_mask_reference(inverted: u32) -> u32 {
    return ~inverted;
}

const TWO_SIDED: u32 = MATERIAL_TWO_SIDED_FLAG;
const NATIVE_LEAF_COLOUR: u32 = MATERIAL_NATIVE_LEAF_COLOUR_FLAG;
const OVERLAY_MASK: u32 = MATERIAL_OVERLAY_MASK_FLAG;

fn material_face_is_visible(flags: u32, front: bool) -> bool {
    return front || (flags & TWO_SIDED) != 0u;
}

fn material_uses_native_leaf_colour(flags: u32) -> bool {
    return (flags & NATIVE_LEAF_COLOUR) != 0u;
}

fn material_uses_overlay_mask(flags: u32) -> bool {
    return (flags & OVERLAY_MASK) != 0u;
}

// Native texture choices and isotropic UVs use the same wrapping position mix.
fn material_position_random(position: vec3<i32>) -> u32 {
    let p = vec3<u32>(position);
    let h = (p.z * 0x06ebfff5u) ^ (p.x * 0x002fc20fu) ^ p.y;
    return (h * 0x0285b825u + 11u) * h;
}

// Current cube tessellation applies this only to faces
// enabled by blocks.json's pack-authored isotropic mask.
fn material_uv_flags(flags: u32, position: vec3<i32>) -> u32 {
    if ((flags & MATERIAL_ISOTROPIC_FLAG) == 0u || (flags & 3u) != 0u) {
        return flags;
    }
    let native_code = (material_position_random(position) >> 24u) & 3u;
    // Native codes 2/3 are quarter-turn/half-turn; our packed codes swap them.
    return flags | select(native_code, native_code ^ 1u, native_code >= 2u);
}

// Vanilla ambient occlusion raises the four-sample average * face coefficient to the source
// material's exponent before vertex interpolation; exponent 0 leaves the face unshaded.
fn material_ao_shade(ao_face: f32, exponent_bits: u32) -> f32 {
    let exponent = bitcast<f32>(exponent_bits);
    if (exponent == 1.0) { return ao_face; }
    if (exponent == 0.0) { return 1.0; }
    return pow(ao_face, exponent);
}

// Shade of a vertex from its ambient occlusion and face coefficient. A component block raises
// only the occlusion to the exponent, so exponent 0 still leaves its sides dimmed.
fn material_vertex_shade(ao: f32, dimming: f32, flags: u32, exponent_bits: u32) -> f32 {
    if ((flags & MATERIAL_NORMAL_DIMMING_FLAG) != 0u) {
        return dimming * material_ao_shade(ao, exponent_bits);
    }
    return material_ao_shade(ao * dimming, exponent_bits);
}

// Vanilla uses wrapping coordinates, subtractive weights, last fallback.
fn positional_material_id(id: u32, position: vec3<i32>) -> u32 {
    let base = materials(id);
    if (base.variation_count == 0u) { return id; }
    if (base.variation_count == 1u) { return base.variation_start; }
    var sample = f32(material_position_random(position) >> 16u) / 65535.0;
    for (var i = 0u; i < base.variation_count; i += 1u) {
        let candidate = materials(base.variation_start + i);
        let weight = bitcast<f32>(candidate.variation_weight);
        if (sample <= weight || i + 1u == base.variation_count) { return base.variation_start + i; }
        sample -= weight;
    }
    return id;
}

// Layers use the same field as the carrier, below GPU-only dimension metadata.
fn texture_layer(reference: u32) -> i32 {
    return i32(reference & TEXTURE_LAYER_MASK);
}

// Pages sit above that metadata in three bits, addressing each bound array.
fn texture_page(reference: u32) -> u32 {
    return (reference >> GPU_TEXTURE_PAGE_SHIFT) & GPU_TEXTURE_PAGE_MASK;
}

// A grid exposes the upper-left rectangle while retaining its original neighbouring texels.
fn texture_uv_scale(reference: u32) -> f32 {
    return exp2(-f32((reference >> GPU_TEXTURE_GRID_SHIFT) & TERRAIN_QUAD_SHIFT_MASK));
}

// Models scale their authored UV rectangle without repeating greedy cube coordinates.
fn texture_model_uv(reference: u32, uv: vec2<f32>) -> vec2<f32> {
    return uv * texture_uv_scale(reference);
}

// Greedy cube faces repeat each exposed rectangle across individual blocks.
fn texture_cube_uv(reference: u32, uv: vec2<f32>) -> vec2<f32> {
    let scale = texture_uv_scale(reference);
    return select(uv, fract(uv), scale < 1.0) * scale;
}

// Array-layer expansion must not change the exposed rectangle's minification scale.
fn texture_gradient_scale(reference: u32, page_dimensions: vec2<u32>) -> vec2<f32> {
    let encoded = vec2((reference >> GPU_TEXTURE_WIDTH_SHIFT) & GPU_TEXTURE_SIZE_EXPONENT_MASK,
        (reference >> GPU_TEXTURE_HEIGHT_SHIFT) & GPU_TEXTURE_SIZE_EXPONENT_MASK);
    let dimensions = select(vec2(1u) << (max(encoded, vec2(1u)) - vec2(1u)),
        page_dimensions, encoded == vec2(0u));
    return vec2<f32>(dimensions) / vec2<f32>(page_dimensions) * texture_uv_scale(reference);
}

// Bits outside a reference's page and layer: a source size or UV grid unlike its page's.
const RESCALED_TEXTURE_BITS: u32 = ~((GPU_TEXTURE_PAGE_MASK << GPU_TEXTURE_PAGE_SHIFT) | TEXTURE_LAYER_MASK);

struct TextureAddress {
    uv: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
}

// A cube face's coordinates and gradients on `page`. Textures that fill their page need no
// rescaling, so they skip the size query, which some GPUs run as another texture instruction.
fn cube_texture_address(
    page: texture_2d_array<f32>,
    reference: u32,
    uv: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
) -> TextureAddress {
    var address = TextureAddress(uv, dx, dy);
    if ((reference & RESCALED_TEXTURE_BITS) != 0u) {
        let scale = texture_gradient_scale(reference, textureDimensions(page, 0));
        address = TextureAddress(texture_cube_uv(reference, uv), dx * scale, dy * scale);
    }
    return address;
}

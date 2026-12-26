// Composites the gamma-space UI layer over the linear scene the way vanilla
// blends UI: in sRGB-encoded values, not linear light.

@group(0) @binding(0) var ui_layer: texture_2d<f32>;
@group(0) @binding(1) var scene: texture_2d<f32>;
@group(0) @binding(2) var nametag_samples: texture_multisampled_2d<f32>;
// The fused composite's unresolved two-sample scene, read through its UNORM view, and the
// device's tabulated two-sample resolve (see `scene_target/resolve_lut.rs`).
@group(0) @binding(3) var scene_samples: texture_multisampled_2d<f32>;
@group(0) @binding(4) var resolve_lut: texture_2d<f32>;
// Each vector holds two rows of UiTiles, low bits on the left.
@group(0) @binding(5) var<uniform> ui_tiles: array<vec4<u32>, 32>;
@group(0) @binding(6) var linear_samples: texture_multisampled_2d<f32>;

const TILE_SHIFT = 6u;
const TILE_SIDE = 1u << TILE_SHIFT;

fn occupied_tile(tile: vec2<u32>) -> bool {
    let word = ui_tiles[tile.y >> 1u][(tile.y & 1u) * 2u + (tile.x >> 5u)];
    return (word & (1u << (tile.x & 31u))) != 0u;
}

fn occupied(pixel: vec2<i32>) -> bool {
    return occupied_tile(min(vec2<u32>(pixel) >> vec2(TILE_SHIFT), vec2(TILE_SIDE - 1u)));
}

fn tiled_ui(pixel: vec2<i32>) -> vec4<f32> {
    var ui = vec4(0.0);
    if occupied(pixel) {
        ui = textureLoad(ui_layer, pixel, 0);
    }
    return ui;
}

@vertex
fn composite_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let corner = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(corner * 2.0 - 1.0, 0.0, 1.0);
}

// Empty cells have zero area and launch no fragments.
@vertex
fn tile_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> @builtin(position) vec4<f32> {
    let size = textureDimensions(ui_layer, 0);
    let columns = (size.x + TILE_SIDE - 1u) >> TILE_SHIFT;
    let tile = vec2(instance % columns, instance / columns);
    if !occupied_tile(tile) {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    let corner = vec2(vertex & 1u, vertex >> 1u);
    let pixel = min((tile + corner) * TILE_SIDE, size);
    let uv = vec2<f32>(pixel) / vec2<f32>(size);
    return vec4(uv * vec2(2.0, -2.0) + vec2(-1.0, 1.0), 0.0, 1.0);
}

@fragment
fn tile_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return textureLoad(ui_layer, vec2<i32>(position.xy), 0);
}

fn srgb_to_linear(srgb: vec3<f32>) -> vec3<f32> {
    let low = srgb / 12.92;
    let high = pow((srgb + 0.055) / 1.055, vec3<f32>(2.4));
    return select(high, low, srgb <= vec3<f32>(0.04045));
}

fn linear_to_srgb(linear: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = clamped * 12.92;
    let high = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(high, low, clamped <= vec3<f32>(0.0031308));
}

// Composes one encoded sample; world overlays preserve empty HDR scene pixels.
fn composite_sample(ui: vec4<f32>, under: vec4<f32>, preserve_empty: bool) -> vec4<f32> {
    if ui.a == 1.0 {
        return vec4<f32>(srgb_to_linear(ui.rgb), 1.0);
    }
    // Empty pixels share the scene clamp without a full-screen color round trip.
    if all(ui == vec4<f32>(0.0)) {
        if preserve_empty {
            return under;
        }
        return vec4<f32>(clamp(under.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), under.a);
    }
    let gamma = ui.rgb + linear_to_srgb(under.rgb) * (1.0 - ui.a);
    return vec4<f32>(srgb_to_linear(gamma), ui.a + under.a * (1.0 - ui.a));
}

// Opaque UI does not need to fetch the covered scene pixel.
fn composite_pixel(pixel: vec2<i32>, ui: vec4<f32>, preserve_empty: bool) -> vec4<f32> {
    var under = vec4<f32>(0.0);
    if ui.a != 1.0 {
        under = textureLoad(scene, pixel, 0);
    }
    return composite_sample(ui, under, preserve_empty);
}

// The damage rectangle is selected by the render pass scissor.
@fragment
fn clear_fragment() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

@fragment
fn composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    return composite_pixel(pixel, textureLoad(ui_layer, pixel, 0), false);
}

@fragment
fn tiled_composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    return composite_pixel(pixel, tiled_ui(pixel), false);
}

@fragment
fn nametag_composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    return composite_pixel(pixel, textureLoad(ui_layer, pixel, 0), true);
}

// Gamma-blend each coverage sample before resolving the linear colour, as the main pass does.
@fragment
fn nametag_multisample_composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let under = textureLoad(scene, pixel, 0);
    let count = textureNumSamples(nametag_samples);
    var colour = vec4<f32>(0.0);
    var covered = false;
    for (var sample = 0u; sample < count; sample += 1u) {
        let ui = textureLoad(nametag_samples, pixel, i32(sample));
        covered = covered || any(ui != vec4<f32>(0.0));
        colour += composite_sample(ui, under, true);
    }
    if !covered {
        return under;
    }
    return colour / f32(count);
}

// The texel a render-pass resolve of both scene samples would have written, as `scene` reads
// it: each channel's two sample codes index the device's own resolve of that code pair.
fn resolved_scene(pixel: vec2<i32>) -> vec4<f32> {
    let first = vec4<i32>(round(textureLoad(scene_samples, pixel, 0) * 255.0));
    let second = vec4<i32>(round(textureLoad(scene_samples, pixel, 1) * 255.0));
    return vec4<f32>(
        textureLoad(resolve_lut, vec2(first.r, second.r), 0).r,
        textureLoad(resolve_lut, vec2(first.g, second.g), 0).r,
        textureLoad(resolve_lut, vec2(first.b, second.b), 0).r,
        textureLoad(resolve_lut, vec2(first.a, second.a), 0).a,
    );
}

// `composite_fragment` over the scene's unresolved samples.
@fragment
fn fused_composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let ui = textureLoad(ui_layer, pixel, 0);
    var under = vec4<f32>(0.0);
    if ui.a != 1.0 {
        under = resolved_scene(pixel);
    }
    return composite_sample(ui, under, false);
}

// The sRGB view decodes equal samples exactly as a read of the resolved scene would.
fn resolve_pair(pixel: vec2<i32>) -> vec4<f32> {
    let first = textureLoad(linear_samples, pixel, 0);
    let second = textureLoad(linear_samples, pixel, 1);
    if all(first == second) {
        return first;
    }
    return resolved_scene(pixel);
}

@fragment
fn tiled_fused_composite_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let ui = tiled_ui(pixel);
    var under = vec4(0.0);
    if ui.a != 1.0 {
        under = resolve_pair(pixel);
    }
    return composite_sample(ui, under, false);
}

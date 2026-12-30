// Skin faces whose every texel is opaque, drawn before the faces that need an alpha test.
//
// This fragment must never discard: tile-based GPUs reject hidden surfaces before shading them
// only for pipelines without `discard` or alpha to coverage. It matches `actor_colour` for the
// plain alpha-tested instances whose faces are split, which carry no tint, glint, masks, UV
// animation or further textures.
import render::actor::{VertexOutput, view, instance_words, actor_overlay, BACK_LIGHT, skins, skins_64, skins_128, skins_256, actor_texture_dimensions, actor_fragment_chart_bounds};
import render::lighting::{point_light_actor_gain, actor_distance_fog, tint_to_gamma, tint_to_linear};

// The nearest texel, kept inside the face's own chart: with no alpha test, a coordinate rounded
// past the edge would show the transparent texel beyond it.
fn solid_skin_texel(input: VertexOutput, front: bool, texture_layer: u32) -> vec4<f32> {
    let uv = select(input.back_uv, input.uv.xy, front);
    let bounds = actor_fragment_chart_bounds(input.chart_bounds, front);
    let nearest = vec2<i32>(floor(uv * actor_texture_dimensions(texture_layer)));
    let texel = clamp(nearest, bounds.xy, bounds.zw);
    let layer = i32(texture_layer & 0xffffffu);
    switch (texture_layer >> 24u) {
        case 1u: { return textureLoad(skins_64, texel, layer, 0); }
        case 2u: { return textureLoad(skins_128, texel, layer, 0); }
        case 3u: { return textureLoad(skins_256, texel, layer, 0); }
        default: { return textureLoad(skins, texel, layer, 0); }
    }
}

@fragment
fn actor_solid_fragment(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let base = input.instance_index * ACTOR_GPU_INSTANCE_WORDS;
    let colour = tint_to_gamma(solid_skin_texel(input, front, instance_words[base + 15u])).rgb;
    let light = instance_words[base + 24u];
    let overlay = actor_overlay(base, instance_words[base + 27u]);
    var lighting = select(input.native_lighting, input.back_native_lighting, !front && (input.surface_flags & BACK_LIGHT) != 0u);
    if ((light & ACTOR_LIGHT_WORLD_FLAG) != 0u) {
        lighting *= point_light_actor_gain(light, input.world_position);
    }
    let lit = mix(colour, overlay.rgb, overlay.a) * lighting;
    let output = tint_to_linear(vec4(actor_distance_fog(lit, input.world_position, view.world_position), 1.0));
    @if(HAND_LAYER_MASK && MASK_LAYER_SELECTED) return vec4(vec3(1.0), output.a);
    @if(HAND_LAYER_MASK && !MASK_LAYER_SELECTED) return vec4(vec3(0.0), output.a);
    @if(!HAND_LAYER_MASK) return output;
}

import bevy_render::view::View;
import render::lighting::{actor_light_colour, tint_to_gamma, tint_to_linear};
import render::world_projection::camera_offset_clip;

// Bits of `center_light.w` above the block and sky light nibbles, as `ParticleInstance` packs them.
const LIT: u32 = 256u;
const ALPHA_TEST: u32 = 512u;

struct Particle {
    center_light: vec4<f32>,
    // w is what 32-bit rounding took from the centre's x.
    axis_x: vec4<f32>,
    // w is what 32-bit rounding took from the centre's z.
    axis_y: vec4<f32>,
    uv: vec4<f32>,
    texture_bounds: vec4<f32>,
    color: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> particles: array<Particle>;
@group(0) @binding(2) var atlas: texture_2d<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

struct VertexOutput {
    @builtin(position) @invariant position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) alpha_test: f32,
    @location(3) @interpolate(flat) texture_bounds: vec4<f32>,
}

@vertex
fn particle_vertex(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let particle = particles[instance_index];
    let corner = corners[vertex_index];
    let light_bits = u32(particle.center_light.w);
    let remainder = vec3(particle.axis_x.w, 0.0, particle.axis_y.w);
    let centre = particle.center_light.xyz - view.world_position + remainder;
    let offset = centre + particle.axis_x.xyz * corner.x + particle.axis_y.xyz * corner.y;
    var out: VertexOutput;
    out.position = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], offset);
    out.uv = vec2(
        particle.uv.x + (corner.x * 0.5 + 0.5) * particle.uv.z,
        particle.uv.y + (0.5 - corner.y * 0.5) * particle.uv.w,
    );
    var light = vec3(1.0);
    if ((light_bits & LIT) != 0u) {
        light = actor_light_colour(light_bits);
    }
    out.color = vec4(particle.color.rgb * light, particle.color.a);
    out.alpha_test = select(0.0, 1.0, (light_bits & ALPHA_TEST) != 0u);
    out.texture_bounds = particle.texture_bounds;
    return out;
}

@fragment
fn particle_fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    var uv = in.uv;
    if (all(in.texture_bounds.zw > vec2(0.0))) {
        let half_texel = vec2(0.5) / vec2<f32>(textureDimensions(atlas));
        uv = clamp(uv, in.texture_bounds.xy + half_texel,
            in.texture_bounds.xy + in.texture_bounds.zw - half_texel);
    }
    let texel = tint_to_gamma(textureSample(atlas, atlas_sampler, uv));
    var colour = texel * in.color;
    if (in.alpha_test > 0.5) {
        // Cutout: the texture decides coverage, the tint's alpha is ignored.
        if (texel.a < 0.5) {
            discard;
        }
        colour.a = 1.0;
    }
    // Blended pixels are kept at zero alpha: some factors still show their colour.
    return tint_to_linear(colour);
}

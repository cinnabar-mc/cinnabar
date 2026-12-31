import bevy_render::view::View;
import render::lighting::{tint_to_gamma, tint_to_linear};
import render::world_projection::camera_offset_clip;

struct Record {
    anchor: vec3<f32>,
    text: u32,
    rect: vec4<f32>,
    uv: vec4<f32>,
    color: vec4<f32>,
    line_lift: f32,
    depth_tested: u32,
    padding1: u32,
    padding2: u32,
    anchor_remainder: vec3<f32>,
    facing: u32,
    anchor_motion: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> records: array<Record>;
@group(0) @binding(2) var atlas: texture_2d<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;
@group(0) @binding(4) var<uniform> nametag_clock: vec2<f32>;

// Injected from nametag.rs: font-pixel scale has one shared value.
const BLOCKS_PER_FONT_PIXEL: f32 = NAMETAG_SCALE_VALUE;
const ALPHA_CUTOFF: f32 = NAMETAG_ALPHA_CUTOFF_VALUE;

struct VertexOutput {
    @builtin(position) @invariant position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) textured: u32,
}

fn corner(index: u32) -> vec2<f32> {
    return array<vec2<f32>, 6>(
        vec2(0.0, 0.0),
        vec2(1.0, 0.0),
        vec2(1.0, 1.0),
        vec2(0.0, 0.0),
        vec2(1.0, 1.0),
        vec2(0.0, 1.0),
    )[index];
}

@vertex
fn nametag_vertex(@builtin(vertex_index) vertex_index: u32, @builtin(instance_index) shared_transform: u32) -> VertexOutput {
    var record = records[vertex_index / 6u];
    if (shared_transform != 0u) {
        record.anchor = records[0].anchor;
        record.anchor_remainder = records[0].anchor_remainder;
        record.facing = records[0].facing;
        record.anchor_motion = records[0].anchor_motion;
    }
    let at = corner(vertex_index % 6u);
    var right = normalize(view.world_from_view[0].xyz);
    var up = normalize(view.world_from_view[1].xyz);
    if (record.facing != 0u) {
        let angles = unpack2x16snorm(record.facing) * 3.141592653589793;
        let s = sin(angles);
        let c = cos(angles);
        right = vec3(-c.x, 0.0, s.x);
        up = vec3(s.x * s.y, c.y, c.x * s.y);
    }
    let local = mix(record.rect.xy, record.rect.zw, at);
    var anchor = record.anchor - view.world_position + record.anchor_remainder
        + vec3(0.0, record.line_lift, 0.0);
    if (nametag_clock.y != 0.0) {
        let elapsed = clamp(nametag_clock.x, 0.0, 1.0) - record.anchor_motion.w;
        anchor += record.anchor_motion.xyz * elapsed;
    }
    let offset = anchor + (right * local.x - up * local.y) * BLOCKS_PER_FONT_PIXEL;
    var out: VertexOutput;
    out.position = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], offset);
    // Only camera-aligned labels have constant depth across the whole quad.
    if (record.facing == 0u) {
        let plane = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], anchor);
        out.position.z = plane.z;
        out.position.w = plane.w;
    }
    out.uv = mix(record.uv.xy, record.uv.zw, at);
    out.color = record.color;
    out.textured = select(0u, 1u, record.uv.z >= 0.0);
    return out;
}

@fragment
fn nametag_fragment(input: VertexOutput) -> @location(0) vec4<f32> {
    var color = input.color;
    @if(!NAMETAG_GAMMA_BLEND)
    color = tint_to_linear(color);
    var texel = textureSample(atlas, atlas_sampler, input.uv);
    if (input.textured != 0u) {
        @if(NAMETAG_GAMMA_BLEND)
        texel = tint_to_gamma(texel);
        // Test atlas coverage before text opacity and cosmetic fading.
        if (texel.a <= ALPHA_CUTOFF) {
            discard;
        }
        color = color * texel;
    }
    // Invisible glyphs must not write depth over later labels.
    if (color.a <= 0.0) {
        discard;
    }
    return color;
}

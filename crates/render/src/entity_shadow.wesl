import bevy_render::view::View;
import render::world_projection::camera_offset_clip;

// Mirrors render_model::EntityShadowParams.
struct ShadowParams {
    colour: vec4<f32>,
    // Top y, bottom y, then the side apothem as z + w * y, in caster radii.
    volume: vec4<f32>,
    normals: array<vec4<f32>, 7>,
    sides: vec4<u32>,
}

@group(0) @binding(0) var<uniform> view: View;
@if(MULTISAMPLED)
@group(0) @binding(1) var scene_depth: texture_depth_multisampled_2d;
@if(!MULTISAMPLED)
@group(0) @binding(1) var scene_depth: texture_depth_2d;
// Feet in xyz, radius in w.
@group(0) @binding(3) var<storage, read> casters: array<vec4<f32>>;
@group(0) @binding(4) var<uniform> params: ShadowParams;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) caster: vec4<f32>,
    @location(1) @interpolate(flat) ray: vec4<f32>,
}

@vertex
fn shadow_vertex(
    @location(0) corner: vec3<f32>,
    @builtin(instance_index) instance: u32,
) -> VertexOutput {
    let caster = casters[instance];
    var out: VertexOutput;
    // The eye is the point without clip x, y or w; it can lie beside `view.world_position`.
    let eye = view.view_from_clip[2];
    let eye_offset = (view.world_from_view * vec4(eye.xyz / eye.w, 0.0)).xyz;
    // An eye inside this convex volume has no visible entry face to mark a receiver.
    if inside_volume((view.world_position - caster.xyz + eye_offset) / caster.w) {
        out.position = vec4(0.0, 0.0, 2.0, 1.0);
    } else {
        let offset = caster.xyz - view.world_position + corner * caster.w;
        out.position = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], offset);
    }
    out.caster = vec4(caster.xyz - view.world_position, caster.w);
    // Reverse perspective scales clip x, y and depth independently before the translation.
    let x = view.view_from_clip[0];
    let y = view.view_from_clip[1];
    let simple_projection = all(x.yzw == vec3(0.0)) && all(y.xzw == vec3(0.0)) && all(eye.xyz == vec3(0.0));
    out.ray = vec4(x.x, y.y, eye.w, select(0.0, 1.0, simple_projection));
    return out;
}

fn inside_volume(local: vec3<f32>) -> bool {
    if local.y > params.volume.x || local.y < params.volume.y {
        return false;
    }
    let apothem = params.volume.z + params.volume.w * local.y;
    for (var side = 0u; side < params.sides.x; side += 1u) {
        let pair = params.normals[side / 2u];
        let normal = select(pair.xy, pair.zw, side % 2u == 1u);
        if dot(local.xz, normal) > apothem {
            return false;
        }
    }
    return true;
}

@fragment
fn shadow_fragment(in: VertexOutput,
    @if(MULTISAMPLED)
    @builtin(sample_index) sample: u32,
) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(floor(in.position.xy));
    @if(MULTISAMPLED)
    let depth = textureLoad(scene_depth, pixel, i32(sample));
    @if(!MULTISAMPLED)
    let depth = textureLoad(scene_depth, pixel, 0);
    // Reverse depth: zero is the sky.
    if depth <= 0.0 {
        discard;
    }
    let uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    let clip = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    var view_point: vec4<f32>;
    if in.ray.w > 0.0 {
        view_point = vec4(clip.xy * in.ray.xy, 0.0, depth * in.ray.z) + view.view_from_clip[3];
    } else {
        view_point = view.view_from_clip * clip;
    }
    // Camera-relative, so distant coordinates keep the precision the thin top needs.
    let rotation = mat3x3(view.world_from_view[0].xyz, view.world_from_view[1].xyz, view.world_from_view[2].xyz);
    let from_eye = rotation * (view_point.xyz / view_point.w);
    if !inside_volume((from_eye - in.caster.xyz) / in.caster.w) {
        discard;
    }
    return params.colour;
}

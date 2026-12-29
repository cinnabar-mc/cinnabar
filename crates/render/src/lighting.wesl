
// Coverage and the nearest covered texel stay separate so opaque RGB is never filtered.
struct CutoutSample { coverage: f32, colour: vec4<f32> }

// Coverage integrates the nearest alpha grid over one pixel; covered RGB stays nearest.
fn cutout_sample(texels: array<vec4<f32>, 4>, fraction: vec2<f32>, footprint: vec2<f32>, threshold: f32) -> CutoutSample {
    let weight = clamp((fraction - vec2(0.5)) / max(footprint, vec2(0.00001)) + vec2(0.5), vec2(0.0), vec2(1.0));
    let mask = vec4<f32>(vec4(texels[0].a, texels[1].a, texels[2].a, texels[3].a) >= vec4(threshold));
    let coverage = mix(mix(mask.x, mask.y, weight.x), mix(mask.z, mask.w, weight.x), weight.y);
    var colour = texels[0];
    var nearest = 1000000.0;
    for (var index = 0u; index < 4u; index++) {
        let offset = fraction - vec2(f32(index & 1u), f32(index >> 1u));
        let distance_squared = dot(offset, offset);
        if (texels[index].a >= threshold && distance_squared < nearest) {
            colour = texels[index];
            nearest = distance_squared;
        }
    }
    return CutoutSample(coverage, colour);
}

// Animated cutout frames mix coverage without introducing transparent RGB into recovered edges.
fn cutout_mix(first: CutoutSample, second: CutoutSample, blend: f32) -> CutoutSample {
    let coverage = mix(first.coverage, second.coverage, blend);
    let colour = mix(first.colour * first.coverage, second.colour * second.coverage, blend) / max(coverage, 0.00001);
    return CutoutSample(coverage, colour);
}

// Minified cutouts cannot cover more samples than their stored mip alpha permits.
fn cutout_mip_coverage(alpha: f32, threshold: f32) -> f32 {
    return min(alpha, clamp(alpha - threshold + 0.5, 0.0, 1.0));
}

// Minification keeps mip coverage; magnification filters only the binary alpha contour.
fn cutout_alpha_array(image: texture_2d_array<f32>, uv: vec2<f32>, layer: i32, dx: vec2<f32>, dy: vec2<f32>, sampled: vec4<f32>, repeat_uv: bool, threshold: f32) -> CutoutSample {
    let limit = vec2<i32>(textureDimensions(image, 0)) - vec2(1);
    return cutout_contour_array(image, uv, layer, dx, dy, sampled, repeat_uv, threshold, vec4(vec2(0), limit));
}

// Clearance from a texel's edge that covers nearest samplers snapping to 1/256 texel.
const CUTOUT_SNAP_TEXELS: f32 = 1.0 / 128.0;

// Whether the texel at `position` alone decides a pixel: both contour weights are then 0 or 1.
fn cutout_inside_texel(position: vec2<f32>, footprint: vec2<f32>, bounds: vec4<i32>) -> bool {
    let clearance = vec2(0.5) - abs(fract(position) - vec2(0.5));
    let texel = vec2<i32>(floor(position));
    return all(clearance >= footprint * 0.5 + vec2(CUTOUT_SNAP_TEXELS)) && all(texel >= bounds.xy) && all(texel <= bounds.zw);
}

// Equals `cutout_contour_array` without its reads inside a texel. `sampled` must be the nearest
// level-zero texel of `image` at `uv`, which blended animation frames are not.
fn cutout_alpha_array_region(image: texture_2d_array<f32>, uv: vec2<f32>, layer: i32, dx: vec2<f32>, dy: vec2<f32>, sampled: vec4<f32>, repeat_uv: bool, threshold: f32, region: vec4<i32>) -> CutoutSample {
    let size = vec2<f32>(textureDimensions(image, 0));
    let texel_dx = dx * size;
    let texel_dy = dy * size;
    let bounds = select(region, vec4(vec2(0), vec2<i32>(size) - vec2(1)), repeat_uv);
    if (max(length(texel_dx), length(texel_dy)) < 1.0 && cutout_inside_texel(uv * size, abs(texel_dx) + abs(texel_dy), bounds)) {
        return CutoutSample(select(0.0, 1.0, sampled.a >= threshold), sampled);
    }
    return cutout_contour_array(image, uv, layer, dx, dy, sampled, repeat_uv, threshold, region);
}

// An authored face chart repeats its border texels, preserving contours inside that chart.
fn cutout_contour_array(image: texture_2d_array<f32>, uv: vec2<f32>, layer: i32, dx: vec2<f32>, dy: vec2<f32>, sampled: vec4<f32>, repeat_uv: bool, threshold: f32, region: vec4<i32>) -> CutoutSample {
    let size = vec2<f32>(textureDimensions(image, 0));
    let texel_dx = dx * size;
    let texel_dy = dy * size;
    if (max(length(texel_dx), length(texel_dy)) >= 1.0) {
        return CutoutSample(cutout_mip_coverage(sampled.a, threshold), sampled);
    }
    let position = uv * size - vec2(0.5);
    let base = vec2<i32>(floor(position));
    let texels = array(
        textureLoad(image, cutout_region_texel_address(base, region, vec2<i32>(size), repeat_uv), layer, 0),
        textureLoad(image, cutout_region_texel_address(base + vec2(1, 0), region, vec2<i32>(size), repeat_uv), layer, 0),
        textureLoad(image, cutout_region_texel_address(base + vec2(0, 1), region, vec2<i32>(size), repeat_uv), layer, 0),
        textureLoad(image, cutout_region_texel_address(base + vec2(1), region, vec2<i32>(size), repeat_uv), layer, 0),
    );
    return cutout_sample(texels, fract(position), abs(texel_dx) + abs(texel_dy), threshold);
}


// Clamp sampling stays inside its chart; repeating materials retain whole-image modulo.
fn cutout_region_texel_address(coordinate: vec2<i32>, region: vec4<i32>, size: vec2<i32>, repeat_uv: bool) -> vec2<i32> {
    return select(clamp(coordinate, region.xy, region.zw), cutout_texel_address(coordinate, size, true), repeat_uv);
}

// Signed modulo keeps neighbours inside the same array layer at a repeating seam.
fn cutout_texel_address(coordinate: vec2<i32>, size: vec2<i32>, repeat_uv: bool) -> vec2<i32> {
    return select(clamp(coordinate, vec2(0), size - vec2(1)), (coordinate % size + size) % size, repeat_uv);
}

// Atlas cutouts use the same one-pixel contour and recover covered RGB at transparent texels.
fn cutout_alpha_2d(image: texture_2d<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, sampled: vec4<f32>, threshold: f32) -> CutoutSample {
    let size = vec2<f32>(textureDimensions(image, 0));
    let texel_dx = dx * size;
    let texel_dy = dy * size;
    if (max(length(texel_dx), length(texel_dy)) >= 1.0) {
        return CutoutSample(cutout_mip_coverage(sampled.a, threshold), sampled);
    }
    let position = uv * size - vec2(0.5);
    let base = vec2<i32>(floor(position));
    let limit = vec2<i32>(size) - vec2(1);
    let texels = array(
        textureLoad(image, clamp(base, vec2(0), limit), 0),
        textureLoad(image, clamp(base + vec2(1, 0), vec2(0), limit), 0),
        textureLoad(image, clamp(base + vec2(0, 1), vec2(0), limit), 0),
        textureLoad(image, clamp(base + vec2(1), vec2(0), limit), 0),
    );
    return cutout_sample(texels, fract(position), abs(texel_dx) + abs(texel_dy), threshold);
}
// ACTOR_SHADE_CONSTANTS

// Native ordinary materials compose normalized UNORM RGB. Bevy's sRGB textures
// and targets need these transfers at the boundaries, never between products.
fn tint_to_gamma(rgba: vec4<f32>) -> vec4<f32> {
    let linear = rgba.rgb;
    return vec4(select(12.92 * linear, 1.055 * pow(linear, vec3(1.0 / 2.4)) - 0.055, linear > vec3(0.0031308)), rgba.a);
}

fn tint_to_linear(rgba: vec4<f32>) -> vec4<f32> {
    let gamma = rgba.rgb;
    return vec4(select(gamma / 12.92, pow((gamma + 0.055) / 1.055, vec3(2.4)), gamma > vec3(0.04045)), rgba.a);
}

@group(1) @binding(0) var world_lightmap: texture_2d<f32>;
@group(1) @binding(3) var world_lightmap_sampler: sampler;

struct PointLightUniform {
    enabled: vec4<f32>,
    color: vec4<f32>,
    sources: array<vec4<f32>, 8>,
    strengths: array<vec4<f32>, 2>,
}
@group(1) @binding(2) var<uniform> world_point_light: PointLightUniform;

// Returns the brightest smooth block-light level contributed by any source.
fn point_light_block_level(position: vec3<f32>) -> f32 {
    if (world_point_light.enabled.y < 0.5) { return 0.0; }
    var result = 0.0;
    for (var source_index = 0u; source_index < 8u; source_index += 1u) {
        let source = world_point_light.sources[source_index];
        let radius = source.w;
        let intensity = world_point_light.strengths[source_index / 4u][source_index % 4u];
        if (radius <= 0.0 || intensity <= 0.0) { continue; }
        let to_light = source.xyz - position;
        let distance_squared = dot(to_light, to_light);
        if (distance_squared >= radius * radius) { continue; }
        let distance_to_light = sqrt(max(distance_squared, 0.0));
        let falloff = clamp(1.0 - distance_to_light / radius, 0.0, 1.0);
        result = max(result, intensity * falloff * 15.0);
    }
    return result;
}

// The low nibble addresses block light along U, the high nibble sky light along V.
fn terrain_light_levels(sample: u32) -> vec2<f32> {
    return vec2(f32(sample & 15u), f32((sample >> 4u) & 15u));
}

// Hands and emission overrides address exact texel centers.
fn native_light_texel(sample: u32) -> vec3<f32> {
    let uv = (terrain_light_levels(sample) + vec2(0.5)) / 16.0;
    return textureSampleLevel(world_lightmap, world_lightmap_sampler, uv, 0.0).rgb;
}

// RenderChunk (1.26.51.01 Metal) interpolates levels normalized by 15.
// The sampler applies the half-texel shift and clamps the two endpoints.
fn terrain_light_colour(levels: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(world_lightmap, world_lightmap_sampler, levels / 15.0, 0.0).rgb;
}

fn point_light_tinted_extra(base: vec3<f32>, dynamic: vec3<f32>) -> vec3<f32> {
    let extra = max(dynamic - base, vec3(0.0));
    let tint_gamma = tint_to_gamma(vec4(world_point_light.color.rgb, 1.0)).rgb;
    return clamp(base + extra * tint_gamma, vec3(0.0), vec3(1.0));
}

// Adds dynamic block light through the vanilla lightmap response. Existing sky
// light and authored surface colors are preserved rather than directionally shaded.
fn point_lit_terrain_light_colour(levels: vec2<f32>, position: vec3<f32>) -> vec3<f32> {
    let block_level = max(levels.x, point_light_block_level(position));
    let base = terrain_light_colour(levels);
    if (block_level <= levels.x) { return base; }
    let dynamic = terrain_light_colour(vec2(block_level, levels.y));
    return point_light_tinted_extra(base, dynamic);
}

// Actor constants use /16 without a center bias, halfway between adjacent texels.
fn actor_light_colour(sample: u32) -> vec3<f32> {
    let uv = terrain_light_levels(sample) / 16.0;
    return textureSampleLevel(world_lightmap, world_lightmap_sampler, uv, 0.0).rgb;
}

// Dropped items keep actor-table sampling while gaining a fractional dynamic block level.
fn point_lit_actor_light_colour(sample: u32, position: vec3<f32>) -> vec3<f32> {
    let base = actor_light_colour(sample);
    let block_level = point_light_block_level(position);
    if (block_level <= f32(sample & 15u)) { return base; }
    return actor_light_at_block_level(base, sample, block_level);
}

// Scale from vertex-lit to point-lit actor light; one, without table reads, where no light adds any.
fn point_light_actor_gain(sample: u32, position: vec3<f32>) -> vec3<f32> {
    let block_level = point_light_block_level(position);
    if (block_level <= f32(sample & 15u)) { return vec3(1.0); }
    let base = actor_light_colour(sample);
    return actor_light_at_block_level(base, sample, block_level) / max(base, vec3(0.0001));
}

// Raises a sample's actor light, `base`, to a brighter fractional block level.
fn actor_light_at_block_level(base: vec3<f32>, sample: u32, block_level: f32) -> vec3<f32> {
    let sky = (sample >> 4u) & 15u;
    let lower = u32(floor(block_level));
    let upper = min(lower + 1u, 15u);
    let dynamic = mix(
        actor_light_colour(lower | (sky << 4u)),
        actor_light_colour(upper | (sky << 4u)),
        fract(block_level),
    );
    return point_light_tinted_extra(base, dynamic);
}

// Ordinary Fancy Actor/Entity materials shade posed world normals in the
// vertex stage, not with terrain's face coefficients. Overworld TileLightColor
// W is +1; other dimension signs remain a separate gate.
fn actor_lighting(sample: u32, normal: vec3<f32>, overlay_alpha: f32) -> vec3<f32> {
    if ((sample & (ACTOR_LIGHT_WORLD_FLAG | ACTOR_LIGHT_DIRECTIONAL_FLAG)) == 0u) { return vec3(1.0); }
    var illumination = vec3(1.0);
    if ((sample & ACTOR_LIGHT_WORLD_FLAG) != 0u) {
        illumination = actor_light_colour(sample);
    }
    let shade = (((1.0 + normal.y) * ACTOR_SHADE[0] + normal.x * normal.x * ACTOR_SHADE[1]) + normal.z * normal.z * ACTOR_SHADE[2]) + ACTOR_SHADE[3] + overlay_alpha * ACTOR_SHADE[4];
    return illumination * shade;
}

// Kept separate from the lightmap: AO shades geometry, not light coordinates.
fn light_ao_factor(level: u32) -> f32 {
    return 1.0 - f32(min(level, 4u)) * 0.2;
}

// Applies unquantized illumination before distance fog.
fn lit_colour(colour: vec3<f32>, lighting: vec3<f32>) -> vec3<f32> {
    return colour * lighting;
}

// Vanilla ordinary and emitting face coefficients.
fn face_shade(normal: vec3<f32>, emitting: bool) -> f32 {
    if normal.y < -0.5 { return select(0.5, 0.875, emitting); }
    if abs(normal.x) > 0.5 { return select(0.6, 0.9, emitting); }
    if abs(normal.z) > 0.5 { return select(0.8, 0.95, emitting); }
    return 1.0;
}

fn material_ambient_occlusion(ao: f32, flags: u32) -> f32 {
    return select(ao, 1.0, (flags & MATERIAL_DISABLE_AO_FLAG) != 0u);
}

// Vanilla coefficient of a component block's face, whose normal may leave the block axes.
fn normal_shade(normal: vec3<f32>) -> f32 {
    return length(normal * vec3(0.6, select(0.5, 1.0, normal.y > 0.0), 0.8));
}

fn material_face_shade(normal: vec3<f32>, emitting: bool, flags: u32) -> f32 {
    if (flags & MATERIAL_DISABLE_FACE_DIMMING_FLAG) != 0u { return 1.0; }
    if (flags & MATERIAL_NORMAL_DIMMING_FLAG) != 0u { return normal_shade(normal); }
    return face_shade(normal, emitting);
}

struct WorldAtmosphere {
    sun_direction_daylight: vec4<f32>, moon_direction_phase: vec4<f32>,
    sky_zenith_rain: vec4<f32>, sky_horizon_thunder: vec4<f32>,
    fog_color_start: vec4<f32>, fog_end_time: vec4<f32>,
    sunrise_band: vec4<f32>, sky_extra: vec4<f32>,
    liquid_distance: vec4<f32>, fog_gamma: vec4<f32>,
}
@group(1) @binding(1) var<uniform> world_atmosphere: WorldAtmosphere;

// Uses the same distance fade as the terrain passes after lighting and overlays.
fn world_fog_amount(position: vec3<f32>, camera: vec3<f32>) -> f32 {
    let start = world_atmosphere.fog_color_start.w;
    let end = world_atmosphere.fog_end_time.x;
    return clamp((distance(position, camera) - start) / max(end - start, 0.0001), 0.0, 1.0);
}

fn world_distance_fog(colour: vec3<f32>, position: vec3<f32>, camera: vec3<f32>) -> vec3<f32> {
    return mix(colour, world_atmosphere.fog_color_start.rgb, world_fog_amount(position, camera));
}

// Fogs gamma RGB with the colour encoded once per atmosphere upload.
fn actor_distance_fog(colour_gamma: vec3<f32>, position: vec3<f32>, camera: vec3<f32>) -> vec3<f32> {
    return mix(colour_gamma, world_atmosphere.fog_gamma.rgb, world_fog_amount(position, camera));
}

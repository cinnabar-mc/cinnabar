// Far terrain: blocky tiles beyond near terrain, pulled from packed quads and lit like a
// sky-lit terrain face.

import bevy_render::view::View;
import render::lighting::{actor_distance_fog, face_shade, terrain_light_colour, tint_to_linear};
import render::world_projection::{camera_offset_clip, section_camera_offset};

struct FarTile {
    origin_x: i32,
    origin_z: i32,
    level: u32,
    padding: u32,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> quads: array<vec2<u32>>;
@group(0) @binding(2) var<storage, read> tiles: array<FarTile>;
@group(0) @binding(3) var colours: texture_2d_array<f32>;
// Origin x, origin z and side in columns, one unused word, then one bit per near column.
@group(0) @binding(4) var<storage, read> near_columns: array<u32>;

struct VertexOutput {
    @builtin(position) @invariant position: vec4<f32>,
    @location(0) offset: vec3<f32>,
    @location(1) cell: vec2<f32>,
    @location(2) @interpolate(flat) light: vec3<f32>,
    @location(3) @interpolate(flat) layer: u32,
    @location(4) @interpolate(flat) shade: f32,
    // Coarser tiles hide per fragment over near columns: the tile origin in blocks, the
    // owning block relative to it, and whether to test at all.
    @location(5) @interpolate(flat) origin: vec2<i32>,
    @location(6) owner_block: vec2<f32>,
    @location(7) @interpolate(flat) coarse: u32,
}

fn near_column(column: vec2<i32>) -> bool {
    let origin = vec2(bitcast<i32>(near_columns[0]), bitcast<i32>(near_columns[1]));
    let side = i32(near_columns[2]);
    let local = column - origin;
    if (any(local < vec2(0)) || any(local >= vec2(side))) {
        return false;
    }
    let index = u32(local.y * side + local.x);
    return (near_columns[4u + index / 32u] & (1u << (index % 32u))) != 0u;
}

@vertex
fn far_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) slot: u32) -> VertexOutput {
    let quad = quads[vertex / 6u];
    var triangles = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    let corner = triangles[vertex % 6u];
    let tile = tiles[slot];
    let x = f32(quad.x & 127u);
    let z = f32((quad.x >> 7u) & 127u);
    let w = f32((quad.x >> 14u) & 127u);
    let l = f32((quad.x >> 21u) & 127u);
    let face = quad.x >> 28u;
    let top = f32(bitcast<i32>(quad.y << 16u) >> 16u);
    let bottom = f32(bitcast<i32>(quad.y) >> 16u);

    // Corners run counter-clockwise seen from outside; xz in cells, y in blocks.
    var corners: array<vec3<f32>, 4>;
    var normal = vec3(0.0, 1.0, 0.0);
    var owner = vec2(x, z);
    switch face {
        case FAR_TERRAIN_FACE_POSITIVE_X: {
            corners = array(vec3(x, bottom, z + l), vec3(x, bottom, z), vec3(x, top, z), vec3(x, top, z + l));
            normal = vec3(1.0, 0.0, 0.0);
            owner = vec2(x - 1.0, z);
        }
        case FAR_TERRAIN_FACE_NEGATIVE_X: {
            corners = array(vec3(x, bottom, z), vec3(x, bottom, z + l), vec3(x, top, z + l), vec3(x, top, z));
            normal = vec3(-1.0, 0.0, 0.0);
        }
        case FAR_TERRAIN_FACE_POSITIVE_Z: {
            corners = array(vec3(x, bottom, z), vec3(x + w, bottom, z), vec3(x + w, top, z), vec3(x, top, z));
            normal = vec3(0.0, 0.0, 1.0);
            owner = vec2(x, z - 1.0);
        }
        case FAR_TERRAIN_FACE_NEGATIVE_Z: {
            corners = array(vec3(x + w, bottom, z), vec3(x, bottom, z), vec3(x, top, z), vec3(x + w, top, z));
            normal = vec3(0.0, 0.0, -1.0);
        }
        default: {
            corners = array(vec3(x, top, z), vec3(x, top, z + l), vec3(x + w, top, z + l), vec3(x + w, top, z));
        }
    }
    let local = corners[corner];
    let cell_blocks = f32(1u << tile.level);
    let origin = vec2(tile.origin_x, tile.origin_z);

    var out: VertexOutput;
    // Finest quads never cross a column, so they are dropped whole over near terrain.
    let owner_block = origin + vec2<i32>(owner * cell_blocks);
    if (tile.level == 0u && near_column(vec2(owner_block.x >> 4u, owner_block.y >> 4u))) {
        out.position = vec4(0.0, 0.0, 2.0, 1.0);
        return out;
    }
    let block = vec3(local.x * cell_blocks, local.y, local.z * cell_blocks);
    out.offset = section_camera_offset(vec3(origin.x, 0, origin.y), block, view.world_position);
    out.position = camera_offset_clip(view.clip_from_world, view.world_position, out.offset);
    // Sample the cell that owns the face: walls belong to the higher cell behind them.
    out.cell = local.xz - normal.xz * 0.5;
    out.light = terrain_light_colour(vec2(0.0, 15.0));
    out.layer = slot;
    out.shade = face_shade(normal, false);
    out.origin = origin;
    out.owner_block = out.cell * cell_blocks;
    out.coarse = select(0u, 1u, tile.level > 0u);
    return out;
}

// All sixteen screen samples have a stable rank; transitions never alpha-blend depth.
fn ordered_sample(pixel: vec2<u32>) -> u32 {
    let x = pixel.x;
    let y = pixel.y;
    return ((x ^ y) & 1u) * 8u + (y & 1u) * 4u
        + (((x >> 1u) ^ (y >> 1u)) & 1u) * 2u + ((y >> 1u) & 1u);
}

struct Surface {
    colour: vec4<f32>,
    depth_rank: u32,
}

// Shared coverage and lighting for steady and transitioning pipeline variants.
fn far_surface(in: VertexOutput) -> Surface {
    if (in.coarse != 0u) {
        let block = in.origin + vec2<i32>(floor(in.owner_block));
        if (near_column(vec2(block.x >> 4u, block.y >> 4u))) {
            discard;
        }
    }
    let last = i32(FAR_TERRAIN_TILE_CELLS) - 1;
    let cell = clamp(vec2<i32>(floor(in.cell)), vec2(0), vec2(last));
    let colour = textureLoad(colours, cell, i32(in.layer), 0);
    let presentation = u32(round(colour.a * 255.0));
    let opacity = presentation & ((1u << FAR_TERRAIN_HANDOFF_DEPTH_SHIFT) - 1u);
    if (ordered_sample(vec2<u32>(in.position.xy)) >= opacity) {
        discard;
    }
    let lit = colour.rgb * in.shade * in.light;
    let fogged = actor_distance_fog(lit, in.offset, vec3(0.0));
    return Surface(tint_to_linear(vec4(fogged, 1.0)), presentation >> FAR_TERRAIN_HANDOFF_DEPTH_SHIFT);
}

@fragment
fn far_fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    return far_surface(in).colour;
}

struct HandoffOutput {
    @location(0) colour: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

// Moves a reverse-Z depth `blocks` toward the camera, stopping at the near plane. As depth is
// near / distance, this is near / (distance - blocks); zero blocks returns `depth` unchanged.
fn nearer_depth(depth: f32, near: f32, blocks: f32) -> f32 {
    return depth / max(1.0 - blocks * depth / near, depth);
}

// Only active handoffs write fragment depth. A rank puts the incoming surface just ahead of its
// coplanar predecessor, by a fixed distance so it never passes a nearer occluder.
@fragment
fn far_fragment_handoff(in: VertexOutput) -> HandoffOutput {
    let surface = far_surface(in);
    let blocks = f32(surface.depth_rank) * FAR_TERRAIN_HANDOFF_RANK_BLOCKS;
    return HandoffOutput(surface.colour, nearer_depth(in.position.z, view.clip_from_view[3].z, blocks));
}

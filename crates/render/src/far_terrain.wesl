// Far terrain: blocky tiles beyond near terrain, pulled from packed quads and lit by their
// stored sky and block light through the terrain lightmap.

import bevy_render::view::View;
import render::lighting::{actor_distance_fog, face_shade, terrain_light_colour, terrain_light_levels, tint_to_linear};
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
    @location(3) @interpolate(flat) instance: u32,
    @location(4) @interpolate(flat) shade: f32,
    // Coarser tiles hide per fragment over near columns: the tile origin in blocks, the
    // owning block relative to it, and its detail level.
    @location(5) @interpolate(flat) origin: vec2<i32>,
    @location(6) owner_block: vec2<f32>,
    @location(7) @interpolate(flat) level: u32,
    // Zero for each cell's own colour, else one past the cell whose colour is taken; a
    // translucent quad's names its cell and opacity instead.
    @location(8) @interpolate(flat) colour: u32,
}

// `far_terrain::FarQuad` unpacked: cells across, blocks up.
struct FarQuad {
    face: u32,
    cell: vec2<u32>,
    run: u32,
    // Cells along Z of a level face; unused by sides.
    across: u32,
    top: i32,
    // Unused by level faces.
    bottom: i32,
    light: u32,
    colour: u32,
}

fn far_quad(words: vec2<u32>) -> FarQuad {
    let cell_mask = (1u << FAR_TERRAIN_QUAD_CELL_BITS) - 1u;
    let face_shift = 3u * FAR_TERRAIN_QUAD_CELL_BITS;
    let height_mask = (1u << FAR_TERRAIN_QUAD_HEIGHT_BITS) - 1u;
    // Shifting a field to the top and back extends its sign.
    let unused = 32u - FAR_TERRAIN_QUAD_HEIGHT_BITS;
    var quad: FarQuad;
    quad.cell = vec2(words.x & cell_mask, (words.x >> FAR_TERRAIN_QUAD_CELL_BITS) & cell_mask);
    quad.run = ((words.x >> (2u * FAR_TERRAIN_QUAD_CELL_BITS)) & cell_mask) + 1u;
    quad.face = (words.x >> face_shift) & ((1u << FAR_TERRAIN_QUAD_FACE_BITS) - 1u);
    quad.colour = words.x >> (face_shift + FAR_TERRAIN_QUAD_FACE_BITS);
    quad.top = bitcast<i32>(words.y << unused) >> unused;
    quad.bottom = bitcast<i32>(words.y << (unused - FAR_TERRAIN_QUAD_HEIGHT_BITS)) >> unused;
    quad.across = ((words.y >> FAR_TERRAIN_QUAD_HEIGHT_BITS) & height_mask) + 1u;
    quad.light = words.y >> (2u * FAR_TERRAIN_QUAD_HEIGHT_BITS);
    return quad;
}

fn far_normal(face: u32) -> vec3<f32> {
    var normal = vec3(0.0, 1.0, 0.0);
    switch face {
        case FAR_TERRAIN_FACE_POSITIVE_X: { normal = vec3(1.0, 0.0, 0.0); }
        case FAR_TERRAIN_FACE_NEGATIVE_X: { normal = vec3(-1.0, 0.0, 0.0); }
        case FAR_TERRAIN_FACE_POSITIVE_Z: { normal = vec3(0.0, 0.0, 1.0); }
        case FAR_TERRAIN_FACE_NEGATIVE_Z: { normal = vec3(0.0, 0.0, -1.0); }
        case FAR_TERRAIN_FACE_DOWN: { normal = vec3(0.0, -1.0, 0.0); }
        default: {}
    }
    return normal;
}

// Corners run counter-clockwise seen from outside; xz in cells, y in blocks.
fn far_corner(quad: FarQuad, corner: u32) -> vec3<f32> {
    let low = vec2<f32>(quad.cell);
    let along = low + vec2(f32(quad.run));
    let top = f32(quad.top);
    let bottom = f32(quad.bottom);
    var corners: array<vec3<f32>, 4>;
    switch quad.face {
        case FAR_TERRAIN_FACE_POSITIVE_X: {
            let x = low.x + 1.0;
            corners = array(vec3(x, bottom, along.y), vec3(x, bottom, low.y), vec3(x, top, low.y), vec3(x, top, along.y));
        }
        case FAR_TERRAIN_FACE_NEGATIVE_X: {
            corners = array(vec3(low.x, bottom, low.y), vec3(low.x, bottom, along.y), vec3(low.x, top, along.y), vec3(low.x, top, low.y));
        }
        case FAR_TERRAIN_FACE_POSITIVE_Z: {
            let z = low.y + 1.0;
            corners = array(vec3(low.x, bottom, z), vec3(along.x, bottom, z), vec3(along.x, top, z), vec3(low.x, top, z));
        }
        case FAR_TERRAIN_FACE_NEGATIVE_Z: {
            corners = array(vec3(along.x, bottom, low.y), vec3(low.x, bottom, low.y), vec3(low.x, top, low.y), vec3(along.x, top, low.y));
        }
        case FAR_TERRAIN_FACE_DOWN: {
            let z = low.y + f32(quad.across);
            corners = array(vec3(low.x, top, low.y), vec3(along.x, top, low.y), vec3(along.x, top, z), vec3(low.x, top, z));
        }
        default: {
            let z = low.y + f32(quad.across);
            corners = array(vec3(low.x, top, low.y), vec3(low.x, top, z), vec3(along.x, top, z), vec3(along.x, top, low.y));
        }
    }
    return corners[corner];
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
fn far_vertex(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> VertexOutput {
    let quad = far_quad(quads[vertex / 6u]);
    var triangles = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    let corner = triangles[vertex % 6u];
    let tile = tiles[instance >> 1u];
    let normal = far_normal(quad.face);
    let local = far_corner(quad, corner);
    let cell_blocks = f32(1u << tile.level);
    let origin = vec2(tile.origin_x, tile.origin_z);

    var out: VertexOutput;
    // Finest quads never cross a column, so they are dropped whole over near terrain.
    let owner_block = origin + vec2<i32>(quad.cell << vec2(tile.level));
    if (tile.level == 0u && near_column(vec2(owner_block.x >> 4u, owner_block.y >> 4u))) {
        out.position = vec4(0.0, 0.0, 2.0, 1.0);
        return out;
    }
    let block = vec3(local.x * cell_blocks, local.y, local.z * cell_blocks);
    out.offset = section_camera_offset(vec3(origin.x, 0, origin.y), block, view.world_position);
    out.position = camera_offset_clip(view.clip_from_world, view.clip_from_view[3], out.offset);
    // Sample the cell that owns the face: sides belong to the cell behind them.
    out.cell = local.xz - normal.xz * 0.5;
    out.light = terrain_light_colour(terrain_light_levels(quad.light));
    out.instance = instance;
    out.shade = face_shade(normal, false);
    out.origin = origin;
    out.owner_block = out.cell * cell_blocks;
    out.level = tile.level;
    out.colour = quad.colour;
    return out;
}

// All sixteen screen samples have a stable rank; transitions never alpha-blend depth.
fn ordered_sample(pixel: vec2<u32>) -> u32 {
    let x = pixel.x;
    let y = pixel.y;
    return ((x ^ y) & 1u) * 8u + (y & 1u) * 4u
        + (((x >> 1u) ^ (y >> 1u)) & 1u) * 2u + ((y >> 1u) & 1u);
}

// Samples a tile's solid surfaces draw. A yielding tile stays whole under its successor.
fn solid_samples(presentation: u32) -> u32 {
    let samples = presentation & ((1u << FAR_TERRAIN_HANDOFF_DEPTH_SHIFT) - 1u);
    return select(samples, FAR_TERRAIN_HANDOFF_STEPS, (presentation & FAR_TERRAIN_HANDOFF_YIELDS) != 0u);
}

// Whether a tile's translucent surfaces draw a sample. Blending shows every drawer, so each
// sample has one: near terrain while it still draws, else the successor of a yielding tile in
// the samples it has reached.
fn draws_translucent(presentation: u32, sample: u32) -> bool {
    if ((presentation & FAR_TERRAIN_HANDOFF_OVER_NEAR) != 0u) {
        return false;
    }
    let samples = presentation & ((1u << FAR_TERRAIN_HANDOFF_DEPTH_SHIFT) - 1u);
    return (sample < samples) != ((presentation & FAR_TERRAIN_HANDOFF_YIELDS) != 0u);
}

fn depth_rank(presentation: u32) -> u32 {
    return (presentation & (FAR_TERRAIN_HANDOFF_YIELDS - 1u)) >> FAR_TERRAIN_HANDOFF_DEPTH_SHIFT;
}

// The cell a translucent quad takes its colour from.
fn translucent_cell(code: u32) -> u32 {
    return code & ((1u << FAR_TERRAIN_QUAD_TRANSLUCENT_CELL_BITS) - 1u);
}

fn translucent_opacity(code: u32) -> f32 {
    let step = code >> FAR_TERRAIN_QUAD_TRANSLUCENT_CELL_BITS;
    return f32(step + 1u) / f32(1u << FAR_TERRAIN_QUAD_OPACITY_BITS);
}

fn cell_at(index: u32) -> vec2<i32> {
    return vec2<i32>(vec2(index % FAR_TERRAIN_TILE_CELLS, index / FAR_TERRAIN_TILE_CELLS));
}

fn drawn_cell(in: VertexOutput) -> vec2<i32> {
    let last = i32(FAR_TERRAIN_TILE_CELLS) - 1;
    return clamp(vec2<i32>(floor(in.cell)), vec2(0), vec2(last));
}

// Texture position and channel of the column byte after the colour rows.
fn presentation_address(cell: vec2<i32>, level: u32) -> vec3<i32> {
    let column = (vec2<u32>(cell) << vec2(level)) >> vec2(4u);
    let side = (FAR_TERRAIN_TILE_CELLS << level) >> 4u;
    let index = column.y * side + column.x;
    let pos = cell_at(index / 4u) + vec2(0, i32(FAR_TERRAIN_TILE_CELLS));
    return vec3(pos, i32(index % 4u));
}

// A merged face can borrow another cell's colour. Its drawn column owns the handoff.
fn far_presentation(in: VertexOutput, cell: vec2<i32>) -> u32 {
    if (in.level != 0u) {
        let block = in.origin + vec2<i32>(floor(in.owner_block));
        if (near_column(vec2(block.x >> 4u, block.y >> 4u))) {
            discard;
        }
    }
    if ((in.instance & 1u) == 0u) {
        return FAR_TERRAIN_HANDOFF_STEPS;
    }
    let at = presentation_address(cell, in.level);
    let codes = textureLoad(colours, at.xy, i32(in.instance >> 1u), 0);
    return u32(round(codes[at.z] * 255.0));
}

fn far_colour(in: VertexOutput, rgb: vec3<f32>) -> vec3<f32> {
    let lit = rgb * in.shade * in.light;
    return actor_distance_fog(lit, in.offset, vec3(0.0));
}

fn solid_cell(in: VertexOutput, cell: vec2<i32>) -> vec2<i32> {
    return select(cell_at(in.colour - 1u), cell, in.colour == 0u);
}

@fragment
fn far_fragment_solid(in: VertexOutput) -> @location(0) vec4<f32> {
    let cell = solid_cell(in, drawn_cell(in));
    let rgb = textureLoad(colours, cell, i32(in.instance >> 1u), 0).rgb;
    return tint_to_linear(vec4(far_colour(in, rgb), 1.0));
}

struct Surface {
    colour: vec4<f32>,
    depth_rank: u32,
}

// Shared coverage and lighting for steady and transitioning pipeline variants.
fn far_surface(in: VertexOutput) -> Surface {
    let cell = drawn_cell(in);
    let presentation = far_presentation(in, cell);
    if (ordered_sample(vec2<u32>(in.position.xy)) >= solid_samples(presentation)) {
        discard;
    }
    let rgb = textureLoad(colours, solid_cell(in, cell), i32(in.instance >> 1u), 0).rgb;
    return Surface(tint_to_linear(vec4(far_colour(in, rgb), 1.0)), depth_rank(presentation));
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

// Water, ice and glass over the finished solid terrain, in gamma. Background and surface take
// the same fog, so blending keeps it applied once.
fn far_translucent(in: VertexOutput) -> vec4<f32> {
    let cell = drawn_cell(in);
    let presentation = far_presentation(in, cell);
    if (!draws_translucent(presentation, ordered_sample(vec2<u32>(in.position.xy)))) {
        discard;
    }
    let rgb = textureLoad(colours, cell_at(translucent_cell(in.colour)), i32(in.instance >> 1u), 0).rgb;
    return vec4(far_colour(in, rgb), translucent_opacity(in.colour));
}

// Blends encoded colour, as near water does in ordinary views.
@fragment
fn far_fragment_translucent_gamma(in: VertexOutput) -> @location(0) vec4<f32> {
    return far_translucent(in);
}

@fragment
fn far_fragment_translucent(in: VertexOutput) -> @location(0) vec4<f32> {
    return tint_to_linear(far_translucent(in));
}

// Terrain cull: frustum, opaque fog, enabled bit, current-frame occlusion and facing runs into
// compacted, rank-ordered indirect args. `count` decides, `scan` offsets workgroups, `emit` writes.
// Ranks follow the CPU's nearest-first slot order, so early depth rejects farther terrain.
// `cull_occlusion` instead writes one occluded bit per slot for CPU readback.
//
// Commands never rely on the vertex_index or instance_index builtins seeing their base vertex
// or first instance; DX12 count draws drop both. Each command's base vertex instead addresses
// its own four `draw_offsets` entries, which vertex fetch offsets on every backend, and those
// entries carry the record's base vertex plus corner and the run's first instance.

const WORKGROUP: u32 = CULL_WORKGROUP;
const SIDE: i32 = CULL_SIDE;
const HIZ_PADDING: f32 = CULL_HIZ_PADDING;
const PIXEL_PADDING: f32 = CULL_PIXEL_PADDING;
const RELATIVE_SLACK: f32 = CULL_RELATIVE_SLACK;
const ABSOLUTE_SLACK: f32 = CULL_ABSOLUTE_SLACK;
const BOUNDS_BIAS: i32 = 128;
const PHASE_LATE: u32 = 1u;
const OCCLUSION_RASTER: u32 = CULL_OCCLUSION_RASTER;
const OCCLUSION_ORDERED_FALLBACK: u32 = CULL_OCCLUSION_ORDERED_FALLBACK;
const HISTORY_VISIBLE: u32 = CULL_HISTORY_VISIBLE;
const HISTORY_RASTER_VISIBLE: u32 = CULL_HISTORY_RASTER_VISIBLE;
const DECISION_DRAWS: u32 = CULL_DECISION_DRAWS;
const DECISION_CANDIDATE: u32 = CULL_DECISION_CANDIDATE;
const DECISION_HIDDEN: u32 = CULL_DECISION_HIDDEN;
const DECISION_SOLID_MASK: u32 = CULL_DECISION_SOLID_MASK;
const DECISION_CUTOUT_SHIFT: u32 = CULL_DECISION_CUTOUT_SHIFT;
const DECISION_MODEL_SHIFT: u32 = CULL_DECISION_MODEL_SHIFT;
const DECISION_LIQUID_SHIFT: u32 = CULL_DECISION_LIQUID_SHIFT;
const OCCLUSION_WORDS: u32 = WORKGROUP / 32u;

// Scalar origin fields keep the record free of packed vec3 storage.
struct CullRecord {
    origin_x: i32,
    origin_y: i32,
    origin_z: i32,
    base_vertex: i32,
    bounds_min: u32,
    bounds_max: u32,
    cube_start: u32,
    cube_end: u32,
    solid_ends: array<u32, 3>,
    model_start: u32,
    model_count: u32,
    liquid_start: u32,
    liquid_count: u32,
    live: u32,
}

struct CullView {
    planes: array<vec4<f32>, 5>,
    clip_from_rel: mat4x4<f32>,
    // Integer eye; w bit 0 keeps all faces, bits 1..3 flag a fractional eye per axis.
    camera: vec4<i32>,
    viewport: vec4<f32>,
    // Depth width, height, pyramid mips, occlusion selector (off, Hi-Z or raster).
    depth: vec4<u32>,
    // Slot count, group count, phase, first count index.
    params: vec4<u32>,
    regions: vec4<u32>,
    index_counts: vec4<u32>,
    // Commands each stream region holds. Count draws are not validated, so nothing past it
    // is written or counted even if a slot count ever outruns the storage.
    region_draws: vec4<u32>,
    // x: word of `enabled` where the slot visited at each rank begins, after the slot bits.
    order: vec4<u32>,
    // Eye and distance past which terrain is pure fog; a zero distance culls nothing.
    fog: vec4<f32>,
    // x: highest top of a box with only fog colour behind it.
    fog_limit: vec4<f32>,
}

@group(0) @binding(0) var<uniform> view: CullView;
@group(0) @binding(1) var<storage, read> records: array<CullRecord>;
// Slot enabled bits, then from `view.order.x` the slot visited at each rank. Sharing one
// binding keeps the kernels inside the default eight storage buffers per stage.
@group(0) @binding(2) var<storage, read> enabled: array<u32>;
@group(0) @binding(3) var<storage, read_write> history: array<u32>;
@group(0) @binding(4) var<storage, read_write> record_draws: array<u32>;
@group(0) @binding(5) var<storage, read_write> group_sums: array<vec4<u32>>;
@group(0) @binding(6) var<storage, read_write> args: array<u32>;
@group(0) @binding(7) var<storage, read_write> draw_counts: array<u32>;
@group(0) @binding(8) var hiz: texture_2d<f32>;
@group(0) @binding(9) var<storage, read_write> occluded: array<u32>;
@group(0) @binding(10) var<storage, read_write> draw_offsets: array<vec2<u32>>;

var<workgroup> sums: array<vec4<u32>, WORKGROUP>;
var<workgroup> occluded_bits: array<atomic<u32>, OCCLUSION_WORDS>;

fn record_origin(record: CullRecord) -> vec3<i32> {
    return vec3(record.origin_x, record.origin_y, record.origin_z);
}

fn slot_enabled(slot: u32) -> bool {
    return ((enabled[slot >> 5u] >> (slot & 31u)) & 1u) != 0u;
}

// The record slot the count and emit kernels visit at `rank`.
fn ranked_slot(rank: u32, stream: u32) -> u32 {
    let other = stream >= 2u && view.depth.w >= OCCLUSION_RASTER;
    return enabled[select(view.order.x, view.order.y, other) + rank];
}

// Bevy's sphere then box test on the sub-chunk box, with slack so it never culls more.
fn in_frustum(origin: vec3<i32>) -> bool {
    let half = f32(SIDE) * 0.5;
    let center = vec3<f32>(origin) + vec3(half);
    let radius = length(vec3(half));
    for (var i = 0u; i < 5u; i++) {
        let plane = view.planes[i];
        let distance = dot(plane.xyz, center) + plane.w;
        let slack = RELATIVE_SLACK * (abs(plane.w) + dot(abs(plane.xyz * center), vec3(1.0)))
            + ABSOLUTE_SLACK;
        let extent = dot(abs(plane.xyz), vec3(half));
        if (distance + radius <= -slack || distance + extent <= -slack) {
            return false;
        }
    }
    return true;
}

fn unpack_bound(word: u32) -> vec3<f32> {
    return vec3<f32>(vec3<i32>(
        i32(word & 0xffu),
        i32((word >> 8u) & 0xffu),
        i32((word >> 16u) & 0xffu),
    ) - vec3(BOUNDS_BIAS));
}

// Whether opaque fog hides every point the record draws, as `CullFog::hides` decides.
fn fogged_out(record: CullRecord) -> bool {
    if (view.fog.w <= 0.0) {
        return false;
    }
    let origin = vec3<f32>(record_origin(record));
    let low = origin + unpack_bound(record.bounds_min);
    let high = origin + unpack_bound(record.bounds_max);
    let gap = max(max(low - view.fog.xyz, view.fog.xyz - high), vec3(0.0));
    return high.y <= view.fog_limit.x && dot(gap, gap) > view.fog.w * view.fog.w;
}

// Visible unless every point of the padded box lies behind the farthest pyramid depth it covers.
// `strict` also keeps a box reaching past the viewport, whose hidden part this depth never saw.
fn hiz_test(record: CullRecord, strict: bool) -> bool {
    if (view.depth.w == 0u) {
        return true;
    }
    let low = unpack_bound(record.bounds_min) - vec3(HIZ_PADDING);
    let high = unpack_bound(record.bounds_max) + vec3(HIZ_PADDING);
    let base = vec3<f32>(record_origin(record) - view.camera.xyz);
    var ndc_min = vec2(1.0e30);
    var ndc_max = vec2(-1.0e30);
    var nearest = 0.0;
    for (var corner = 0u; corner < 8u; corner++) {
        let pick = vec3((corner & 1u) != 0u, (corner & 2u) != 0u, (corner & 4u) != 0u);
        let clip = view.clip_from_rel * vec4(base + select(low, high, pick), 1.0);
        if (!(clip.w > 1.0e-4)) {
            return true;
        }
        let ndc = clip.xyz / clip.w;
        ndc_min = min(ndc_min, ndc.xy);
        ndc_max = max(ndc_max, ndc.xy);
        nearest = max(nearest, ndc.z);
    }
    if (strict && (any(ndc_min < vec2(-1.0)) || any(ndc_max > vec2(1.0)))) {
        return true;
    }
    let lo = clamp(ndc_min, vec2(-1.0), vec2(1.0));
    let hi = clamp(ndc_max, vec2(-1.0), vec2(1.0));
    let vp = view.viewport;
    let left = vp.x + (lo.x * 0.5 + 0.5) * vp.z;
    let right = vp.x + (hi.x * 0.5 + 0.5) * vp.z;
    let top = vp.y + (0.5 - hi.y * 0.5) * vp.w;
    let bottom = vp.y + (0.5 - lo.y * 0.5) * vp.w;
    let limit = vec2<f32>(view.depth.xy) - vec2(1.0);
    // One extra pixel each side absorbs rasteriser rounding.
    let p0 = vec2<u32>(clamp(floor(vec2(left, top)) - vec2(PIXEL_PADDING), vec2(0.0), limit));
    let p1 = vec2<u32>(clamp(floor(vec2(right, bottom)) + vec2(PIXEL_PADDING), vec2(0.0), limit));
    // The finest level where the rectangle spans at most 4x4 texels.
    var level = 0u;
    loop {
        let shift = level + 1u;
        let span = (p1 >> vec2(shift)) - (p0 >> vec2(shift));
        if ((span.x <= 3u && span.y <= 3u) || level + 1u >= view.depth.z) {
            break;
        }
        level++;
    }
    let shift = level + 1u;
    let last = textureDimensions(hiz, level) - vec2(1u);
    let t0 = min(p0 >> vec2(shift), last);
    let t1 = min(p1 >> vec2(shift), last);
    var farthest = 1.0;
    for (var y = t0.y; y <= t1.y; y++) {
        for (var x = t0.x; x <= t1.x; x++) {
            farthest = min(farthest, textureLoad(hiz, vec2(x, y), i32(level)).r);
        }
    }
    return nearest >= farthest;
}

fn hiz_visible(record: CullRecord) -> bool {
    return hiz_test(record, false);
}

fn facing_mask(origin: vec3<i32>) -> u32 {
    let flags = u32(view.camera.w);
    if ((flags & 1u) != 0u) {
        return 0x3fu;
    }
    var mask = 0u;
    for (var axis = 0u; axis < 3u; axis++) {
        let eye = view.camera[axis];
        let low = origin[axis];
        if (eye < low + SIDE) {
            mask |= 1u << (2u * axis);
        }
        if (eye > low || (eye == low && ((flags >> (axis + 1u)) & 1u) != 0u)) {
            mask |= 1u << (2u * axis + 1u);
        }
    }
    return mask;
}

fn solid_end(record: CullRecord, slot: u32) -> u32 {
    return (record.solid_ends[slot / 2u] >> (16u * (slot % 2u))) & 0xffffu;
}

fn solid_slot_face(slot: u32) -> u32 {
    return select(2u * (slot - 3u) + 1u, 2u * slot, slot < 3u);
}

// Counts merged facing runs, writing their args from `base` when `write` is set.
fn solid_runs(record: CullRecord, write: bool, base: u32) -> u32 {
    if (record.cube_start == record.cube_end) {
        return 0u;
    }
    let facing = facing_mask(record_origin(record));
    var runs = 0u;
    var run_start = 0u;
    var run_end = 0u;
    var open = false;
    for (var slot = 0u; slot < 6u; slot++) {
        var start = 0u;
        if (slot != 0u) {
            start = solid_end(record, slot - 1u);
        }
        let end = solid_end(record, slot);
        if ((facing & (1u << solid_slot_face(slot))) == 0u || start == end) {
            continue;
        }
        if (open && run_end == start) {
            run_end = end;
            continue;
        }
        if (open) {
            if (write) {
                write_args(base + runs, 0u, record, record.cube_start + run_start, run_end - run_start);
            }
            runs++;
        }
        run_start = start;
        run_end = end;
        open = true;
    }
    if (open) {
        if (write) {
            write_args(base + runs, 0u, record, record.cube_start + run_start, run_end - run_start);
        }
        runs++;
    }
    return runs;
}

fn write_args(index: u32, stream: u32, record: CullRecord, first: u32, count: u32) {
    if (index >= view.region_draws[stream]) {
        return;
    }
    let draw = view.regions[stream] / 5u + index;
    let word = draw * 5u;
    args[word] = view.index_counts[stream];
    args[word + 1u] = count;
    args[word + 2u] = 0u;
    args[word + 3u] = draw * 4u;
    args[word + 4u] = 0u;
    let base_vertex = bitcast<u32>(record.base_vertex);
    for (var corner = 0u; corner < 4u; corner++) {
        draw_offsets[draw * 4u + corner] = vec2(base_vertex + corner, first);
    }
}

fn cutout_range(record: CullRecord) -> vec2<u32> {
    if (record.cube_start == record.cube_end) {
        return vec2(0u);
    }
    let first = record.cube_start + solid_end(record, 5u);
    return vec2(first, record.cube_end - first);
}

fn unpack_draws(draws: u32) -> vec4<u32> {
    return vec4(draws & DECISION_SOLID_MASK,
        (draws >> DECISION_CUTOUT_SHIFT) & 1u,
        (draws >> DECISION_MODEL_SHIFT) & 1u,
        (draws >> DECISION_LIQUID_SHIFT) & 1u);
}

fn record_decision(slot: u32) -> u32 {
    let record = records[slot];
    let late = view.params.z == PHASE_LATE;
    let visible = record.live != 0u && slot_enabled(slot) && in_frustum(record_origin(record))
        && !fogged_out(record);
    var draw = false;
    var feedback = 0u;
    if (late) {
        var tested = false;
        if (view.depth.w >= OCCLUSION_RASTER) {
            tested = view.depth.w == OCCLUSION_ORDERED_FALLBACK || (history[slot] & HISTORY_RASTER_VISIBLE) != 0u;
        } else {
            // Rejected slots still clear their history, but need no box projection or depth reads.
            tested = visible && hiz_visible(record);
        }
        let kept = visible && tested;
        if (view.depth.w >= OCCLUSION_RASTER) {
            // Depth is prepared early, but colour retains the complete original stream order.
            draw = kept;
        } else {
            draw = kept && (history[slot] & HISTORY_VISIBLE) == 0u;
            history[slot] = u32(kept);
        }
        feedback = select(0u, DECISION_CANDIDATE, visible)
            | select(0u, DECISION_HIDDEN, visible && !kept);
    } else {
        let bit = select(HISTORY_VISIBLE, HISTORY_RASTER_VISIBLE, view.depth.w >= OCCLUSION_RASTER);
        draw = visible && (history[slot] & bit) != 0u;
    }
    if (!draw) {
        return feedback;
    }
    let solid = solid_runs(record, false, 0u);
    let cutout = u32(cutout_range(record).y != 0u);
    let model = u32(record.model_count != 0u);
    let liquid = u32(record.liquid_count != 0u);
    return solid | (cutout << DECISION_CUTOUT_SHIFT)
        | (model << DECISION_MODEL_SHIFT) | (liquid << DECISION_LIQUID_SHIFT) | feedback;
}

// All lanes reach every barrier. Only the first `width` prefixes are consumed.
fn inclusive_scan(lid: u32, width: u32) {
    for (var step = 1u; step < width; step <<= 1u) {
        var value = sums[lid];
        if (lid >= step) {
            value += sums[lid - step];
        }
        workgroupBarrier();
        sums[lid] = value;
        workgroupBarrier();
    }
}

// Publish the same bounded counts whether one or many groups supplied the totals.
fn publish_counts(counts: vec4<u32>) {
    let total = min(counts, view.region_draws);
    let first = view.params.w;
    draw_counts[first] = total.x;
    draw_counts[first + 1u] = total.y;
    draw_counts[first + 2u] = total.z;
    draw_counts[first + 3u] = total.w;
}

@compute @workgroup_size(WORKGROUP)
fn cull_count(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    var draws = 0u;
    if (gid.x < view.params.x) {
        if (gid.x < view.order.z) {
            draws = record_decision(ranked_slot(gid.x, 0u));
            if (view.depth.w >= OCCLUSION_RASTER) {
                if (view.params.z == PHASE_LATE) {
                    let other = record_decision(ranked_slot(gid.x, 2u));
                    let cube_bits = (1u << DECISION_MODEL_SHIFT) - 1u;
                    draws = (draws & cube_bits) | (other & ~cube_bits);
                } else {
                    draws &= DECISION_SOLID_MASK;
                }
            }
        }
        record_draws[gid.x] = draws;
    }
    sums[lid] = unpack_draws(draws);
    workgroupBarrier();
    for (var stride = WORKGROUP / 2u; stride > 0u; stride >>= 1u) {
        if (lid < stride) {
            sums[lid] += sums[lid + stride];
        }
        workgroupBarrier();
    }
    if (lid == 0u) {
        if (view.params.y == 1u) {
            // A single group's exclusive offset is zero. It needs no scan dispatch.
            group_sums[0] = vec4(0u);
            publish_counts(sums[0]);
        } else {
            group_sums[wid.x] = sums[0];
        }
    }
}

// One workgroup turns group totals into exclusive offsets and publishes the draw counts.
@compute @workgroup_size(WORKGROUP)
fn cull_scan(@builtin(local_invocation_index) lid: u32) {
    let groups = view.params.y;
    let per = (groups + WORKGROUP - 1u) / WORKGROUP;
    let begin = min(lid * per, groups);
    let end = min(begin + per, groups);
    var local = vec4(0u);
    for (var group = begin; group < end; group++) {
        local += group_sums[group];
    }
    sums[lid] = local;
    workgroupBarrier();
    // Keep one zero lane for empty views so stale draw counts are reset.
    let width = clamp(groups, 1u, WORKGROUP);
    inclusive_scan(lid, width);
    var running = sums[lid] - local;
    for (var group = begin; group < end; group++) {
        let total = group_sums[group];
        group_sums[group] = running;
        running += total;
    }
    if (lid == width - 1u) {
        publish_counts(sums[lid]);
    }
}

@compute @workgroup_size(WORKGROUP)
fn cull_emit(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    var draws = 0u;
    if (gid.x < view.params.x) {
        draws = record_draws[gid.x];
    }
    let mine = unpack_draws(draws);
    sums[lid] = mine;
    workgroupBarrier();
    inclusive_scan(lid, WORKGROUP);
    if ((draws & DECISION_DRAWS) == 0u) {
        return;
    }
    let offset = group_sums[wid.x] + sums[lid] - mine;
    let record = records[ranked_slot(gid.x, 0u)];
    if (mine.x != 0u) {
        solid_runs(record, true, offset.x);
    }
    if (mine.y != 0u) {
        let cutout = cutout_range(record);
        write_args(offset.y, 1u, record, cutout.x, cutout.y);
    }
    let other = records[ranked_slot(gid.x, 2u)];
    if (mine.z != 0u) {
        write_args(offset.z, 2u, other, other.model_start, other.model_count);
    }
    if (mine.w != 0u) {
        write_args(offset.w, 3u, other, other.liquid_start, other.liquid_count);
    }
}

// Bit `slot` set when the live record is wholly on screen and behind this frame's pyramid.
@compute @workgroup_size(WORKGROUP)
fn cull_occlusion(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) lid: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    if (lid < OCCLUSION_WORDS) {
        atomicStore(&occluded_bits[lid], 0u);
    }
    workgroupBarrier();
    if (gid.x < view.params.x) {
        let record = records[gid.x];
        if (record.live != 0u && !hiz_test(record, true)) {
            atomicOr(&occluded_bits[lid / 32u], 1u << (lid % 32u));
        }
    }
    workgroupBarrier();
    let word = wid.x * OCCLUSION_WORDS + lid;
    if (lid < OCCLUSION_WORDS && word < arrayLength(&occluded)) {
        occluded[word] = atomicLoad(&occluded_bits[lid]);
    }
}

//! Recording a frame's actor geometry: planning, the skinning dispatches and the draws.

use std::collections::HashMap;
use std::sync::Arc;

use wgpu::{CommandEncoder, Device, Queue, TextureView};

use super::ActorSources;
use super::skin::{self, SKIN_PARAMS_BYTES, SKIN_WORKGROUP_SIZE, SkinJob, SkinParams};
use super::view::{BindingKey, Dispatch, NeutralTextures, Slot, ViewActors};
use crate::shaderpack::draws::DrawKind;
use crate::shaderpack::frame_geometry::ActiveGeometryPass;
use crate::shaderpack::geometry::{CONSTANT_VERTEX_BUFFER, GEOMETRY_VERTEX_BUFFER};
use crate::shaderpack::passes::ViewState;
use crate::shaderpack::targets::{
    AtlasViews, draw_reads, draws_into_geometry_depth, exchanged_by, pass_bind_groups,
};

/// Compute dispatch dimension limit.
pub(super) const MAX_WORKGROUPS: u32 = 65_535;

/// Per-view storage for matching this frame's requests to existing draw slots.
#[derive(Default)]
pub(super) struct SlotScratch {
    pending: HashMap<(DrawKind, BindingKey), u32>,
    free: HashMap<DrawKind, Vec<u32>>,
    next: HashMap<DrawKind, u32>,
}

/// Reserves matching bindings before recycling slots. Duplicates need distinct uniform copies.
pub(super) fn assign_slots(
    requests: impl Iterator<Item = (DrawKind, Option<BindingKey>)>,
    held: impl Iterator<Item = (DrawKind, u32, Option<BindingKey>)>,
    assigned: &mut Vec<u32>,
    scratch: &mut SlotScratch,
) {
    let SlotScratch {
        pending,
        free,
        next,
    } = scratch;
    next.clear();
    for slots in free.values_mut() {
        slots.clear();
    }
    assigned.clear();
    // While matching, each entry links to the previous request for this artwork.
    for (kind, key) in requests {
        let previous = key.and_then(|key| pending.insert((kind, key), assigned.len() as u32));
        assigned.push(previous.unwrap_or(u32::MAX));
    }
    for (kind, slot, key) in held {
        next.insert(kind, slot + 1);
        if let Some(head) = key.and_then(|key| pending.get_mut(&(kind, key)))
            && *head != u32::MAX
        {
            *head = std::mem::replace(&mut assigned[*head as usize], slot);
        } else {
            free.entry(kind).or_default().push(slot);
        }
    }
    for ((kind, _), mut head) in pending.drain() {
        while head != u32::MAX {
            let slot = free.get_mut(&kind).and_then(Vec::pop).unwrap_or_else(|| {
                let next = next.entry(kind).or_default();
                let slot = *next;
                *next += 1;
                slot
            });
            head = std::mem::replace(&mut assigned[head as usize], slot);
        }
    }
}

/// Plans, uploads and skins this frame's actor geometry for `state`'s view, and updates the
/// draws' uniforms and bind groups. Draw uniforms must have been written for this frame.
pub(crate) fn prepare(
    device: &Device,
    queue: &Queue,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    sources: &ActorSources<'_>,
) {
    let pack = Arc::clone(&state.pack);
    let ViewState {
        actors,
        targets,
        bindings,
        ..
    } = state;
    actors.begin();
    if actors.allocation_failed {
        return;
    }
    let Some(kernels) = sources.kernels else {
        return;
    };
    let drawn = |kind: DrawKind| pack.draws.iter().any(|d| d.kind == kind);
    if !DrawKind::ALL
        .into_iter()
        .any(|kind| kind.actor() && drawn(kind))
    {
        return;
    }
    let mut output = 0u64;
    if let Some(source) = sources.actors {
        actors.plan_rig(source, false, sources, &drawn, &mut output);
    }
    if let Some(source) = sources.hand {
        actors.plan_rig(source, true, sources, &drawn, &mut output);
    }
    if let Some(source) = &sources.block_entities {
        actors.plan_block_entities(source, &drawn, &mut output);
    }
    actors.retire_unused();
    if output == 0 {
        actors.draws.clear();
        return;
    }
    if skin(device, queue, encoder, actors, sources, kernels, output).is_none() {
        actors.allocation_failed = true;
        actors.draws.clear();
        actors.jobs.clear();
        actors.dispatches.clear();
        return;
    }
    actors.replaces_actors = sources.actors.is_some();
    actors.replaces_hand = sources.hand.is_some();
    actors.replaces_blocks = sources.block_entities.is_some();
    let neutral = actors
        .neutral
        .get_or_insert_with(|| NeutralTextures::new(device, queue));
    assign_slots(
        actors.draws.iter().map(|draw| {
            let key = actors
                .views
                .get(&draw.texture)
                .map(|view| (draw.texture, view.generation));
            (draw.kind, key)
        }),
        actors.slots.iter().flat_map(|(&kind, slots)| {
            slots
                .iter()
                .enumerate()
                .map(move |(index, slot)| (kind, index as u32, slot.texture))
        }),
        &mut actors.slot_of,
        &mut actors.slot_scratch,
    );
    for (draw, &slot_index) in actors.draws.iter().zip(&actors.slot_of) {
        let Some(view) = actors.views.get(&draw.texture) else {
            continue;
        };
        let Some(index) = pack.draws.iter().position(|d| d.kind == draw.kind) else {
            continue;
        };
        let geometry = &pack.draws[index];
        let program = &pack.programs[geometry.program];
        let slots = actors.slots.entry(draw.kind).or_default();
        while slots.len() <= slot_index as usize {
            let size = program
                .reflection
                .uniforms
                .as_ref()
                .map_or(16, |block| u64::from(block.size));
            slots.push(Slot {
                uniforms: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("shader pack {} actor uniforms", program.name)),
                    size: size.max(16).next_multiple_of(16),
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                uploaded: Vec::new(),
                texture: None,
                groups: Default::default(),
            });
        }
        let slot = &mut slots[slot_index as usize];
        if let Some(block) = &program.reflection.uniforms {
            actors.scratch.clone_from(&bindings.draws[index].base);
            actors.scratch.resize(block.size as usize, 0);
            pack.uniform_plans.draws[index].patch(&draw.values.uniforms(), &mut actors.scratch);
            if slot.uploaded != actors.scratch {
                queue.write_buffer(&slot.uniforms, 0, &actors.scratch);
                std::mem::swap(&mut slot.uploaded, &mut actors.scratch);
            }
        }
        let texture = (draw.texture, view.generation);
        if slot.texture != Some(texture) {
            let atlas = AtlasViews {
                color: &view.view,
                normals: &neutral.normals,
                specular: &neutral.specular,
            };
            slot.groups = targets.per_parity(&exchanged_by(&pack, geometry.program), |targets| {
                pass_bind_groups(
                    device,
                    &pack,
                    targets,
                    Some(&slot.uniforms),
                    geometry.program,
                    draw_reads(&pack, geometry),
                    Some(atlas),
                    draws_into_geometry_depth(geometry.kind),
                )
            });
            slot.texture = Some(texture);
        }
    }
}

/// Uploads the jobs and records the skinning and block-entity dispatches into the output.
fn skin(
    device: &Device,
    queue: &Queue,
    encoder: &mut CommandEncoder,
    actors: &mut ViewActors,
    sources: &ActorSources<'_>,
    kernels: skin::SkinKernels<'_>,
    output: u64,
) -> Option<()> {
    let limit = device
        .limits()
        .max_storage_buffer_binding_size
        .min(device.limits().max_buffer_size);
    let pages = super::pages::plan(&actors.jobs, &actors.dispatches, output, limit);
    actors.pages.resize_with(pages.len(), Default::default);
    // Pages have disjoint outputs. Layer composition samples artwork, independent of
    // the skinning buffers, and follows the final page in this same compute pass.
    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("shader-pack actor skinning and composition"),
        timestamp_writes: None,
    });
    for (page, buffers) in pages.into_iter().zip(&mut actors.pages) {
        skin_page(device, queue, &mut pass, buffers, page, sources, kernels)?;
    }
    actors.compose_layers(device, &mut pass, &kernels)
}

/// Uploads and dispatches only the jobs touching one output page.
fn skin_page(
    device: &Device,
    queue: &Queue,
    pass: &mut wgpu::ComputePass<'_>,
    buffers: &mut super::view::PageBuffers,
    page: super::pages::Page,
    sources: &ActorSources<'_>,
    kernels: skin::SkinKernels<'_>,
) -> Option<()> {
    buffers.first = page.first;
    buffers.vertices = page.vertices;
    let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
    let output_buffer = buffers
        .output
        .ensure(
            device,
            "shader-pack actor vertices",
            u64::from(page.vertices) * super::layout::ACTOR_VERTEX_STRIDE,
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::VERTEX,
        )?
        .clone();
    let jobs = buffers
        .jobs
        .ensure(
            device,
            "shader-pack actor skinning jobs",
            (page.jobs.len().max(1) * std::mem::size_of::<SkinJob>()) as u64,
            storage,
        )?
        .clone();
    if buffers.uploaded_jobs != page.jobs {
        if !page.jobs.is_empty() {
            queue.write_buffer(&jobs, 0, bytemuck::cast_slice(&page.jobs));
        }
        buffers.uploaded_jobs = page.jobs;
    }
    let stride =
        u64::from(device.limits().min_uniform_buffer_offset_alignment).max(SKIN_PARAMS_BYTES);
    // A larger dispatch list may replace the uniform allocation, including its prefix.
    if page.dispatches.len() > buffers.uploaded_params.len() {
        buffers.uploaded_params.clear();
    }
    buffers.uploaded_params.resize(page.dispatches.len(), None);
    let params = buffers
        .params
        .ensure(
            device,
            "shader-pack actor skinning parameters",
            stride * page.dispatches.len() as u64,
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        )?
        .clone();
    let camera = sources.camera.extend(0.0).to_array();
    let block_lists = sources
        .block_entities
        .map(|source| source.layers().map(|(_, list)| list));
    for (index, dispatch) in page.dispatches.iter().enumerate() {
        let (pipeline, vertices, counts, source_group) = match *dispatch {
            Dispatch::Rig { hand, first, count } => {
                let source = if hand { sources.hand } else { sources.actors };
                let Some(source) = source else {
                    continue;
                };
                let rig = source.buffers();
                let group = buffers.bindings.buffers(
                    device,
                    "shader-pack actor skinning sources",
                    kernels.rig_layout,
                    [
                        (0, rig.instances.as_entire_buffer_binding()),
                        (1, rig.vertices.as_entire_buffer_binding()),
                        (2, rig.spans.as_entire_buffer_binding()),
                        (3, rig.previous_bones.as_entire_buffer_binding()),
                        (4, rig.current_bones.as_entire_buffer_binding()),
                    ],
                );
                let vertices =
                    rig_vertices(&buffers.uploaded_jobs[first as usize..(first + count) as usize]);
                (
                    kernels.rig,
                    vertices,
                    [count, first, vertices, page.first as u32],
                    group,
                )
            }
            Dispatch::BlockEntities {
                list,
                first_output,
                count,
            } => {
                let Some(list) = block_lists.and_then(|lists| lists[list]) else {
                    continue;
                };
                let group = buffers.bindings.buffers(
                    device,
                    "shader-pack block-entity sources",
                    kernels.block_entity_layout,
                    [(5, list.buffer.as_entire_buffer_binding())],
                );
                (
                    kernels.block_entities,
                    count,
                    [
                        count,
                        first_output as u32,
                        (-1i32).cast_unsigned(),
                        page.first as u32,
                    ],
                    group,
                )
            }
        };
        let offset = stride * index as u64;
        let values = SkinParams { camera, counts };
        let uploaded = &mut buffers.uploaded_params[index];
        if uploaded.as_ref().map(bytemuck::bytes_of) != Some(bytemuck::bytes_of(&values)) {
            queue.write_buffer(&params, offset, bytemuck::bytes_of(&values));
            *uploaded = Some(values);
        }
        let output_group = buffers.bindings.buffers(
            device,
            "shader-pack actor skinning output",
            kernels.output_layout,
            [
                (0, jobs.as_entire_buffer_binding()),
                (1, output_buffer.as_entire_buffer_binding()),
                (
                    2,
                    wgpu::BufferBinding {
                        buffer: &params,
                        offset,
                        size: std::num::NonZeroU64::new(SKIN_PARAMS_BYTES),
                    },
                ),
            ],
        );
        let [x, y, z] = linear_workgroups(vertices);
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &source_group, &[]);
        pass.set_bind_group(1, &output_group, &[]);
        pass.dispatch_workgroups(x, y, z);
    }
    Some(())
}

/// Source vertices in a contiguous run of two-sided jobs.
pub(super) fn rig_vertices(jobs: &[SkinJob]) -> u32 {
    jobs.iter().map(|job| job.vertex_count).sum()
}

/// One invocation per complete triangle, continuing in y past the x limit.
pub(crate) fn linear_workgroups(count: u32) -> [u32; 3] {
    let groups = (count / 3).div_ceil(SKIN_WORKGROUP_SIZE).max(1);
    let y = groups.div_ceil(MAX_WORKGROUPS);
    [groups.div_ceil(y), y, 1]
}

/// Records the pack's draw of `kind` over every actor draw of that kind.
pub(in crate::shaderpack) fn record(
    passes: &mut ActiveGeometryPass<'_, '_>,
    state: &mut ViewState,
    kind: DrawKind,
    write_alt: u32,
    depth: Option<(&TextureView, [u32; 2])>,
) {
    if !state.actors.draws.iter().any(|draw| draw.kind == kind) {
        return;
    }
    if state
        .pack
        .draws
        .iter()
        .any(|draw| draw.kind == kind && draw.emulation.is_some())
    {
        record_emulated(passes.encoder(), state, kind, write_alt, depth);
        return;
    }
    let constant = state.pack.host.constant_stream.clone();
    let pack = Arc::clone(&state.pack);
    let Some((tracked, index)) = passes.open(state, kind, write_alt, depth) else {
        return;
    };
    let render = tracked.wgpu_pass();
    render.set_vertex_buffer(CONSTANT_VERTEX_BUFFER, constant.slice(..));
    let geometry = &pack.draws[index];
    let mut strict = false;
    let actors = &state.actors;
    let parity = state.targets.parity;
    let Some(slots) = actors.slots.get(&kind) else {
        return;
    };
    for index in actors.draw_order(kind) {
        let draw = &actors.draws[index];
        let slot = actors.slot_of[index];
        let Some(slot) = slots.get(slot as usize).filter(|slot| {
            actors
                .views
                .get(&draw.texture)
                .is_some_and(|view| slot.texture == Some((draw.texture, view.generation)))
        }) else {
            continue;
        };
        if draw.strict_depth != strict {
            strict = draw.strict_depth;
            render.set_pipeline(geometry.layer_pipeline(strict));
        }
        for (index, group) in slot.groups[parity].iter().enumerate() {
            if let Some(group) = group {
                render.set_bind_group(index as u32, group, &[]);
            }
        }
        for buffers in &actors.pages {
            let start = draw.vertices.start.max(buffers.first);
            let end = draw
                .vertices
                .end
                .min(buffers.first + u64::from(buffers.vertices));
            if start >= end {
                continue;
            }
            let Some(output) = buffers.output.buffer.as_ref() else {
                continue;
            };
            render.set_vertex_buffer(GEOMETRY_VERTEX_BUFFER, output.slice(..));
            render.draw(
                (start - buffers.first) as u32..(end - buffers.first) as u32,
                0..1,
            );
        }
    }
}

/// Expands skinned actor triangles with each layer's existing uniform and texture bindings.
fn record_emulated(
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    kind: DrawKind,
    write_alt: u32,
    depth: Option<(&TextureView, [u32; 2])>,
) {
    let actors = std::mem::take(&mut state.actors);
    if let Some(slots) = actors.slots.get(&kind) {
        for index in actors.draw_order(kind) {
            let draw = &actors.draws[index];
            let Some(slot) = slots.get(actors.slot_of[index] as usize).filter(|slot| {
                actors
                    .views
                    .get(&draw.texture)
                    .is_some_and(|view| slot.texture == Some((draw.texture, view.generation)))
            }) else {
                continue;
            };
            for buffers in &actors.pages {
                let start = draw.vertices.start.max(buffers.first);
                let end = draw
                    .vertices
                    .end
                    .min(buffers.first + u64::from(buffers.vertices));
                let Some(output) = buffers.output.buffer.as_ref().filter(|_| start < end) else {
                    continue;
                };
                crate::shaderpack::geometry_shader::record(
                    encoder,
                    state,
                    kind,
                    write_alt,
                    depth,
                    crate::shaderpack::geometry_shader::Input {
                        vertices: output,
                        indices: None,
                        index_values: None,
                        origins: None,
                        first: (start - buffers.first) as u32,
                        count: (end - start) as u32,
                        base_vertex: 0,
                        instance: 0,
                    },
                    Some((&slot.groups[state.targets.parity], draw.strict_depth)),
                );
            }
        }
    }
    state.actors = actors;
}

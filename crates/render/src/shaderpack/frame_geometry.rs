//! Recording the pack's geometry: the shadow pass, the sky, opaque and translucent terrain,
//! the effects (see `effects`), actors, block entities and the hand (through
//! [`super::actors`]), the depth copies Iris's `depthtex*`/`shadowtex*` semantics need, and
//! the Vanilla overlay that stands in for geometry the host does not draw yet.

mod active;
pub(super) use active::ActiveGeometryPass;

use super::actors::ActorSources;
use super::draws::DrawKind;
use super::effects::textures::ShaderpackEffectTextures;
use super::effects::{Effect, EffectInputs, prepare_effects};
use super::geometry::{
    CONSTANT_VERTEX_BUFFER, GEOMETRY_VERTEX_BUFFER, GeometryCategory, TerrainLayout,
};
use super::loader::PackGpu;
use super::passes::{ViewState, load_attachment, pass};
use super::sky::{SkyGeometry, SkyInputs, sky_geometry};
use super::targets::{AtlasViews, ViewBindings};
use crate::gpu_timing::{GpuTimestamps, within_stage};
use bevy::render::render_phase::TrackedRenderPass;
use bevy::render::renderer::RenderDevice;
use render_scene::RuntimeStage;
use wgpu::{CommandEncoder, Device, Queue, TextureView};

/// Terrain the pack's geometry programs draw.
pub(crate) trait TerrainDraws {
    /// Records `category` into `pass`, which holds the draw's pipeline and bind groups:
    /// the camera's visible sections, or every resident section for the shadow pass.
    /// `reads_draw_indices` is the program's [`GeometryDraw::reads_draw_indices`]. Returns the
    /// draws issued.
    ///
    /// [`GeometryDraw::reads_draw_indices`]: super::draws::GeometryDraw::reads_draw_indices
    fn draw<'w>(
        &'w self,
        pass: &mut TrackedRenderPass<'w>,
        category: GeometryCategory,
        shadow: bool,
        reads_draw_indices: bool,
    ) -> u32;

    /// Visits the same triangle streams for compute expansion before their raster draws.
    fn emulation_inputs<'a>(
        &'a self,
        _category: GeometryCategory,
        _shadow: bool,
        _visit: &mut dyn FnMut(super::geometry_shader::Input<'a>),
    ) {
    }

    /// The expanded vertex the terrain pages hold.
    fn layout(&self) -> TerrainLayout;
}

/// What a view supplies for the pack's geometry this frame.
pub(crate) struct FrameGeometry<'a> {
    pub device: &'a RenderDevice,
    pub terrain: &'a dyn TerrainDraws,
    /// The block atlases and their generation, once built.
    pub atlas: Option<(AtlasViews<'a>, u64)>,
    /// The effects' textures, once the render world has them.
    pub effect_textures: Option<&'a ShaderpackEffectTextures>,
    pub sky: SkyInputs,
    /// What the effects are built from.
    pub effects: EffectInputs<'a>,
    /// Actors, block entities and the hand the pack draws.
    pub actors: ActorSources<'a>,
}

pub(crate) fn depth_attachment(
    view: &TextureView,
    clear: bool,
) -> Option<wgpu::RenderPassDepthStencilAttachment<'_>> {
    Some(wgpu::RenderPassDepthStencilAttachment {
        view,
        depth_ops: Some(wgpu::Operations {
            load: if clear {
                wgpu::LoadOp::Clear(1.0)
            } else {
                wgpu::LoadOp::Load
            },
            store: wgpu::StoreOp::Store,
        }),
        stencil_ops: None,
    })
}

/// Clears a depth attachment to the far plane.
pub(crate) fn clear_depth(encoder: &mut CommandEncoder, view: &TextureView) {
    drop(pass(
        encoder,
        "shader pack depth clear",
        &[],
        depth_attachment(view, true),
    ));
}

/// Admits an attachment only when it shares the draw's established extent.
pub(crate) fn admit_extent(expected: &mut Option<[u32; 2]>, actual: [u32; 2]) -> bool {
    *expected.get_or_insert(actual) == actual
}

/// Opens the render pass of `kind`'s draw (the pack has at most one) over its outputs:
/// `colortex` sides per `write_alt`, or `shadowcolor` targets in the shadow pass, with its
/// pipeline set. `None` without such a draw, or when its outputs differ in size from the
/// depth attachment (logged once). Returns the pass and the draw's index.
pub(crate) fn open_kind<'e>(
    encoder: &'e mut CommandEncoder,
    state: &mut ViewState,
    kind: DrawKind,
    write_alt: u32,
    depth: Option<(&TextureView, [u32; 2])>,
) -> Option<(wgpu::RenderPass<'e>, usize)> {
    let pack = std::sync::Arc::clone(&state.pack);
    let index = pack.draws.iter().position(|d| d.kind == kind)?;
    let draw = &pack.draws[index];
    let targets = &state.targets;
    let mut size = depth.map(|(_, size)| size);
    let mut consistent = true;
    let mut attachments: Vec<_> = draw
        .outputs
        .iter()
        .map(|output| {
            let buffer = (*output)?;
            let (view, extent) = if kind.shadow() {
                let shadow = pack.shadow.as_ref()?;
                let (.., slot, _) = shadow.slots.color.iter().find(|(i, ..)| *i == buffer)?;
                let side = shadow.slots.resolution;
                (&pack.constants.textures[*slot].view, [side, side])
            } else {
                let colour = targets.buffers[buffer as usize].as_ref()?;
                let side = colour.side(write_alt & (1 << buffer) != 0);
                (&colour.attachment[side], colour.size)
            };
            consistent &= admit_extent(&mut size, extent);
            load_attachment(view)
        })
        .collect();
    if !consistent {
        if state.skipped.insert(format!("{kind:?}")) {
            bevy::log::warn!(
                target: "cinnabar::shaderpack",
                pack = %pack.name, draw = ?kind,
                "draw skipped: its outputs differ in size"
            );
        }
        return None;
    }
    state.clears.fold(&mut attachments);
    targets.take_snapshots(
        encoder,
        &pack.programs[draw.program],
        super::targets::draw_reads(&pack, draw).alt,
    );
    // A depth attachment for the sky means it tests the terrain prepass depth.
    let pipeline = depth
        .and(draw.behind_terrain.as_ref())
        .unwrap_or(&draw.pipeline);
    let depth =
        depth.and_then(|(view, _)| depth_attachment(view, std::mem::take(&mut state.clears.depth)));
    let mut render = pass(
        encoder,
        &format!("{} {kind:?}", pack.name),
        &attachments,
        depth,
    );
    render.set_pipeline(pipeline);
    Some((render, index))
}

/// Records the terrain, sky or effect draw of `kind` with the draw's own bind groups.
fn record_kind<'w>(
    passes: &mut ActiveGeometryPass<'_, 'w>,
    state: &mut ViewState,
    geometry: &FrameGeometry<'w>,
    kind: DrawKind,
    write_alt: u32,
    depth: Option<(&TextureView, [u32; 2])>,
    sky: Option<&SkyGeometry>,
) {
    let pack = std::sync::Arc::clone(&state.pack);
    let effect = match kind {
        DrawKind::Effect(effect) => match state.effects.range(effect) {
            Some(range) => Some(range),
            None => return,
        },
        _ => None,
    };
    if state
        .pack
        .draws
        .iter()
        .any(|draw| draw.kind == kind && draw.emulation.is_some())
    {
        if state
            .pack
            .draws
            .iter()
            .find(|draw| draw.kind == kind)
            .and_then(|draw| draw.layout)
            .is_some_and(|layout| layout != geometry.terrain.layout())
        {
            return;
        }
        let encoder = passes.encoder();
        if let Some(range) = effect {
            let effects = std::mem::take(&mut state.effects);
            if let Some(input) = effects.emulation_input(range) {
                super::geometry_shader::record(encoder, state, kind, write_alt, depth, input, None);
            }
            state.effects = effects;
        } else if let Some(category) = kind.category() {
            geometry
                .terrain
                .emulation_inputs(category, kind.shadow(), &mut |input| {
                    super::geometry_shader::record(
                        encoder, state, kind, write_alt, depth, input, None,
                    )
                });
        } else if let (Some(sky), Some(vertices)) = (sky, state.targets.sky.clone()) {
            let range = if kind == DrawKind::Sunset {
                sky.sunset.clone()
            } else {
                sky.discs.clone()
            };
            super::geometry_shader::record(
                encoder,
                state,
                kind,
                write_alt,
                depth,
                super::geometry_shader::Input {
                    vertices: &vertices,
                    indices: None,
                    index_values: None,
                    origins: None,
                    first: range.start,
                    count: range.end - range.start,
                    base_vertex: 0,
                    instance: 0,
                },
                None,
            );
        }
        return;
    }
    let Some((tracked, index)) = passes.open(state, kind, write_alt, depth) else {
        return;
    };
    let groups = &state.bindings.draws[index].groups[state.targets.parity];
    if pack.draws[index]
        .layout
        .is_some_and(|layout| layout != geometry.terrain.layout())
    {
        // The pages still hold another layout (the pack just changed).
        return;
    }
    {
        let raw = tracked.wgpu_pass();
        for (i, group) in groups.iter().enumerate() {
            if let Some(group) = group {
                raw.set_bind_group(i as u32, group, &[]);
            }
        }
    }
    if let Some(range) = effect {
        let (Some(vertices), Some(indices)) = (&state.effects.vertices, &state.effects.indices)
        else {
            return;
        };
        let raw = tracked.wgpu_pass();
        raw.set_vertex_buffer(GEOMETRY_VERTEX_BUFFER, vertices.slice(..));
        raw.set_vertex_buffer(CONSTANT_VERTEX_BUFFER, pack.host.constant_stream.slice(..));
        raw.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
        raw.draw_indexed(range, 0, 0..1);
        return;
    }
    match kind.category() {
        Some(category) => {
            geometry.terrain.draw(
                tracked,
                category,
                kind.shadow(),
                pack.draws[index].reads_draw_indices,
            );
        }
        None => {
            let (Some(sky), Some(buffer)) = (sky, state.targets.sky.as_ref()) else {
                return;
            };
            let range = if kind == DrawKind::Sunset {
                sky.sunset.clone()
            } else {
                sky.discs.clone()
            };
            if range.is_empty() {
                return;
            }
            let raw = tracked.wgpu_pass();
            raw.set_vertex_buffer(GEOMETRY_VERTEX_BUFFER, buffer.slice(..));
            raw.set_vertex_buffer(CONSTANT_VERTEX_BUFFER, pack.host.constant_stream.slice(..));
            raw.draw(range, 0..1);
        }
    }
}

/// The terrain draw whose prepass matches the current vertex layout.
fn terrain_prepass(pack: &PackGpu, geometry: &FrameGeometry<'_>, kind: DrawKind) -> Option<usize> {
    pack.draws.iter().position(|draw| {
        draw.kind == kind
            && draw.prepass.is_some()
            && draw.layout == Some(geometry.terrain.layout())
    })
}

/// The sky may test solid terrain depth when that draw replaces all its outputs and
/// the sky does not sample the attached depth texture.
fn sky_behind_terrain(pack: &PackGpu, geometry: &FrameGeometry<'_>) -> bool {
    let Some(terrain) = terrain_prepass(pack, geometry, DrawKind::TerrainSolid) else {
        return false;
    };
    pack.draws
        .iter()
        .filter(|d| matches!(d.kind, DrawKind::Sky | DrawKind::Sunset))
        .all(|sky| {
            sky.behind_terrain.is_some()
                && sky.emulation.is_none()
                && !pack.programs[sky.program].textures.iter().any(|source| {
                    matches!(
                        source,
                        super::resources::TextureSource::Depth { index: 0, .. }
                    )
                })
                && super::depth_prepass::overwrites(&pack.draws[terrain].outputs, &sky.outputs)
        })
}

/// Records one terrain category's depth before shading it. Later categories must wait
/// until earlier draws have written every output, even those the later draw never replaces.
fn record_depth_prepass(
    passes: &mut ActiveGeometryPass<'_, '_>,
    state: &mut ViewState,
    geometry: &FrameGeometry<'_>,
    depth: &TextureView,
    kind: DrawKind,
) {
    let pack = &state.pack;
    let Some(index) = terrain_prepass(pack, geometry, kind) else {
        return;
    };
    let draw = &pack.draws[index];
    let Some(category) = draw.kind.category() else {
        return;
    };
    let encoder = passes.encoder();
    let program = &pack.programs[draw.program];
    let reads = super::targets::draw_reads(pack, draw);
    if state
        .clears
        .inputs(pack, &state.targets, program, reads.alt, &[])
    {
        state.clears.flush(encoder);
    }
    let render = pass(
        encoder,
        "shader pack terrain depth prepass",
        &[],
        depth_attachment(depth, std::mem::take(&mut state.clears.depth)),
    );
    let mut tracked = TrackedRenderPass::new(geometry.device, render);
    let raw = tracked.wgpu_pass();
    raw.set_pipeline(draw.prepass.as_ref().expect("filtered on prepass"));
    for (i, group) in state.bindings.draws[index].groups[state.targets.parity]
        .iter()
        .enumerate()
    {
        if let Some(group) = group {
            raw.set_bind_group(i as u32, group, &[]);
        }
    }
    geometry
        .terrain
        .draw(&mut tracked, category, false, draw.reads_draw_indices);
}

/// Copies a depth attachment into float targets with the host's copy pipeline.
fn copy_depth_to_floats<'a>(
    device: &Device,
    encoder: &mut CommandEncoder,
    pack: &PackGpu,
    bindings: &mut ViewBindings,
    source: &TextureView,
    targets: impl Iterator<Item = &'a TextureView>,
) {
    for target in targets {
        let pipeline = pack.host.depth_copy_for(target.texture().format());
        let group = bindings
            .depth_copies
            .entry((pipeline.clone(), source.clone()))
            .or_insert_with(|| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("shader pack depth copy"),
                    layout: &pipeline.get_bind_group_layout(0),
                    entries: &[wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(source),
                    }],
                })
            });
        let mut render = pass(
            encoder,
            "shader pack depth copy",
            &[super::host_pipelines::blit_attachment(target, None)],
            None,
        );
        render.set_pipeline(pipeline);
        render.set_bind_group(0, &*group, &[]);
        render.draw(0..3, 0..1);
    }
}

/// Copies the geometry depth into the float `depthtex{floats}` and the comparison
/// `depthtex{compares}` some program samples. `depthtex0` needs no float copy: programs read
/// the geometry depth itself ([`super::targets::ViewTargets`]).
fn copy_view_depth(
    device: &Device,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    floats: &[usize],
    compares: &[usize],
) {
    let targets = &state.targets;
    let Some(depth) = targets.geometry_depth.as_ref() else {
        return;
    };
    let floats = floats
        .iter()
        .filter_map(|i| targets.depth[*i].as_ref().map(|target| &target.view));
    copy_depth_to_floats(
        device,
        encoder,
        &state.pack,
        &mut state.bindings,
        &depth.view,
        floats,
    );
    for index in compares {
        if let Some(compare) = &targets.depth_compare[*index] {
            encoder.copy_texture_to_texture(
                depth.texture.as_image_copy(),
                compare.texture.as_image_copy(),
                depth.texture.size(),
            );
        }
    }
}

/// Copies the shadow depth into `shadowtex{index}` (and `shadowtex0` too when `index` is 1
/// and nothing translucent follows), except into the `shadowtex0` texture the pass drew into.
fn copy_shadow_depth(
    device: &Device,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    indices: &[usize],
) {
    let pack = &state.pack;
    let Some(shadow) = pack.shadow.as_ref() else {
        return;
    };
    let floats = indices
        .iter()
        .filter_map(|i| shadow.slots.float[*i])
        .map(|slot| &pack.constants.textures[slot].view);
    copy_depth_to_floats(
        device,
        encoder,
        pack,
        &mut state.bindings,
        &shadow.depth_view,
        floats,
    );
    for slot in indices
        .iter()
        .filter_map(|i| shadow.slots.depth[*i])
        .filter(|slot| Some(*slot) != shadow.attachment_slot)
    {
        encoder.copy_texture_to_texture(
            shadow.depth.as_image_copy(),
            pack.constants.textures[slot].texture.as_image_copy(),
            shadow.depth.size(),
        );
    }
}

/// Brings the view's draw bind groups up to date with the atlas and effect textures.
pub(crate) fn bind_geometry(device: &Device, state: &mut ViewState, geometry: &FrameGeometry<'_>) {
    let generation = (
        geometry.atlas.as_ref().map(|(_, g)| *g),
        geometry.effect_textures.map(|t| t.generation),
    );
    if state.atlas_generation == Some(generation) {
        return;
    }
    let pack = std::sync::Arc::clone(&state.pack);
    let atlas = geometry.atlas.as_ref().map(|(views, _)| *views);
    state
        .bindings
        .bind_draws(device, &pack, &mut state.targets, |kind| match kind {
            DrawKind::Effect(effect) => geometry.effect_textures?.views(effect),
            _ => atlas,
        });
    state.atlas_generation = Some(generation);
}

/// Records the effects of `effects` that draw in this phase, in order, over `write_alt`.
fn record_effects<'w>(
    passes: &mut ActiveGeometryPass<'_, 'w>,
    state: &mut ViewState,
    geometry: &FrameGeometry<'w>,
    effects: impl IntoIterator<Item = Effect>,
    write_alt: u32,
    depth: Option<(&TextureView, [u32; 2])>,
) {
    for effect in effects {
        let depth = depth.filter(|_| !effect.sky());
        record_kind(
            passes,
            state,
            geometry,
            DrawKind::Effect(effect),
            write_alt,
            depth,
            None,
        );
    }
}

/// The shadow pass: shadow colour clears, opaque shadow casters (terrain, then actors and
/// block entities) into `shadowtex1`, then translucent ones into `shadowtex0`, as Iris
/// renders them.
pub(crate) fn record_shadow(
    device: &Device,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    geometry: &FrameGeometry<'_>,
) {
    let pack = std::sync::Arc::clone(&state.pack);
    let Some(shadow) = pack.shadow.as_ref() else {
        return;
    };
    state.clears.depth = true;
    let mut passes = ActiveGeometryPass::new(encoder, geometry.device);
    let side = shadow.slots.resolution;
    let depth = Some((&shadow.depth_view, [side, side]));
    if pack.shadow_terrain {
        for kind in [DrawKind::ShadowSolid, DrawKind::ShadowCutout] {
            record_kind(&mut passes, state, geometry, kind, 0, depth, None);
        }
    }
    for kind in [DrawKind::ShadowEntities, DrawKind::ShadowBlock] {
        super::actors::record(&mut passes, state, kind, 0, depth);
    }
    let translucent = pack.shadow_translucent
        && pack
            .draws
            .iter()
            .any(|d| d.kind == DrawKind::ShadowTranslucent);
    let opaque_copy = shadow.slots.float[1].is_some() || shadow.slots.depth[1].is_some();
    if translucent {
        if opaque_copy {
            if std::mem::take(&mut state.clears.depth) {
                clear_depth(passes.encoder(), &shadow.depth_view);
            }
            copy_shadow_depth(device, passes.encoder(), state, &[1]);
        }
        record_kind(
            &mut passes,
            state,
            geometry,
            DrawKind::ShadowTranslucent,
            0,
            depth,
            None,
        );
    }
    if std::mem::take(&mut state.clears.depth) {
        clear_depth(passes.encoder(), &shadow.depth_view);
    }
    let indices: &[usize] = if translucent { &[0] } else { &[0, 1] };
    copy_shadow_depth(device, passes.encoder(), state, indices);
}

/// Records the sky and opaque draws, preserving the depth samples before and after the hand.
pub(crate) fn record_opaque<'w>(
    device: &Device,
    queue: &Queue,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    geometry: &FrameGeometry<'w>,
    timestamps: Option<&GpuTimestamps>,
) {
    let scene_alt = state.pack.frame.scene_alt;
    let sky = sky_geometry(geometry.sky);
    if let Some(buffer) = &state.targets.sky {
        queue.write_buffer(buffer, 0, &sky.bytes);
    }
    let pack = std::sync::Arc::clone(&state.pack);
    prepare_effects(device, queue, &pack, &mut state.effects, &geometry.effects);
    let depth_view = state
        .targets
        .geometry_depth
        .as_ref()
        .map(|d| d.view.clone());
    let size = state.targets.screen_size;
    let sky_behind = depth_view.is_some() && sky_behind_terrain(&pack, geometry);
    let mut passes = ActiveGeometryPass::new(encoder, geometry.device);
    let record_sky = |passes: &mut ActiveGeometryPass<'_, 'w>, state: &mut ViewState, depth| {
        for kind in [DrawKind::Sky, DrawKind::Sunset] {
            record_kind(passes, state, geometry, kind, scene_alt, depth, Some(&sky));
        }
        record_effects(
            passes,
            state,
            geometry,
            [Effect::Sun, Effect::Moon, Effect::Stars],
            scene_alt,
            None,
        );
    };
    if !sky_behind {
        record_sky(&mut passes, state, None);
    }
    // The attachment outlives this function's borrows of `state`; take a view handle.
    let Some(view) = depth_view else {
        return;
    };
    state.clears.depth = true;
    record_depth_prepass(&mut passes, state, geometry, &view, DrawKind::TerrainSolid);
    if sky_behind {
        // Colour draw order is unchanged: the prepass writes depth only.
        record_sky(&mut passes, state, Some((&view, size)));
    }
    for (kind, stage) in [
        (DrawKind::TerrainSolid, RuntimeStage::GpuTerrainSolid),
        (DrawKind::TerrainCutout, RuntimeStage::GpuTerrainCutout),
    ] {
        let terrain = |passes: &mut ActiveGeometryPass<'_, 'w>, state: &mut ViewState| {
            if kind == DrawKind::TerrainCutout {
                record_depth_prepass(passes, state, geometry, &view, kind);
            }
            record_kind(
                passes,
                state,
                geometry,
                kind,
                scene_alt,
                Some((&view, size)),
                None,
            );
        };
        if timestamps.is_some() && !cfg!(target_os = "macos") {
            within_stage(timestamps, stage, passes.encoder(), |encoder| {
                terrain(
                    &mut ActiveGeometryPass::new(encoder, geometry.device),
                    state,
                );
            });
        } else {
            terrain(&mut passes, state);
        }
    }
    for kind in [
        DrawKind::Entities,
        DrawKind::SpiderEyes,
        DrawKind::ArmorGlint,
        DrawKind::Block,
        DrawKind::BlockDecal,
    ] {
        super::actors::record(&mut passes, state, kind, scene_alt, Some((&view, size)));
    }
    let before = [
        Effect::Lightning,
        Effect::DamagedBlock,
        Effect::Outline,
        Effect::Particles,
        Effect::ParticlesTranslucent,
        Effect::ParticlesAdditive,
    ]
    .into_iter()
    .filter(|effect| !DrawKind::Effect(*effect).after_deferred(&pack.effects));
    record_effects(
        &mut passes,
        state,
        geometry,
        before,
        scene_alt,
        Some((&view, size)),
    );
    if std::mem::take(&mut state.clears.depth) {
        clear_depth(passes.encoder(), &view);
    }
    // Iris samples `centerDepthSmooth` as the hand begins, after everything opaque.
    if let Some(center_depth) = &state.center_depth {
        center_depth.sample_geometry(
            passes.encoder(),
            &pack.center_depth.after,
            &state.bindings.uniforms,
        );
    }
    // Iris's `depthtex2` holds the depth before the hand, `depthtex1` before translucents.
    if state.targets.depth[2].is_some() || state.targets.depth_compare[2].is_some() {
        copy_view_depth(device, passes.encoder(), state, &[2], &[2]);
    }
    super::actors::record(
        &mut passes,
        state,
        DrawKind::Hand,
        scene_alt,
        Some((&view, size)),
    );
    copy_view_depth(device, passes.encoder(), state, &[1], &[0, 1]);
}

/// Draws translucent terrain,
/// actors and block entities after the deferred passes, the effects Iris draws after them
/// (particles by the pack's ordering, clouds, weather) and the translucent hand, all into
/// the geometry depth `depthtex0` reads.
pub(crate) fn record_translucent(
    device: &Device,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    geometry: &FrameGeometry<'_>,
) {
    let Some(depth) = state.targets.geometry_depth.as_ref() else {
        return;
    };
    let view = depth.view.clone();
    let size = state.targets.screen_size;
    // Deferred passes cannot change the opaque depth copies.
    let translucent_alt = state.pack.frame.translucent_alt;
    let mut passes = ActiveGeometryPass::new(encoder, geometry.device);
    record_kind(
        &mut passes,
        state,
        geometry,
        DrawKind::Translucent,
        translucent_alt,
        Some((&view, size)),
        None,
    );
    for kind in [
        DrawKind::EntitiesTranslucent,
        DrawKind::ArmorGlintTranslucent,
        DrawKind::BlockTranslucent,
        DrawKind::BeaconBeam,
    ] {
        super::actors::record(
            &mut passes,
            state,
            kind,
            translucent_alt,
            Some((&view, size)),
        );
    }
    let pack = std::sync::Arc::clone(&state.pack);
    let after = [
        Effect::Particles,
        Effect::ParticlesTranslucent,
        Effect::ParticlesAdditive,
        Effect::Clouds,
        Effect::Rain,
        Effect::Snow,
    ]
    .into_iter()
    .filter(|effect| DrawKind::Effect(*effect).after_deferred(&pack.effects));
    record_effects(
        &mut passes,
        state,
        geometry,
        after,
        translucent_alt,
        Some((&view, size)),
    );
    for kind in [DrawKind::HandWater, DrawKind::HandGlint] {
        super::actors::record(
            &mut passes,
            state,
            kind,
            translucent_alt,
            Some((&view, size)),
        );
    }
    copy_view_depth(device, passes.encoder(), state, &[], &[0]);
}

#[cfg(test)]
mod extent_tests {
    use super::*;
    #[test]
    fn geometry_replacement_requires_matching_attachment_extents() {
        let mut depth = Some([128, 64]);
        assert!(admit_extent(&mut depth, [128, 64]));
        assert!(!admit_extent(&mut depth, [64, 32]));
        let mut colour_only = None;
        assert!(admit_extent(&mut colour_only, [64, 32]));
        assert!(!admit_extent(&mut colour_only, [128, 64]));
    }
}

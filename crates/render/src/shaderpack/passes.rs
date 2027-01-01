//! Records a frame of a pack: clears, the shadow pass, `prepare*`, the sky and opaque
//! geometry (or the Vanilla scene copy into `colortex0` and `depthtex*` for packs without
//! terrain programs), `deferred*`, translucent geometry, `composite*` (with compute
//! variants), `final` into the screen, the copy-back (or exchange of textures) of buffers
//! that end flipped, and the screen's presentation into the view.

mod clears;

use super::center_depth::CenterDepth;
use super::draws::DrawKind;
use super::effects::Effect;
use super::frame_geometry::{
    FrameGeometry, bind_geometry, record_opaque, record_shadow, record_translucent,
};
use super::host_pipelines::blit_attachment;
use super::loader::{PackGpu, ProgramPipeline};
use super::plan::PassStep;
use super::targets::{Groups, ViewBindings, ViewTargets, is_compute};
use super::uniforms::{DrawUniforms, FAR_PLANE_SCALE, FrameUniforms, GL_NEAR, HostValue};
use crate::gpu_timing::{GpuTimestamps, within_stage};
use bevy::math::{Mat4, Vec3};
use render_scene::RuntimeStage;
use shaderpack::{CustomUniforms, ProgramGroup};
use std::collections::BTreeSet;
use std::sync::Arc;
use wgpu::{CommandEncoder, Device, Queue, TextureFormat, TextureView};

/// Per-view values the geometry draws need beyond the frame's uniforms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DrawContext {
    /// The terrain origin relative to the camera (terrain draws' `chunkOffset`).
    pub chunk_offset: Vec3,
    /// The block atlas's texel size (terrain draws' `atlasSize`).
    pub atlas_size: [i32; 2],
    /// The particle atlas's texel size (particle draws' `atlasSize`).
    pub particle_atlas_size: [i32; 2],
    /// The first-person hand's projection, its depth scaled by `MC_HAND_DEPTH`.
    pub hand_projection: Mat4,
    /// The destroy-stage atlas size for damaged-block draws.
    pub crack_atlas_size: [i32; 2],
}

impl DrawContext {
    /// Returns the texel dimensions of the atlas bound to this draw.
    pub(super) fn atlas_size(&self, kind: DrawKind) -> [i32; 2] {
        match kind {
            _ if kind.category().is_some() => self.atlas_size,
            DrawKind::Effect(
                Effect::Particles | Effect::ParticlesTranslucent | Effect::ParticlesAdditive,
            ) => self.particle_atlas_size,
            DrawKind::Effect(Effect::DamagedBlock) => self.crack_atlas_size,
            _ => [0; 2],
        }
    }
}

/// Conversion planes and viewport rectangle uploaded to the host scene-copy shaders.
pub(super) type SceneDepthParameters = [f32; 8];

/// One view's resources and per-frame state for a loaded pack.
pub(crate) struct ViewState {
    pub pack: Arc<PackGpu>,
    pub targets: ViewTargets,
    pub(super) clears: clears::Clears,
    pub bindings: ViewBindings,
    /// View-local scene conversion planes and source rectangle.
    pub(super) depth_parameters: wgpu::Buffer,
    scene_bindings: super::scene_bindings::SceneBindingCache,
    pub(super) overlay_depth: std::sync::OnceLock<wgpu::BindGroup>,
    pub history: super::uniforms::UniformHistory,
    /// Actor, block-entity and hand geometry skinned for the pack, with its draw bindings.
    pub actors: super::actors::ViewActors,
    pub geometry_shader: Option<super::geometry_shader::Scratch>,
    custom: CustomUniforms,
    scratch: Vec<u8>,
    /// The developer uniform dump, when [`super::uniform_audit::DUMP_ENV`] names a file.
    audit: Option<super::uniform_audit::UniformAudit>,
    /// Programs and draws already reported as skipped.
    pub skipped: BTreeSet<String>,
    /// The atlas and effect texture generations the draw bind groups were built over
    /// (`None` inside: placeholders); `None` before the first frame.
    pub atlas_generation: Option<(Option<u64>, Option<u64>)>,
    /// This frame's effect geometry.
    pub effects: super::effects::EffectBuffers,
    /// The smoothed `centerDepthSmooth`, when some program reads it.
    pub center_depth: Option<CenterDepth>,
    /// Whether a frame has seen the player's biome: see [`Self::enter_world`].
    in_world: bool,
    /// Whether the pack's `setup*` passes have filled this view's resources.
    set_up: bool,
}

impl ViewState {
    /// Prepares a view, leaving the native scene available when resource creation fails.
    pub(crate) fn new(
        device: &Device,
        pack: Arc<PackGpu>,
        screen: [u32; 2],
    ) -> Result<Self, String> {
        let mut targets = ViewTargets::new(device, &pack, screen)?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let render_device = bevy::render::renderer::RenderDevice::from(device.clone());
        let bindings =
            crate::gpu_allocation::checked(&render_device, "shader pack view bindings", 0, || {
                ViewBindings::new(device, &pack, &mut targets)
            });
        let geometry_shader = crate::gpu_allocation::checked(
            &render_device,
            super::geometry_shader::SCRATCH_ALLOCATION,
            0,
            || super::geometry_shader::Scratch::new(device, &pack.draws),
        );
        if let Some(error) = bevy::tasks::block_on(scope.pop()) {
            return Err(error.to_string());
        }
        let bindings =
            bindings.ok_or_else(|| "shader pack view bindings ran out of GPU memory".to_owned())?;
        let geometry_shader = geometry_shader.ok_or_else(|| {
            format!(
                "{} ran out of GPU memory",
                super::geometry_shader::SCRATCH_ALLOCATION
            )
        })?;
        let custom = pack.uniform_plans.custom.clone();
        let center_depth = pack.host.center_depth.as_ref().map(|pipeline| {
            CenterDepth::new(
                device,
                pipeline,
                targets.geometry_depth.as_ref().map(|depth| &depth.view),
            )
        });
        let mut state = Self {
            depth_parameters: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("shader pack view depth parameters"),
                size: std::mem::size_of::<SceneDepthParameters>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            geometry_shader,
            pack,
            scene_bindings: Default::default(),
            clears: clears::Clears::new(&device.limits()),
            overlay_depth: Default::default(),
            targets,
            bindings,
            history: Default::default(),
            actors: Default::default(),
            custom,
            scratch: vec![],
            audit: super::uniform_audit::UniformAudit::from_env(),
            skipped: BTreeSet::new(),
            atlas_generation: None,
            effects: Default::default(),
            center_depth,
            in_world: false,
            set_up: false,
        };
        state
            .targets
            .prepare_image_clears(device, &state.pack.custom_images)?;
        Ok(state)
    }

    /// Whether the state still matches `pack` and the screen size.
    pub(crate) fn matches(&self, pack: &Arc<PackGpu>, screen: [u32; 2]) -> bool {
        Arc::ptr_eq(&self.pack, pack) && self.targets.screen_size == screen
    }

    /// Keeps native queues available when a geometry draw would reject its attachments.
    pub(crate) fn geometry_targets_ready(&self) -> bool {
        self.pack.draws.iter().all(|draw| {
            let shadow = self.pack.shadow.as_ref().filter(|_| draw.kind.shadow());
            let mut size = draw.kind.depth().then(|| {
                shadow.map_or(self.targets.screen_size, |shadow| {
                    [shadow.slots.resolution; 2]
                })
            });
            draw.outputs.iter().flatten().all(|index| {
                let extent = if let Some(shadow) = shadow {
                    shadow
                        .slots
                        .color
                        .iter()
                        .find(|(buffer, ..)| buffer == index)
                        .map(|_| [shadow.slots.resolution; 2])
                } else {
                    self.targets
                        .buffers
                        .get(*index as usize)
                        .and_then(|buffer| buffer.as_ref())
                        .map(|buffer| buffer.size)
                };
                extent.is_some_and(|extent| super::frame_geometry::admit_extent(&mut size, extent))
            })
        })
    }

    /// Refreshes atlas dimensions after native texture preparation and before recording draws.
    pub(crate) fn sync_draw_atlas_sizes(&mut self, queue: &Queue, context: &DrawContext) {
        for (draw, binding) in self.pack.draws.iter().zip(&mut self.bindings.draws) {
            let Some(block) = &self.pack.programs[draw.program].reflection.uniforms else {
                continue;
            };
            if binding.update_atlas_size(block, context.atlas_size(draw.kind))
                && let Some(buffer) = &binding.uniforms
            {
                queue.write_buffer(buffer, 0, &binding.base);
            }
        }
    }

    /// Whether both the presentation pipeline and its view bindings support this format.
    pub(crate) fn supports_presentation(&self, format: TextureFormat) -> bool {
        self.pack.host.present.iter().any(|(f, _)| *f == format)
            && self.bindings.present[self.targets.parity]
                .iter()
                .any(|(f, _)| *f == format)
    }

    /// Restarts every smoothed uniform (`smooth()` custom uniforms, `wetness`,
    /// `eyeBrightnessSmooth` and `centerDepthSmooth`) on the first frame that knows the
    /// player's biome. Iris builds a pack's uniforms once the world renders, so they start
    /// from world values; frames before that (joining, terrain arriving) read placeholder
    /// biome values, and smoothing from them would hold Photon's 1000 s `biome_temperature`
    /// near the placeholder for the whole session.
    pub(crate) fn enter_world(&mut self, biome_known: bool) {
        if biome_known && !self.in_world {
            self.in_world = true;
            self.custom.restart_smoothing();
            self.history.started = false;
        }
    }

    /// Evaluates custom uniforms and writes every program's and geometry draw's uniform
    /// block; each draw also keeps its packed bytes, which actor draws patch per actor.
    pub(crate) fn write_uniforms(
        &mut self,
        queue: &Queue,
        frame: &FrameUniforms,
        frame_time: f32,
        context: &DrawContext,
    ) {
        let plans = &self.pack.uniform_plans;
        let auditing = self
            .audit
            .as_mut()
            .is_some_and(|audit| audit.begin(&self.pack.name, self.history.frame));
        let missing_inputs: Vec<String> = if auditing {
            self.custom
                .inputs()
                .enumerate()
                .filter(|(index, _)| plans.input(frame, *index).is_none())
                .map(|(_, name)| name.to_owned())
                .collect()
        } else {
            Vec::new()
        };
        let custom = self
            .custom
            .evaluate_indexed(|index, _| plans.input(frame, index), frame_time);
        if let Some(center_depth) = &self.center_depth {
            center_depth.write_share(queue, frame.center_depth_share());
        }
        let lookup = |name: &str| {
            custom
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| HostValue::from_custom(*v))
                .or_else(|| frame.value(name))
        };
        for ((program, buffer), plan) in self
            .pack
            .programs
            .iter()
            .zip(&self.bindings.uniforms)
            .zip(&plans.programs)
        {
            let (Some(block), Some(buffer)) = (&program.reflection.uniforms, buffer) else {
                continue;
            };
            plan.pack(frame, None, custom, &mut self.scratch);
            queue.write_buffer(buffer, 0, &self.scratch);
            if auditing && let Some(audit) = &mut self.audit {
                audit.block(&format!("program {}", program.name), block, &lookup);
            }
        }
        for ((draw, binding), plan) in self
            .pack
            .draws
            .iter()
            .zip(&mut self.bindings.draws)
            .zip(&plans.draws)
        {
            let program = &self.pack.programs[draw.program];
            let (Some(block), Some(buffer)) = (&program.reflection.uniforms, &binding.uniforms)
            else {
                continue;
            };
            let (model_view, projection) = if draw.kind.shadow() {
                (frame.shadow_model_view(), frame.shadow_projection())
            } else if draw.kind.hand() {
                // Hand vertices are in view space already, as Iris draws them.
                (Mat4::IDENTITY, context.hand_projection)
            } else {
                (frame.model_view(), frame.projection())
            };
            let terrain = draw.kind.category().is_some();
            let effect = match draw.kind {
                DrawKind::Effect(effect) => Some(effect),
                _ => None,
            };
            let values = DrawUniforms {
                model_view,
                projection,
                chunk_offset: if terrain {
                    context.chunk_offset
                } else {
                    Vec3::ZERO
                },
                render_stage: draw.kind.render_stage(),
                lightmap_matrix: draw.kind.lightmap_matrix(),
                atlas_size: context.atlas_size(draw.kind),
                entity_id: effect.map_or(-1, |effect| self.pack.effects.entity_id(effect)),
                alpha_test_ref: draw.alpha_test.map_or(0.0, |t| t.reference),
            };
            plan.pack(frame, Some(&values), custom, &mut binding.base);
            queue.write_buffer(buffer, 0, &binding.base);
            binding.atlas_size = values.atlas_size;
            if auditing && let Some(audit) = &mut self.audit {
                audit.block(
                    &format!("draw {:?} with {}", draw.kind, program.name),
                    block,
                    &|name| values.value(name).or_else(|| lookup(name)),
                );
            }
        }
        if let Some(audit) = &mut self.audit {
            audit.finish(custom, missing_inputs.iter().map(String::as_str));
        }
    }
}

/// What a view hands the pack for one frame.
pub(crate) struct FrameIo<'a> {
    /// Physical source and destination rectangle: x, y, width, height.
    pub viewport: [u32; 4],
    /// The finished scene colour, sampled as linear values.
    pub scene_colour: &'a TextureView,
    /// The scene depth (infinite reverse-Z).
    pub scene_depth: &'a TextureView,
    /// Near plane of the scene projection.
    pub scene_near: f32,
    /// `far`: the render distance in blocks.
    pub render_distance: f32,
    /// `fogColor`, which `colortex0` clears to by default.
    pub fog_color: [f32; 3],
    /// Where the presented frame goes, and its format.
    pub destination: &'a TextureView,
    pub destination_format: TextureFormat,
    /// Terrain, atlas and sky for the pack's geometry programs; without it (or without
    /// terrain programs) the Vanilla scene is copied into `colortex0` instead.
    pub geometry: Option<FrameGeometry<'a>>,
    /// GPU timestamps, which time the pack's pass groups during aggregate profiling.
    pub timestamps: Option<&'a GpuTimestamps>,
}

pub(crate) fn clear_attachment(
    view: &TextureView,
    colour: [f64; 4],
) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Clear(wgpu::Color {
                r: colour[0],
                g: colour[1],
                b: colour[2],
                a: colour[3],
            }),
            store: wgpu::StoreOp::Store,
        },
    })
}

pub(crate) fn load_attachment(view: &TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
    Some(wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load: wgpu::LoadOp::Load,
            store: wgpu::StoreOp::Store,
        },
    })
}

pub(crate) fn pass<'a>(
    encoder: &'a mut CommandEncoder,
    label: &str,
    attachments: &[Option<wgpu::RenderPassColorAttachment<'_>>],
    depth: Option<wgpu::RenderPassDepthStencilAttachment<'_>>,
) -> wgpu::RenderPass<'a> {
    pass_with_timestamps(encoder, label, attachments, depth, None)
}

/// Opens an owned render pass with optional queries on the existing pass boundaries.
fn pass_with_timestamps<'a>(
    encoder: &'a mut CommandEncoder,
    label: &str,
    attachments: &[Option<wgpu::RenderPassColorAttachment<'_>>],
    depth: Option<wgpu::RenderPassDepthStencilAttachment<'_>>,
    timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
) -> wgpu::RenderPass<'a> {
    encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: attachments,
            depth_stencil_attachment: depth,
            timestamp_writes: timestamps,
            occlusion_query_set: None,
            multiview_mask: None,
        })
        .forget_lifetime()
}

/// Records the whole pack frame. Uniforms must have been written for this frame.
pub(crate) fn record_frame(
    device: &Device,
    queue: &Queue,
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    io: &FrameIo<'_>,
) {
    if let Some(scratch) = state.geometry_shader.as_mut() {
        scratch.begin();
    }
    let pack = Arc::clone(&state.pack);
    state.scene_bindings.prepare(
        device,
        &pack.host,
        &state.depth_parameters,
        io.scene_colour,
        io.scene_depth,
        io.destination_format,
    );
    write_depth_parameters(queue, &state.depth_parameters, io);
    // Passes before this frame's sample read the previous value.
    if let Some(center_depth) = &state.center_depth {
        center_depth.publish(encoder, &pack.center_depth.before, &state.bindings.uniforms);
    }
    state.targets.clear_images(encoder, &pack.custom_images);
    let geometry = io.geometry.as_ref().filter(|_| !pack.draws.is_empty());
    state
        .clears
        .begin(&pack, &state.targets, io.fog_color, geometry.is_some());
    let timestamps = io.timestamps;
    if !std::mem::replace(&mut state.set_up, true) {
        let size = super::dispatch::extent(ProgramGroup::Setup, state.targets.screen_size, None);
        run_steps(encoder, state, Steps::Setup, size, None);
    }
    if let Some(geometry) = geometry {
        bind_geometry(device, state, geometry);
        super::actors::prepare(device, queue, encoder, state, &geometry.actors);
        within_stage(
            timestamps,
            RuntimeStage::GpuShaderpackShadow,
            encoder,
            |encoder| {
                record_shadow(device, encoder, state, geometry);
                let shadow_size = super::dispatch::extent(
                    ProgramGroup::ShadowComposite,
                    state.targets.screen_size,
                    pack.shadow.as_ref().map(|shadow| shadow.slots.resolution),
                );
                run_steps(encoder, state, Steps::Shadowcomp, shadow_size, timestamps);
            },
        );
    }
    within_stage(
        timestamps,
        RuntimeStage::GpuShaderpackOpaque,
        encoder,
        |encoder| {
            run_steps(
                encoder,
                state,
                Steps::Prepare,
                state.targets.screen_size,
                timestamps,
            );
            match geometry {
                Some(geometry) => {
                    record_opaque(device, queue, encoder, state, geometry, timestamps);
                }
                None => {
                    copy_scene(
                        encoder,
                        &mut state.clears,
                        &pack,
                        &state.targets,
                        state.scene_bindings.current(),
                        io,
                    );
                    if let Some(center_depth) = &mut state.center_depth {
                        center_depth.sample_scene(
                            device,
                            encoder,
                            &pack.center_depth.after,
                            &state.bindings.uniforms,
                            io.scene_depth,
                            &state.depth_parameters,
                        );
                    }
                }
            }
        },
    );
    within_stage(
        timestamps,
        RuntimeStage::GpuShaderpackDeferred,
        encoder,
        |encoder| {
            run_steps(
                encoder,
                state,
                Steps::Deferred,
                state.targets.screen_size,
                timestamps,
            )
        },
    );
    if let Some(geometry) = geometry {
        within_stage(
            timestamps,
            RuntimeStage::GpuShaderpackTranslucent,
            encoder,
            |encoder| {
                record_translucent(device, encoder, state, geometry);
            },
        );
    }
    within_stage(
        timestamps,
        RuntimeStage::GpuShaderpackComposite,
        encoder,
        |encoder| record_composite(encoder, state, io),
    );
    if let Some(scratch) = state.geometry_shader.as_mut() {
        scratch.finish();
    }
}

/// `composite*` and `final`, the copy-back of buffers that end flipped (or the exchange of
/// their textures), and the screen's presentation into the view.
fn record_composite(encoder: &mut CommandEncoder, state: &mut ViewState, io: &FrameIo<'_>) {
    let pack = Arc::clone(&state.pack);
    run_steps(
        encoder,
        state,
        Steps::Composite,
        state.targets.screen_size,
        io.timestamps,
    );
    state.clears.finish(encoder);
    let targets = &state.targets;
    for &index in &pack.frame.swap_back {
        let Some(buffer) = targets.buffers[index as usize].as_ref() else {
            continue;
        };
        let main = buffer.texture(0);
        encoder.copy_texture_to_texture(
            buffer.texture(buffer.side(true)).as_image_copy(),
            main.as_image_copy(),
            main.size(),
        );
    }
    state.targets.swap_sides(&pack.frame.exchange);
    let targets = &state.targets;
    let source = io.scene_colour.texture();
    if io.viewport != [0, 0, source.width(), source.height()]
        && let Some((_, pipeline)) = pack
            .host
            .preserve
            .iter()
            .find(|(f, _)| *f == io.destination_format)
    {
        let group = state
            .scene_bindings
            .current()
            .preserve
            .as_ref()
            .expect("the preserve pipeline has bindings");
        let mut render = pass_with_timestamps(
            encoder,
            "shader pack preserve viewport exterior",
            &[blit_attachment(io.destination, None)],
            None,
            io.timestamps.and_then(|timestamps| {
                timestamps.shaderpack_render_pass(RuntimeStage::GpuShaderpackComposite)
            }),
        );
        render.set_pipeline(pipeline);
        render.set_bind_group(0, group, &[]);
        render.draw(0..3, 0..1);
    }
    let present = pack
        .host
        .present
        .iter()
        .find(|(f, _)| *f == io.destination_format);
    let group = state.bindings.present[targets.parity]
        .iter()
        .find(|(f, _)| *f == io.destination_format);
    if let (Some((_, pipeline)), Some((_, group))) = (present, group) {
        let mut render = pass_with_timestamps(
            encoder,
            "shader pack present",
            &[blit_attachment(io.destination, Some(io.viewport))],
            None,
            io.timestamps.and_then(|timestamps| {
                timestamps.shaderpack_render_pass(RuntimeStage::GpuShaderpackComposite)
            }),
        );
        let [x, y, w, h] = io.viewport.map(|v| v as f32);
        render.set_viewport(x, y, w, h, 0.0, 1.0);
        render.set_pipeline(pipeline);
        render.set_bind_group(0, group, &[]);
        render.draw(0..3, 0..1);
    }
}

/// Writes the projection planes and viewport used by depth conversion.
fn write_depth_parameters(queue: &Queue, buffer: &wgpu::Buffer, io: &FrameIo<'_>) {
    let far = io.render_distance.max(16.0) * FAR_PLANE_SCALE;
    let [x, y, w, h] = io.viewport.map(|v| v as f32);
    let parameters: SceneDepthParameters = [io.scene_near, GL_NEAR, far, 0.0, x, y, w, h];
    queue.write_buffer(buffer, 0, bytemuck::bytes_of(&parameters));
}

/// Which of the pack's pass lists to run.
#[derive(Clone, Copy)]
enum Steps {
    Setup,
    Shadowcomp,
    Prepare,
    Deferred,
    Composite,
}

/// Runs one pass list; compute passes size their dispatch from `size`.
fn run_steps(
    encoder: &mut CommandEncoder,
    state: &mut ViewState,
    steps: Steps,
    size: [u32; 2],
    timestamps: Option<&GpuTimestamps>,
) {
    let pack = Arc::clone(&state.pack);
    let start = pack.frame.composite_start;
    let (steps, groups, stage) = match steps {
        Steps::Setup => (
            &pack.setup[..],
            &state.bindings.setup[..],
            RuntimeStage::GpuShaderpackOpaque,
        ),
        Steps::Shadowcomp => (
            &pack.shadowcomp[..],
            &state.bindings.shadowcomp[..],
            RuntimeStage::GpuShaderpackShadow,
        ),
        Steps::Prepare => (
            &pack.frame.prepare[..],
            &state.bindings.prepare[..],
            RuntimeStage::GpuShaderpackOpaque,
        ),
        Steps::Deferred => (
            &pack.frame.post[..start],
            &state.bindings.post[..start],
            RuntimeStage::GpuShaderpackDeferred,
        ),
        Steps::Composite => (
            &pack.frame.post[start..],
            &state.bindings.post[start..],
            RuntimeStage::GpuShaderpackComposite,
        ),
    };
    let parity = state.targets.parity;
    for (step, groups) in steps.iter().zip(groups) {
        run_step(
            encoder,
            &mut state.clears,
            &pack,
            &state.targets,
            &state.bindings,
            step,
            &groups[parity],
            &mut state.skipped,
            size,
            timestamps,
            stage,
        );
    }
}

/// Copies the scene colour into `colortex0` and the scene depth into `depthtex*` and the
/// geometry depth, which `depthtex0` reads.
fn copy_scene(
    encoder: &mut CommandEncoder,
    clears: &mut clears::Clears,
    pack: &PackGpu,
    targets: &ViewTargets,
    bindings: &super::scene_bindings::SceneBindings,
    io: &FrameIo<'_>,
) {
    let host = &pack.host;
    if let Some(buffer) = targets.buffers[0].as_ref() {
        let view = &buffer.attachment[buffer.side(pack.frame.scene_alt & 1 != 0)];
        clears.overwrite(view);
        let mut render = pass_with_timestamps(
            encoder,
            "shader pack scene colour",
            &[blit_attachment(view, None)],
            None,
            io.timestamps.and_then(|timestamps| {
                timestamps.shaderpack_render_pass(RuntimeStage::GpuShaderpackOpaque)
            }),
        );
        render.set_pipeline(&host.scene_colour);
        render.set_bind_group(0, &bindings.colour, &[]);
        render.draw(0..3, 0..1);
    }
    if let Some(pipeline) = &host.scene_depth {
        let group = bindings
            .depth
            .as_ref()
            .expect("the depth pipeline has bindings");
        let attachments = targets
            .depth
            .each_ref()
            .map(|d| d.as_ref().and_then(|d| blit_attachment(&d.view, None)));
        let mut render = pass_with_timestamps(
            encoder,
            "shader pack scene depth",
            &attachments,
            None,
            io.timestamps.and_then(|timestamps| {
                timestamps.shaderpack_render_pass(RuntimeStage::GpuShaderpackOpaque)
            }),
        );
        render.set_pipeline(pipeline);
        render.set_bind_group(0, group, &[]);
        render.draw(0..3, 0..1);
    }
    if let Some(pipeline) = &host.scene_depth_attachment {
        let group = bindings
            .comparison_depth
            .as_ref()
            .expect("the comparison depth pipeline has bindings");
        let depths = targets.depth_compare.iter().flatten();
        for target in depths.chain(&targets.geometry_depth) {
            let depth = wgpu::RenderPassDepthStencilAttachment {
                view: &target.view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            };
            let mut render = pass_with_timestamps(
                encoder,
                "shader pack scene comparison depth",
                &[],
                Some(depth),
                io.timestamps.and_then(|timestamps| {
                    timestamps.shaderpack_render_pass(RuntimeStage::GpuShaderpackOpaque)
                }),
            );
            render.set_pipeline(pipeline);
            render.set_bind_group(0, group, &[]);
            render.draw(0..3, 0..1);
        }
    }
}

/// Regenerates the mip chain of a buffer's current side.
#[allow(
    clippy::too_many_arguments,
    reason = "one buffer mip chain and its timing"
)]
fn generate_mipmaps(
    encoder: &mut CommandEncoder,
    pack: &PackGpu,
    targets: &ViewTargets,
    bindings: &ViewBindings,
    index: u32,
    read_alt: u32,
    timestamps: Option<&GpuTimestamps>,
    stage: RuntimeStage,
) {
    let Some(buffer) = targets.buffers[index as usize].as_ref() else {
        return;
    };
    let side = buffer.side(read_alt & (1 << index) != 0);
    let Some(format) = pack.buffer_formats[index as usize] else {
        return;
    };
    let Some((_, pipeline)) = pack.host.downsample.iter().find(|(f, _)| *f == format) else {
        return;
    };
    let Some((_, _, groups)) = bindings.downsample[targets.parity]
        .iter()
        .find(|(b, s, _)| *b == index && *s == side)
    else {
        return;
    };
    for (level, group) in groups.iter().enumerate() {
        let target = &buffer.levels[side][level + 1];
        let mut render = pass_with_timestamps(
            encoder,
            "shader pack mipmap",
            &[blit_attachment(target, None)],
            None,
            timestamps.and_then(|timestamps| timestamps.shaderpack_render_pass(stage)),
        );
        render.set_pipeline(pipeline);
        render.set_bind_group(0, group, &[]);
        render.draw(0..3, 0..1);
    }
}

/// Runs one program; render passes whose attachments disagree in size are skipped (logged
/// once per program), as OpenGL cannot draw into them either. Render-relative compute
/// dispatches scale `size` ([`super::dispatch::extent`] of the program's group).
#[allow(clippy::too_many_arguments, reason = "one pass's frame state")]
fn run_step(
    encoder: &mut CommandEncoder,
    clears: &mut clears::Clears,
    pack: &PackGpu,
    targets: &ViewTargets,
    bindings: &ViewBindings,
    step: &PassStep,
    groups: &Groups,
    skipped: &mut BTreeSet<String>,
    size: [u32; 2],
    timestamps: Option<&GpuTimestamps>,
    stage: RuntimeStage,
) {
    let program = &pack.programs[step.program];
    if clears.inputs(pack, targets, program, step.read_alt, &step.mipmaps) {
        clears.flush(encoder);
    }
    for &index in &step.mipmaps {
        generate_mipmaps(
            encoder,
            pack,
            targets,
            bindings,
            index,
            step.read_alt,
            timestamps,
            stage,
        );
    }
    targets.take_snapshots(encoder, program, step.read_alt);
    match &program.pipeline {
        ProgramPipeline::Geometry | ProgramPipeline::Inert => {}
        ProgramPipeline::Compute(pipeline) => {
            let Some(dispatch) = &program.reflection.compute else {
                return;
            };
            let groups_count = super::dispatch::groups(dispatch, size);
            let mut compute = encoder
                .begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some(&program.name),
                    timestamp_writes: timestamps
                        .and_then(|timestamps| timestamps.shaderpack_compute_pass(stage)),
                })
                .forget_lifetime();
            compute.set_pipeline(pipeline);
            for (i, group) in groups.iter().enumerate() {
                if let Some(group) = group {
                    compute.set_bind_group(i as u32, group, &[]);
                }
            }
            compute.dispatch_workgroups(groups_count[0], groups_count[1], groups_count[2]);
        }
        ProgramPipeline::Render(pipeline) | ProgramPipeline::StoreOnly(pipeline) => {
            debug_assert!(!is_compute(pack, step));
            let mut size = None;
            let mut consistent = true;
            let mut attachments: Vec<_> =
                if matches!(program.pipeline, ProgramPipeline::StoreOnly(_)) {
                    size = Some(targets.screen_size);
                    vec![load_attachment(&targets.screen.view)]
                } else {
                    program
                        .color_targets
                        .iter()
                        .enumerate()
                        .map(|(location, present)| {
                            if !present {
                                return None;
                            }
                            let (view, extent, buffer_index) = if program.group
                                == ProgramGroup::Final
                            {
                                if location != 0 {
                                    return None;
                                }
                                (&targets.screen.view, targets.screen_size, 0)
                            } else {
                                let (index, alt) = step.writes.get(location).copied().flatten()?;
                                let buffer = targets.buffers[index as usize].as_ref()?;
                                (&buffer.attachment[buffer.side(alt)], buffer.size, index)
                            };
                            consistent &= *size.get_or_insert(extent) == extent;
                            if step.full_write & (1 << buffer_index) != 0 {
                                // Pack shaders cannot rely on the unsafe host-blit guarantee.
                                clear_attachment(view, [0.0; 4])
                            } else {
                                load_attachment(view)
                            }
                        })
                        .collect()
                };
            let Some(extent) = size.filter(|_| consistent) else {
                if skipped.insert(program.name.clone()) {
                    bevy::log::warn!(
                        target: "cinnabar::shaderpack",
                        pack = %pack.name, program = %program.name,
                        "skipped: no drawable outputs or outputs of different sizes"
                    );
                }
                return;
            };
            clears.fold(&mut attachments);
            let mut render = pass_with_timestamps(
                encoder,
                &program.name,
                &attachments,
                None,
                timestamps.and_then(|timestamps| timestamps.shaderpack_render_pass(stage)),
            );
            if let Some(scale) = &program.scale {
                // Rows are stored bottom-up, so the GL viewport origin maps unchanged.
                let [w, h] = extent.map(|v| v as f32);
                let x = (scale.offset[0] * w).clamp(0.0, w - 1.0);
                let y = (scale.offset[1] * h).clamp(0.0, h - 1.0);
                render.set_viewport(
                    x,
                    y,
                    (scale.scale * w).clamp(1.0, w - x),
                    (scale.scale * h).clamp(1.0, h - y),
                    0.0,
                    1.0,
                );
            }
            render.set_pipeline(pipeline);
            for (i, group) in groups.iter().enumerate() {
                if let Some(group) = group {
                    render.set_bind_group(i as u32, group, &[]);
                }
            }
            render.set_vertex_buffer(0, pack.quad.slice(..));
            render.draw(0..4, 0..1);
        }
    }
}

#[cfg(test)]
mod atlas_tests {
    use super::*;
    #[test]
    fn damaged_blocks_use_the_atlas_bound_to_their_draw() {
        let context = DrawContext {
            chunk_offset: Vec3::ZERO,
            atlas_size: [1024; 2],
            particle_atlas_size: [512; 2],
            crack_atlas_size: [256, 128],
            hand_projection: Mat4::IDENTITY,
        };
        assert_eq!(
            context.atlas_size(DrawKind::Effect(Effect::DamagedBlock)),
            [256, 128]
        );
        assert_eq!(context.atlas_size(DrawKind::TerrainSolid), [1024; 2]);
        assert_eq!(
            context.atlas_size(DrawKind::Effect(Effect::Particles)),
            [512; 2]
        );
    }
}

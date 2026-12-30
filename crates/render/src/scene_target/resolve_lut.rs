//! The device's own two-sample resolve, tabulated so a shader can resolve scene samples with the
//! exact bytes a render-pass resolve would write.
//!
//! Texel `(x, y)` resolves sample codes x and y. RGB resolves in linear light, alpha as UNORM.

use bevy::{
    prelude::*,
    render::{
        render_resource::TextureView,
        renderer::{RenderAdapter, RenderDevice, RenderQueue},
        view::ExtractedView,
    },
};
use wgpu::TextureFormat;

/// Codes per channel of an eight-bit target.
const CODES: u32 = 256;
/// A full 256² resolve can silently return zeros on the RX 570. Reuse one quadrant of scratch.
const QUADRANT: u32 = CODES / 2;

const SOURCE: &str = "
override quadrant: f32;
struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) tile: u32,
}
@vertex fn vertex(@builtin(vertex_index) index: u32, @builtin(instance_index) tile: u32) -> Vertex {
    let corner = vec2(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4(corner * 2.0 - 1.0, 0.0, 1.0), tile);
}
@fragment fn samples(in: Vertex, @builtin(sample_index) sample: u32) -> @location(0) vec4<f32> {
    let offset = (in.tile >> sample) & 1u;
    return vec4((floor(in.position[sample]) + f32(offset) * quadrant) / 255.0);
}";

/// Each byte order retains its own device resolve across presentation-mode switches.
#[derive(Resource, Default)]
pub(crate) struct ResolveLut(pub(super) Vec<TextureView>);

impl ResolveLut {
    /// The table must have been resolved through the same sRGB view as the scene.
    pub(crate) fn get(&self, format: TextureFormat) -> Option<&TextureView> {
        self.0.iter().find(|view| view.texture().format() == format)
    }
}

/// Both the sample storage and its sRGB view must support this resolve.
pub(super) fn resolve_flags(
    adapter: &wgpu::Adapter,
    format: TextureFormat,
) -> wgpu::TextureFormatFeatureFlags {
    let flags = adapter
        .get_texture_format_features(format.remove_srgb_suffix())
        .flags
        & adapter.get_texture_format_features(format).flags;
    if flags.contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE) {
        flags
    } else {
        wgpu::TextureFormatFeatureFlags::empty()
    }
}

type Encoded = (wgpu::TextureView, wgpu::CommandBuffer);

/// One build per format, including while views switch targets.
#[derive(Default)]
struct Pending {
    task: Option<bevy::tasks::Task<Option<Encoded>>>,
    failures: u32,
    wait: u32,
}

impl Pending {
    /// Only the render thread submits a completed, validated command buffer.
    fn advance(
        &mut self,
        device: &RenderDevice,
        queue: &wgpu::Queue,
        launch: impl FnOnce() -> bevy::tasks::Task<Option<Encoded>>,
    ) -> Option<wgpu::TextureView> {
        if self.wait > 0 {
            self.wait -= 1;
            return None;
        }
        let task = self.task.get_or_insert_with(launch);
        let encoded = bevy::tasks::futures::check_ready(task)?;
        self.task = None;
        let view = encoded.and_then(|encoded| submit(device, queue, encoded));
        if view.is_none() {
            self.failures = self.failures.saturating_add(1);
            self.wait = crate::gpu_allocation::retry_frames(self.failures);
        }
        view
    }
}

#[derive(Resource, Default)]
pub(super) struct ResolveLutBuilder {
    pending: Vec<(TextureFormat, Pending)>,
}

/// No GPU allocation is needed until a view actually uses two samples.
pub(super) fn init(mut commands: Commands, adapter: Res<RenderAdapter>, device: Res<RenderDevice>) {
    let pending = super::pipeline_formats(device.wgpu_device().adapter_info().backend)
        .filter(|format| {
            format.has_srgb_suffix()
                && device
                    .features()
                    .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
                && resolve_flags(&adapter, *format).sample_count_supported(2)
        })
        .map(|format| (format, Pending::default()))
        .collect();
    commands.insert_resource(ResolveLutBuilder { pending });
}

/// Build at most one table per format. Missing tables keep the ordinary resolve.
pub(super) fn build(
    mut commands: Commands,
    mut builder: ResMut<ResolveLutBuilder>,
    views: Query<(&Msaa, Option<&ExtractedView>)>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut tables: Option<ResMut<ResolveLut>>,
) {
    let mut first = ResolveLut::default();
    builder.pending.retain_mut(|(format, pending)| {
        let format = *format;
        if pending.task.is_none()
            && !views.iter().any(|(msaa, view)| {
                *msaa == Msaa::Sample2
                    && view.map_or(render_scene::SCENE_COLOR_FORMAT, |view| view.target_format)
                        == format
            })
        {
            return true;
        }
        let Some(view) = pending.advance(&device, &queue, || {
            let device = device.clone();
            crate::pipeline_warmup::compile_on_worker(move || prepare(&device, format))
        }) else {
            return true;
        };
        tables
            .as_deref_mut()
            .unwrap_or(&mut first)
            .0
            .push(view.into());
        false
    });
    if !first.0.is_empty() {
        commands.insert_resource(first);
    }
}

/// Label of the table's build, for its error scopes and allocation warnings.
const BUILD_LABEL: &str = "two-sample resolve table";
/// Label of the table's submission, checked in its own scopes after the build's.
const SUBMIT_LABEL: &str = "two-sample resolve table submission";

/// Steps of the table's build, in order; tests raise a real GPU error after any of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Textures,
    Views,
    Module,
    Pipeline,
    Encoder,
    Passes,
    Finish,
}

#[cfg(test)]
thread_local! {
    /// The step after which this thread's next build raises a validation error.
    pub(super) static FAULT_AFTER: std::cell::Cell<Option<Step>> = const { std::cell::Cell::new(None) };
    /// Builds this thread submitted.
    pub(super) static SUBMITTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Does nothing outside tests, which may raise a GPU error after any step.
#[cfg(not(test))]
fn fault_after(_: &wgpu::Device, _: Step) {}

/// Raises a real validation error after `step` when a test asked for one.
#[cfg(test)]
fn fault_after(gpu: &wgpu::Device, step: Step) {
    if FAULT_AFTER.get() == Some(step) {
        // A mapped buffer's size must be a multiple of four.
        let _ = gpu.create_buffer(&wgpu::BufferDescriptor {
            label: Some("resolve table test fault"),
            size: 3,
            usage: wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: true,
        });
    }
}

/// Runs both stages inline for standalone raster fixtures.
#[cfg(test)]
pub(crate) fn table(
    device: &RenderDevice,
    queue: &wgpu::Queue,
    format: TextureFormat,
) -> Option<wgpu::TextureView> {
    submit(device, queue, prepare(device, format)?)
}

/// Validation and allocation scopes stay on the worker that owns the entire build.
fn prepare(device: &RenderDevice, format: TextureFormat) -> Option<Encoded> {
    let bytes = u64::from(CODES * CODES + 3 * QUADRANT * QUADRANT) * 4;
    crate::gpu_allocation::fallible(device, BUILD_LABEL, bytes, || {
        encode(device.wgpu_device(), format)
    })
}

/// Publishes the view only after the submission itself has passed both error scopes.
fn submit(
    device: &RenderDevice,
    queue: &wgpu::Queue,
    (view, commands): Encoded,
) -> Option<wgpu::TextureView> {
    crate::gpu_allocation::fallible(device, SUBMIT_LABEL, 0, || {
        #[cfg(test)]
        SUBMITTED.set(SUBMITTED.get() + 1);
        queue.submit([commands]);
    })?;
    Some(view)
}

/// Creates the table's resources and encodes its construction, without submitting it.
fn encode(gpu: &wgpu::Device, format: TextureFormat) -> (wgpu::TextureView, wgpu::CommandBuffer) {
    let size = wgpu::Extent3d {
        width: QUADRANT,
        height: QUADRANT,
        depth_or_array_layers: 1,
    };
    let scratch = wgpu::TextureDescriptor {
        label: Some("two-sample resolve quadrant"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    };
    let resolved = gpu.create_texture(&scratch);
    let samples = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("two-sample resolve table samples"),
        sample_count: 2,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[format.remove_srgb_suffix()],
        ..scratch
    });
    let table = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some(BUILD_LABEL),
        size: wgpu::Extent3d {
            width: CODES,
            height: CODES,
            ..size
        },
        usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
        ..scratch
    });
    fault_after(gpu, Step::Textures);
    let encoded = samples.create_view(&wgpu::TextureViewDescriptor {
        format: Some(format.remove_srgb_suffix()),
        ..Default::default()
    });
    let linear = samples.create_view(&Default::default());
    let destination = resolved.create_view(&Default::default());
    let view = table.create_view(&Default::default());
    fault_after(gpu, Step::Views);
    let module = gpu.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(BUILD_LABEL),
        source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
    });
    fault_after(gpu, Step::Module);
    let pipeline = gpu.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("two-sample resolve table samples"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 2,
            ..Default::default()
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("samples"),
            compilation_options: wgpu::PipelineCompilationOptions {
                constants: &[("quadrant", f64::from(QUADRANT))],
                ..Default::default()
            },
            targets: &[Some(wgpu::ColorTargetState {
                format: format.remove_srgb_suffix(),
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    fault_after(gpu, Step::Pipeline);
    let mut encoder = gpu.create_command_encoder(&Default::default());
    fault_after(gpu, Step::Encoder);
    for tile in 0..4 {
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("two-sample resolve table samples"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &encoded,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.draw(0..3, tile..tile + 1);
        }
        // Write exact UNORM codes before resolving through the native sRGB attachment.
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(BUILD_LABEL),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &linear,
                depth_slice: None,
                resolve_target: Some(&destination),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Discard,
                },
            })],
            ..Default::default()
        });
        encoder.copy_texture_to_texture(
            resolved.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: (tile & 1) * QUADRANT,
                    y: (tile >> 1) * QUADRANT,
                    z: 0,
                },
                ..table.as_image_copy()
            },
            size,
        );
    }
    fault_after(gpu, Step::Passes);
    let commands = encoder.finish();
    fault_after(gpu, Step::Finish);
    (view, commands)
}

#[cfg(test)]
#[path = "resolve_lut_tests.rs"]
mod tests;

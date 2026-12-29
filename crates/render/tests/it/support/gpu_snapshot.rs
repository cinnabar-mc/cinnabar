#![allow(
    dead_code,
    reason = "shared GPU helpers serve different shader test targets"
)]

use crate::lightmap_texture;

use std::{
    borrow::Cow,
    collections::HashMap,
    future::Future,
    ops::Range,
    sync::Mutex,
    task::{Context, Poll, Waker},
};
use wgpu::util::DeviceExt;

pub const SNAPSHOT_SIDE: u32 = 256;
const LIGHTING_GROUP: u32 = 1;
const LIGHTMAP_SAMPLER: u32 = 3;
const POINT_LIGHT_BINDING: u32 = 2;
/// Color retained by pixels where a fixture fragment is discarded.
pub const CLEAR_COLOR: wgpu::Color = wgpu::Color {
    r: 0.12,
    g: 0.18,
    b: 0.25,
    a: 1.0,
};

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub backend: wgpu::Backend,
    /// Pipelines from earlier renders, keyed by shader source and pipeline state, so
    /// fixtures that render many frames compile each pipeline once. Software adapters
    /// spend seconds compiling a terrain pipeline.
    pipelines: Mutex<HashMap<(String, String), wgpu::RenderPipeline>>,
}

pub struct Draw<'a> {
    pub fragment: &'a str,
    pub vertices: Range<u32>,
    pub bindings: &'a [wgpu::BindGroupEntry<'a>],
    pub blend: Option<wgpu::BlendState>,
    pub write_depth: bool,
}

pub struct RasterState {
    /// Initial background for mask and colour witnesses.
    pub clear_color: wgpu::Color,
    /// Optional production actor fragment selected by the actor raster fixture.
    pub actor_fragment: Option<&'static str>,
    /// Optional separate module holding the fragment entry point.
    pub fragment_source: Option<String>,
    /// Optional blend replacing the actor material's own in the actor raster fixture.
    pub actor_blend: Option<wgpu::BlendState>,
    /// Optional dissolve companion, rendered with its independent coverage parameter.
    pub actor_companion: Option<render_model::ActorMaterial>,
    /// Optional material class words for the actor raster fixture; zeros bind when absent.
    pub actor_class: Option<Vec<u32>>,
    /// Optional attachment retained for a later pass to sample or probe.
    pub depth_target: Option<wgpu::Texture>,
    pub layout: Option<wgpu::PipelineLayout>,
    pub primitive: wgpu::PrimitiveState,
    pub depth_compare: wgpu::CompareFunction,
    /// Optional depth comparison for each draw in a mixed-material fixture.
    pub depth_compares: Vec<wgpu::CompareFunction>,
    pub write_mask: wgpu::ColorWrites,
    pub multisample: wgpu::MultisampleState,
    /// Optional per-draw polygon offsets, applied after clipping and rasterization.
    pub depth_biases: Vec<wgpu::DepthBiasState>,
    /// Optional instance range for each draw; absent ranges draw the first instance.
    pub instance_ranges: Vec<Range<u32>>,
}

pub struct DrawPipeline<'a> {
    pub vertex: &'a str,
    pub topology: wgpu::PrimitiveTopology,
}

struct RasterConfiguration<'a> {
    state: RasterState,
    pipelines: &'a [DrawPipeline<'a>],
    /// Per-draw shader sources; empty when every draw shares the one source.
    sources: &'a [&'a str],
}

impl Default for RasterState {
    fn default() -> Self {
        Self {
            clear_color: CLEAR_COLOR,
            actor_fragment: None,
            fragment_source: None,
            actor_blend: None,
            actor_companion: None,
            actor_class: None,
            depth_target: None,
            layout: None,
            primitive: Default::default(),
            depth_compare: wgpu::CompareFunction::GreaterEqual,
            depth_compares: Vec::new(),
            write_mask: wgpu::ColorWrites::ALL,
            multisample: Default::default(),
            depth_biases: Vec::new(),
            instance_ranges: Vec::new(),
        }
    }
}

/// Polls wgpu futures without an additional executor dependency.
fn finish<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::yield_now();
    }
}

#[allow(
    clippy::print_stderr,
    reason = "names the missing GPU fixture when the test skips; test-exempt where render's unit tests include this file"
)]
fn fixture_adapter<T>(name: &str, result: Result<T, wgpu::RequestAdapterError>) -> Option<T> {
    match result {
        Ok(adapter) => Some(adapter),
        Err(error @ wgpu::RequestAdapterError::NotFound { .. }) => {
            eprintln!("skipping {name}: missing native GPU adapter fixture ({error})");
            None
        }
        Err(error) => panic!("{name}: GPU fixture adapter request failed: {error}"),
    }
}

/// Fixtures supply their own lightmap view and atmosphere in group zero. Group one
/// supplies the shared clamp sampler and a disabled point light when the draw uses them.
fn lighting_bindings(
    source: &str,
    vertex: &str,
    fragment: &str,
    explicit: bool,
) -> (Option<u32>, bool) {
    let module = naga::front::wgsl::parse_str(source).expect("fixture shader parses");
    let binding = |slot| {
        module.global_variables.iter().find(|(_, global)| {
            global
                .binding
                .as_ref()
                .is_some_and(|binding| binding.group == LIGHTING_GROUP && binding.binding == slot)
        })
    };
    let point = binding(POINT_LIGHT_BINDING)
        .filter(|(_, global)| global.name.as_deref() == Some("world_point_light"));
    let sampler = binding(LIGHTMAP_SAMPLER).filter(|(_, global)| {
        matches!(
            module.types[global.ty].inner,
            naga::TypeInner::Sampler { .. }
        )
    });
    if point.is_none() && sampler.is_none() {
        return (None, false);
    }
    let info = (!explicit).then(|| {
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("fixture shader validates")
    });
    let used = |handle: naga::Handle<naga::GlobalVariable>| {
        info.as_ref().is_none_or(|info| {
            module
                .entry_points
                .iter()
                .enumerate()
                .any(|(index, entry)| {
                    ((entry.stage == naga::ShaderStage::Vertex && entry.name == vertex)
                        || (entry.stage == naga::ShaderStage::Fragment && entry.name == fragment))
                        && !info.get_entry_point(index)[handle].is_empty()
                })
        })
    };
    let size = point
        .filter(|(handle, _)| used(*handle))
        .map(|(_, global)| {
            let naga::TypeInner::Struct { span, .. } = module.types[global.ty].inner else {
                panic!("point-light uniform must be a struct");
            };
            span
        });
    (size, sampler.is_some_and(|(handle, _)| used(handle)))
}

impl Gpu {
    /// Keeps explicit fixture layouts compatible with the shared world lighting group.
    pub fn lighting_layout(&self) -> wgpu::BindGroupLayout {
        self.device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("fixture lighting"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: POINT_LIGHT_BINDING,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: LIGHTMAP_SAMPLER,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            })
    }

    /// A zeroed, and so disabled, world point-light uniform sized for `source`'s declaration,
    /// for fixtures that remap the point-light binding into their own group.
    pub fn disabled_point_light(&self, source: &str) -> wgpu::Buffer {
        let size = lighting_bindings(source, "", "", true)
            .0
            .expect("fixture declares the world point light");
        self.zeroed_point_light(size)
    }

    /// Allocates a zero-initialized point-light uniform; zero disables every source.
    fn zeroed_point_light(&self, size: u32) -> wgpu::Buffer {
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("disabled fixture point light"),
            size: u64::from(size),
            usage: wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        })
    }

    /// Uploads the same truncated RGBA texture as the renderer.
    pub fn lightmap(&self, values: &[f32]) -> wgpu::TextureView {
        let raw: &[[f32; 4]; 256] = bytemuck::cast_slice(values)
            .try_into()
            .expect("256 RGBA light entries");
        let view = lightmap_texture::create(&self.device);
        lightmap_texture::upload(
            &self.queue,
            &view,
            &render_model::native_lightmap_texels(raw),
        );
        view
    }

    /// Uses the production sampler for both inferred and manually supplied fixture layouts.
    pub fn lightmap_sampler(&self) -> wgpu::Sampler {
        lightmap_texture::sampler(&self.device)
    }

    /// Uploads `frame` with its fog colour appended in encoded RGB, as production does.
    pub fn atmosphere(&self, frame: render_scene::AtmosphereFrame) -> wgpu::Buffer {
        let mut words: Vec<f32> = bytemuck::cast_slice(bytemuck::bytes_of(&frame)).to_vec();
        words.extend(render_model::celestial::rgb_to_gamma(frame.fog_color()));
        words.push(0.0);
        self.buffer(&words, wgpu::BufferUsages::UNIFORM)
    }

    /// Creates a physical device for explicitly requested snapshot fixtures.
    pub fn new() -> Option<Self> {
        Self::for_fixture("native GPU snapshot")
    }

    /// Skips absent hardware while preserving adapter, device and rendering errors.
    pub fn for_fixture(name: &str) -> Option<Self> {
        Self::for_fixture_with(name, wgpu::Features::empty())
    }

    /// As [`Self::for_fixture`], enabling whichever of `features` the adapter offers.
    pub fn for_fixture_with(name: &str, features: wgpu::Features) -> Option<Self> {
        Self::for_fixture_with_limits(name, features, wgpu::Limits::default())
    }

    /// As [`Self::for_fixture_with`], with the production renderer's raised `limits`.
    pub fn for_fixture_with_limits(
        name: &str,
        features: wgpu::Features,
        limits: wgpu::Limits,
    ) -> Option<Self> {
        Self::for_fixture_with_adapter(name, features, limits).map(|(gpu, _)| gpu)
    }

    /// Retains format capabilities for fixtures checking all supported coverage patterns.
    pub fn for_fixture_with_adapter(
        name: &str,
        features: wgpu::Features,
        limits: wgpu::Limits,
    ) -> Option<(Self, wgpu::Adapter)> {
        let descriptor = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        Self::for_fixture_on(name, &wgpu::Instance::new(descriptor), features, limits)
    }

    /// As [`Self::for_fixture_with_adapter`], on an instance with the fixture's own flags.
    #[allow(
        clippy::print_stderr,
        reason = "names the missing GPU fixture when the test skips; test-exempt where render's unit tests include this file"
    )]
    pub fn for_fixture_on(
        name: &str,
        instance: &wgpu::Instance,
        features: wgpu::Features,
        limits: wgpu::Limits,
    ) -> Option<(Self, wgpu::Adapter)> {
        let adapter = fixture_adapter(
            name,
            finish(instance.request_adapter(&wgpu::RequestAdapterOptions::default())),
        )?;
        if adapter.get_info().backend == wgpu::Backend::Noop {
            eprintln!("skipping {name}: missing native GPU adapter fixture (Noop adapter)");
            return None;
        }
        let descriptor = wgpu::DeviceDescriptor {
            required_features: adapter.features() & features,
            required_limits: limits,
            ..Default::default()
        };
        let (device, queue) = finish(adapter.request_device(&descriptor))
            .unwrap_or_else(|error| panic!("{name}: GPU fixture device creation failed: {error}"));
        let backend = adapter.get_info().backend;
        Some((Self::from_device(device, queue, backend), adapter))
    }

    /// Wraps a device a fixture requested itself.
    pub fn from_device(device: wgpu::Device, queue: wgpu::Queue, backend: wgpu::Backend) -> Self {
        Self {
            device,
            queue,
            backend,
            pipelines: Mutex::default(),
        }
    }

    /// Uploads raw storage words, such as packed quads, for a fixture.
    pub fn words(&self, data: &[u32], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(data),
                usage,
            })
    }

    /// Executes a compute witness and reads its output binding as four-word records.
    pub fn compute_readback(
        &self,
        source: &str,
        bindings: &[wgpu::BindGroupEntry<'_>],
        output_binding: u32,
        records: usize,
        invocations: u32,
    ) -> Vec<[u32; 4]> {
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None,
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None,
                layout: None,
                module: &module,
                entry_point: Some("witness"),
                compilation_options: Default::default(),
                cache: None,
            });
        let output = self.words(
            &vec![0; records * 4],
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        );
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: output.size(),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut entries = bindings.to_vec();
        entries.push(wgpu::BindGroupEntry {
            binding: output_binding,
            resource: output.as_entire_binding(),
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(invocations, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, output.size());
        self.queue.submit([encoder.finish()]);
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        bytemuck::cast_slice(&readback.slice(..).get_mapped_range().unwrap()).to_vec()
    }

    /// Uploads the packed production uniform or vertex words used by a fixture.
    pub fn buffer(&self, data: &[f32], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(data),
                usage,
            })
    }

    /// A zeroed 1x1 2D texture for bindings a draw never samples.
    pub fn blank_texture_view(&self) -> wgpu::TextureView {
        self.device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    /// Renders production entry points with reverse depth, then reads their actual pixels.
    pub fn render(&self, source: &str, vertex: &str, draws: &[Draw<'_>]) -> Vec<u8> {
        self.render_with_state(source, vertex, draws, RasterState::default())
    }

    /// Applies the requested raster state, including sample count and alpha-to-coverage.
    pub fn render_with_state(
        &self,
        source: &str,
        vertex: &str,
        draws: &[Draw<'_>],
        state: RasterState,
    ) -> Vec<u8> {
        self.render_to_format(
            source,
            vertex,
            draws,
            wgpu::TextureFormat::Rgba8Unorm,
            RasterConfiguration {
                state,
                pipelines: &[],
                sources: &[],
            },
        )
    }

    /// Renders mixed primitives through each draw's production vertex entry point.
    pub fn render_mixed(
        &self,
        source: &str,
        draws: &[Draw<'_>],
        pipelines: &[DrawPipeline<'_>],
    ) -> Vec<u8> {
        assert_eq!(draws.len(), pipelines.len());
        self.render_to_format(
            source,
            "",
            draws,
            wgpu::TextureFormat::Rgba8Unorm,
            RasterConfiguration {
                state: RasterState::default(),
                pipelines,
                sources: &[],
            },
        )
    }

    /// Renders each draw through its own shader source and vertex entry point
    /// into one shared colour and depth target, as separate world passes do.
    pub fn render_sources(
        &self,
        sources: &[&str],
        draws: &[Draw<'_>],
        pipelines: &[DrawPipeline<'_>],
        state: RasterState,
    ) -> Vec<u8> {
        assert_eq!(draws.len(), sources.len());
        assert_eq!(draws.len(), pipelines.len());
        self.render_to_format(
            "",
            "",
            draws,
            wgpu::TextureFormat::Rgba8Unorm,
            RasterConfiguration {
                state,
                pipelines,
                sources,
            },
        )
    }

    /// Renders separate shader modules into one ordinary sRGB colour and depth target.
    pub fn render_sources_srgb(
        &self,
        sources: &[&str],
        draws: &[Draw<'_>],
        pipelines: &[DrawPipeline<'_>],
    ) -> Vec<u8> {
        assert_eq!(draws.len(), sources.len());
        assert_eq!(draws.len(), pipelines.len());
        self.render_to_format(
            "",
            "",
            draws,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            RasterConfiguration {
                state: RasterState::default(),
                pipelines,
                sources,
            },
        )
    }

    /// Exercises the same hardware transfer as Bevy's ordinary sRGB target.
    pub fn render_srgb(&self, source: &str, vertex: &str, draws: &[Draw<'_>]) -> Vec<u8> {
        self.render_srgb_with_state(source, vertex, draws, RasterState::default())
    }

    /// Renders sRGB fixtures with the production colour mask and depth state.
    pub fn render_srgb_with_state(
        &self,
        source: &str,
        vertex: &str,
        draws: &[Draw<'_>],
        state: RasterState,
    ) -> Vec<u8> {
        self.render_to_format(
            source,
            vertex,
            draws,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            RasterConfiguration {
                state,
                pipelines: &[],
                sources: &[],
            },
        )
    }

    /// Resolves multisampled production draws before inspecting their final pixels.
    pub fn render_with_samples(
        &self,
        source: &str,
        vertex: &str,
        draws: &[Draw<'_>],
        samples: u32,
    ) -> Vec<u8> {
        self.render_to_format(
            source,
            vertex,
            draws,
            wgpu::TextureFormat::Rgba8Unorm,
            RasterConfiguration {
                state: RasterState {
                    multisample: wgpu::MultisampleState {
                        count: samples,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                pipelines: &[],
                sources: &[],
            },
        )
    }

    fn render_to_format(
        &self,
        source: &str,
        vertex: &str,
        draws: &[Draw<'_>],
        target_format: wgpu::TextureFormat,
        configuration: RasterConfiguration<'_>,
    ) -> Vec<u8> {
        let RasterConfiguration {
            state,
            pipelines,
            sources,
        } = configuration;
        let module = |source: &str| {
            self.device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: None,
                    source: wgpu::ShaderSource::Wgsl(Cow::Owned(source.to_owned())),
                })
        };
        let size = wgpu::Extent3d {
            width: SNAPSHOT_SIDE,
            height: SNAPSHOT_SIDE,
            depth_or_array_layers: 1,
        };
        let texture = |format, usage, sample_count| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
        };
        let target = texture(
            target_format,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            1,
        );
        let multisampled = (state.multisample.count > 1).then(|| {
            texture(
                target_format,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                state.multisample.count,
            )
        });
        let depth = state.depth_target.clone().unwrap_or_else(|| {
            texture(
                wgpu::TextureFormat::Depth32Float,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                state.multisample.count,
            )
        });
        let view = target.create_view(&Default::default());
        let multisampled_view = multisampled
            .as_ref()
            .map(|texture| texture.create_view(&Default::default()));
        let depth_view = depth.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (index, draw) in draws.iter().enumerate() {
            let entry = pipelines.get(index);
            let source = sources.get(index).copied().unwrap_or(source);
            let mut primitive = state.primitive;
            if let Some(entry) = entry {
                primitive.topology = entry.topology;
            }
            let vertex = entry.map_or(vertex, |entry| entry.vertex);
            let depth_compare = state
                .depth_compares
                .get(index)
                .copied()
                .unwrap_or(state.depth_compare);
            let bias = state.depth_biases.get(index).copied().unwrap_or_default();
            let create = || {
                let shader = module(source);
                let fragment = state.fragment_source.as_deref().map(module);
                self.device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: None,
                        layout: state.layout.as_ref(),
                        vertex: wgpu::VertexState {
                            module: &shader,
                            entry_point: Some(vertex),
                            compilation_options: Default::default(),
                            buffers: &[],
                        },
                        primitive,
                        depth_stencil: Some(wgpu::DepthStencilState {
                            format: wgpu::TextureFormat::Depth32Float,
                            depth_write_enabled: Some(draw.write_depth),
                            depth_compare: Some(depth_compare),
                            stencil: Default::default(),
                            bias,
                        }),
                        multisample: state.multisample,
                        fragment: Some(wgpu::FragmentState {
                            module: fragment.as_ref().unwrap_or(&shader),
                            entry_point: Some(draw.fragment),
                            compilation_options: Default::default(),
                            targets: &[Some(wgpu::ColorTargetState {
                                format: target_format,
                                blend: draw.blend,
                                write_mask: state.write_mask,
                            })],
                        }),
                        multiview_mask: None,
                        cache: None,
                    })
            };
            // The cache key holds neither an explicit layout nor a separate fragment module.
            let pipeline = if state.layout.is_some() || state.fragment_source.is_some() {
                create()
            } else {
                let key = format!(
                    "{vertex}|{}|{target_format:?}|{primitive:?}|{}|{depth_compare:?}|{bias:?}|{:?}|{:?}|{:?}",
                    draw.fragment,
                    draw.write_depth,
                    state.multisample,
                    draw.blend,
                    state.write_mask
                );
                self.pipelines
                    .lock()
                    .expect("pipeline cache lock")
                    .entry((source.to_owned(), key))
                    .or_insert_with(create)
                    .clone()
            };
            let (size, sampled) =
                lighting_bindings(source, vertex, draw.fragment, state.layout.is_some());
            let lighting = (size.is_some() || sampled).then(|| {
                let point = size.map(|size| self.zeroed_point_light(size));
                let sampler = sampled.then(|| self.lightmap_sampler());
                let mut entries = Vec::new();
                if let Some(buffer) = &point {
                    entries.push(wgpu::BindGroupEntry {
                        binding: POINT_LIGHT_BINDING,
                        resource: buffer.as_entire_binding(),
                    });
                }
                if let Some(sampler) = &sampler {
                    entries.push(wgpu::BindGroupEntry {
                        binding: LIGHTMAP_SAMPLER,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    });
                }
                self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("fixture lighting"),
                    layout: &pipeline.get_bind_group_layout(LIGHTING_GROUP),
                    entries: &entries,
                })
            });
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: draw.bindings,
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: multisampled_view.as_ref().unwrap_or(&view),
                    depth_slice: None,
                    resolve_target: multisampled_view.as_ref().map(|_| &view),
                    ops: wgpu::Operations {
                        load: if index == 0 {
                            wgpu::LoadOp::Clear(state.clear_color)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if index == 0 {
                            wgpu::LoadOp::Clear(0.0)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            if let Some(lighting) = &lighting {
                pass.set_bind_group(LIGHTING_GROUP, lighting, &[]);
            }
            pass.draw(
                draw.vertices.clone(),
                state.instance_ranges.get(index).cloned().unwrap_or(0..1),
            );
        }
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(SNAPSHOT_SIDE) * u64::from(SNAPSHOT_SIDE) * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SNAPSHOT_SIDE * 4),
                    rows_per_image: Some(SNAPSHOT_SIDE),
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        readback
            .slice(..)
            .get_mapped_range()
            .expect("readback buffer is mapped")
            .to_vec()
    }
}

/// Saves diagnostic pixels outside git when an offline snapshot run requests them.
#[cfg(test)]
pub fn save(name: &str, pixels: &[u8]) {
    if let Some(directory) = std::env::var_os("CINNABAR_REVIEW_SNAPSHOT_DIR") {
        image::save_buffer(
            std::path::PathBuf::from(directory).join(format!("{name}.png")),
            pixels,
            SNAPSHOT_SIDE,
            SNAPSHOT_SIDE,
            image::ColorType::Rgba8,
        )
        .unwrap();
    }
}

/// Packs the minimal imported View layout used by standalone shader validation. `matrix` projects
/// world positions for a view whose axes are the world's.
pub fn view(matrix: bevy::math::Mat4, eye: bevy::math::Vec3) -> Vec<f32> {
    let clip_from_view = matrix.as_dmat4() * bevy::math::DMat4::from_translation(eye.as_dvec3());
    pack_view(matrix, clip_from_view.as_mat4(), eye)
}

/// As [`view`] for an eye between two 32-bit positions, with the projection offset by what rounding
/// took from it, as the renderer does. `matrix` projects offsets from the eye.
pub fn exact_view(matrix: bevy::math::Mat4, eye: bevy::math::DVec3) -> Vec<f32> {
    let rounded = eye.as_vec3();
    let from = |origin: bevy::math::DVec3| {
        (matrix.as_dmat4() * bevy::math::DMat4::from_translation(-origin)).as_mat4()
    };
    pack_view(
        from(rounded.as_dvec3()),
        from(eye - rounded.as_dvec3()),
        rounded,
    )
}

fn pack_view(
    clip_from_world: bevy::math::Mat4,
    clip_from_view: bevy::math::Mat4,
    eye: bevy::math::Vec3,
) -> Vec<f32> {
    use bevy::math::{Mat4, Vec4};
    // Sky rays cross the view plane one block ahead at their clip position.
    let view_from_clip = Mat4::from_cols(Vec4::X, Vec4::Y, Vec4::W, Vec4::Z);
    let mut words = Vec::new();
    for matrix in [
        clip_from_world,
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        Mat4::IDENTITY,
        clip_from_view,
        view_from_clip,
    ] {
        words.extend(matrix.to_cols_array());
    }
    words.extend([
        eye.x,
        eye.y,
        eye.z,
        1.0,
        0.0,
        0.0,
        SNAPSHOT_SIDE as f32,
        SNAPSHOT_SIDE as f32,
    ]);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_admission_skips_only_a_missing_adapter() {
        let missing = wgpu::RequestAdapterError::NotFound {
            active_backends: wgpu::Backends::empty(),
            requested_backends: wgpu::Backends::empty(),
            supported_backends: wgpu::Backends::empty(),
            no_fallback_backends: wgpu::Backends::empty(),
            no_adapter_backends: wgpu::Backends::empty(),
            incompatible_surface_backends: wgpu::Backends::empty(),
        };
        assert_eq!(
            fixture_adapter::<()>("missing-adapter policy", Err(missing)),
            None
        );
        assert_eq!(fixture_adapter("present-adapter policy", Ok(())), Some(()));
    }

    #[test]
    #[should_panic(expected = "GPU fixture adapter request failed")]
    fn fixture_admission_preserves_other_adapter_errors() {
        fixture_adapter::<()>(
            "adapter-error policy",
            Err(wgpu::RequestAdapterError::EnvNotSet),
        );
    }
}

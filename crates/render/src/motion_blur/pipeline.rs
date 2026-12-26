use super::{MSAA_SHADER, SHADER, history::ExposureUniform};
use bevy::{
    prelude::*,
    render::{render_resource::*, renderer::RenderDevice},
};
use std::{collections::HashMap, mem::size_of};

#[derive(Resource)]
pub(super) struct BlurPipeline {
    layouts: [BindGroupLayoutDescriptor; 2],
    footprint_layouts: [BindGroupLayoutDescriptor; 3],
    resolve_layout: BindGroupLayoutDescriptor,
    pub sampler: Sampler,
    variants: HashMap<(TextureFormat, u32), CachedRenderPipelineId>,
    footprint_variants: Option<[CachedRenderPipelineId; 3]>,
    resolve_variant: Option<CachedRenderPipelineId>,
    neutral_motion: HashMap<u32, (Texture, TextureView)>,
}

impl BlurPipeline {
    /// Retains all reduction layouts so unchanged preparation allocates nothing.
    pub fn footprint_layouts(&self) -> [&BindGroupLayoutDescriptor; 3] {
        self.footprint_layouts.each_ref()
    }

    /// Returns the row, tile and dilation variants shared by every source sample count.
    pub fn footprint(&mut self, cache: &PipelineCache) -> [CachedRenderPipelineId; 3] {
        *self
            .footprint_variants
            .get_or_insert_with(|| super::footprint::queue(cache))
    }

    /// Selects the raw coverage and depth bindings for the once-per-pixel resolve.
    pub fn resolve_layout(&self) -> &BindGroupLayoutDescriptor {
        &self.resolve_layout
    }

    /// All multisampled inputs share the same single-sample output pipeline.
    pub fn resolve(
        &mut self,
        cache: &PipelineCache,
        samples: u32,
    ) -> Option<CachedRenderPipelineId> {
        (samples > 1).then(|| {
            *self
                .resolve_variant
                .get_or_insert_with(|| super::resolve::queue(cache))
        })
    }

    /// Actorless views bind a tiny texture and skip reading it in the exposure shader.
    pub fn neutral_motion(&mut self, device: &RenderDevice, samples: u32) -> TextureView {
        self.neutral_motion
            .entry(samples)
            .or_insert_with(|| {
                let texture = device.create_texture(&TextureDescriptor {
                    label: Some("empty actor velocity"),
                    size: Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: TextureDimension::D2,
                    format: crate::actor_render::motion::MOTION_FORMAT,
                    usage: TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT,
                    texture_binding_view_dimension: None,
                    view_formats: &[],
                });
                let view = texture.create_view(&Default::default());
                (texture, view)
            })
            .1
            .clone()
    }
    /// A direct gather samples scene depth. An MSAA gather reads the resolved depth pair.
    pub fn layout(&self, samples: u32) -> &BindGroupLayoutDescriptor {
        &self.layouts[usize::from(samples > 1)]
    }

    pub fn specialize(
        &mut self,
        cache: &PipelineCache,
        format: TextureFormat,
        samples: u32,
    ) -> CachedRenderPipelineId {
        if let Some(&id) = self.variants.get(&(format, samples)) {
            return id;
        }
        let layout = self.layout(samples).clone();
        *self.variants.entry((format, samples)).or_insert_with(|| {
            let shader = if samples > 1 { MSAA_SHADER } else { SHADER };
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("camera velocity exposure".into()),
                layout: vec![layout],
                vertex: VertexState {
                    shader: shader.clone(),
                    entry_point: Some("vertex".into()),
                    ..default()
                },
                fragment: Some(FragmentState {
                    shader,
                    entry_point: Some("fragment".into()),
                    targets: vec![Some(ColorTargetState {
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    ..default()
                }),
                multisample: MultisampleState {
                    count: samples,
                    ..default()
                },
                ..default()
            })
        })
    }
}

pub(super) fn init(mut commands: Commands, device: Res<RenderDevice>) {
    let layouts = [false, true].map(|resolved| {
        BindGroupLayoutDescriptor::new(
            "camera velocity exposure",
            &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(SamplerBindingType::Filtering),
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 3,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(size_of::<ExposureUniform>() as u64),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 5,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 6,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 7,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: if resolved {
                            TextureSampleType::Float { filterable: false }
                        } else {
                            TextureSampleType::Depth
                        },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        )
    });
    commands.insert_resource(BlurPipeline {
        layouts,
        footprint_layouts: super::footprint::layouts(),
        resolve_layout: super::resolve::layout(),
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("camera exposure linear clamp"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        variants: HashMap::default(),
        footprint_variants: None,
        resolve_variant: None,
        neutral_motion: HashMap::default(),
    });
}

impl crate::pipeline_warmup::PrewarmPipelines for BlurPipeline {
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        let format = view.format;
        ids.push(self.specialize(cache, format, view.msaa.samples()));
        for id in self.footprint(cache) {
            ids.push(id);
        }
        if let Some(id) = self.resolve(cache, view.msaa.samples()) {
            ids.push(id);
        }
        Ok(())
    }
}

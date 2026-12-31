//! Immutable native phase commands. Only the contents of the clock uniforms advance directly.
use super::*;
use crate::actor_render::phase::{DrawActorCommands, DrawTransparentActorCommands};
use crate::block_entity::BlockEntityGpu;
use crate::{actor_render, chunk::transparent::gamma_pass, cloud_render, nametag_render};
use bevy::{
    core_pipeline::core_3d::Opaque3dBatchSetKey,
    render::{
        render_phase::{DrawFunctions, DrawFunctionsInternal, SortedRenderPhase},
        render_resource::PipelineCache,
        renderer::RenderDevice,
        view::ViewUniformOffset,
    },
};
use std::{collections::HashMap, ops::Range};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum TransparentPassTarget {
    LinearColor,
    EncodedSrgb,
}

#[derive(Clone, PartialEq)]
pub(crate) struct RawDraw {
    pub(super) pipeline: wgpu::RenderPipeline,
    pub(super) layout: wgpu::PipelineLayout,
    pub(super) groups: [Option<(wgpu::BindGroup, Option<u32>)>; 3],
    pub(crate) vertices: [Option<(wgpu::Buffer, u64)>; 2],
    /// With an index binding, range addresses indices and the last field is base vertex.
    pub(crate) index: Option<(wgpu::Buffer, wgpu::IndexFormat, u64, i32)>,
    pub(super) range: Range<u32>,
    pub(super) instances: Range<u32>,
}

#[derive(Default, PartialEq)]
pub(crate) struct Draws {
    /// Number of early terrain draws preceding each non-terrain command.
    pub(super) opaque: Vec<(usize, RawDraw)>,
    pub(super) transparent: Vec<(TransparentPassTarget, RawDraw)>,
    pub(crate) actor_clock: Option<wgpu::Buffer>,
    pub(super) nametag_clock: Option<wgpu::Buffer>,
    pub(crate) receipts: usize,
    layouts: HashMap<wgpu::RenderPipeline, wgpu::PipelineLayout>,
}

impl Draws {
    /// Require the same clock owners before advancing either fraction.
    pub(super) fn clocks_ready(&self, world: &World, tick: f32) -> bool {
        let actor = self.actor_clock.as_ref();
        let names = self.nametag_clock.as_ref();
        (actor.is_none() && names.is_none())
            || (0.0..=1.0).contains(&tick)
                && actor.is_none_or(|b| actor_render::clock_buffer(world) == Some(b))
                && names.is_none_or(|b| nametag_render::clock_buffer(world) == Some(b))
    }
}

pub(crate) struct Capture<'a> {
    pub(crate) world: &'a World,
    pub(crate) entity: Entity,
    pub(crate) cache: &'a PipelineCache,
    pub(crate) draws: Draws,
    pub(crate) light: Option<&'a wgpu::BindGroup>,
    offset: u32,
    device: &'a wgpu::Device,
    old: Option<&'a Draws>,
    pub(super) opaque_rejected: bool,
    pub(super) early: Option<usize>,
    pub(super) target: Option<TransparentPassTarget>,
}

impl<'a> Capture<'a> {
    /// Reuse layouts only from the previous publication and the current capture.
    pub(super) fn new(world: &'a World, entity: Entity, old: Option<&'a Draws>) -> Option<Self> {
        Some(Self {
            world,
            entity,
            cache: world.get_resource()?,
            draws: Draws::default(),
            light: world
                .get_resource::<crate::lighting::LightmapGpu>()
                .map(|g| &*g.bind_group),
            offset: world.get::<ViewUniformOffset>(entity)?.offset,
            device: world.get_resource::<RenderDevice>()?.wgpu_device(),
            old,
            opaque_rejected: false,
            early: None,
            target: None,
        })
    }

    /// Only Vulkan has witnessed the additional phase commands and their attachment transitions.
    pub(super) fn admitted(&self, backend: wgpu::Backend) -> bool {
        self.early.is_none() && self.target.is_none() || backend == wgpu::Backend::Vulkan
    }

    /// Group zero uses the camera offset. Higher groups are static.
    pub(crate) fn push(
        &mut self,
        pipeline: &wgpu::RenderPipeline,
        groups: &[&wgpu::BindGroup],
        range: Range<u32>,
        instances: Range<u32>,
    ) -> &mut RawDraw {
        let layouts = &mut self.draws.layouts;
        let layout = layouts.entry(pipeline.clone()).or_insert_with(|| {
            if let Some(layout) = self.old.and_then(|old| old.layouts.get(pipeline)) {
                return layout.clone();
            }
            let layouts: [_; 3] = std::array::from_fn(|i| {
                (i < groups.len()).then(|| pipeline.get_bind_group_layout(i as u32))
            });
            self.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("native phase"),
                    bind_group_layouts: &layouts.each_ref().map(Option::as_ref)[..groups.len()],
                    immediate_size: 0,
                })
        });
        let draw = RawDraw {
            pipeline: pipeline.clone(),
            layout: layout.clone(),
            groups: std::array::from_fn(|i| {
                groups
                    .get(i)
                    .map(|g| ((**g).clone(), (i == 0).then_some(self.offset)))
            }),
            vertices: [None, None],
            index: None,
            range,
            instances,
        };
        if let Some(target) = self.target {
            self.draws.transparent.push((target, draw));
            &mut self.draws.transparent.last_mut().unwrap().1
        } else {
            self.draws.opaque.push((self.early.unwrap(), draw));
            &mut self.draws.opaque.last_mut().unwrap().1
        }
    }

    /// Unknown non-mesh commands invalidate the complete recording.
    pub(crate) fn opaque(
        &mut self,
        key: &Opaque3dBatchSetKey,
        item: Entity,
        early: usize,
        functions: &DrawFunctionsInternal<Opaque3d>,
    ) -> Option<()> {
        self.opaque_rejected = true;
        if item != self.entity {
            return None;
        }
        self.early = Some(early);
        let pipeline = self.cache.get_render_pipeline(key.pipeline)?;
        let id = Some(key.draw_function);
        if id == functions.get_id::<DrawActorCommands>() {
            actor_render::phase::capture(self, None)
        } else if crate::dropped_item_render::capture(self, key, functions).is_some() {
            Some(())
        } else {
            let blocks = self.world.get_resource::<BlockEntityGpu>()?;
            blocks.capture(self, key.draw_function, functions, pipeline)
        }?;
        self.opaque_rejected = false;
        Some(())
    }

    /// Classify with the tracked pass and keep the sorted phase's exact iteration order.
    pub(super) fn transparent(&mut self, phase: &SortedRenderPhase<Transparent3d>) -> Option<()> {
        if phase.items.is_empty() {
            return Some(());
        }
        let world = self.world;
        let modes = gamma_pass::native_draws(world);
        let names = nametag_render::draw_function(world);
        let functions = world.get_resource::<DrawFunctions<Transparent3d>>()?.read();
        for item in phase.items.values() {
            if item.batch_range.len() != 1 {
                return None;
            }
            let id = Some(item.draw_function);
            self.target = Some(if modes.encoded(item.draw_function) {
                TransparentPassTarget::EncodedSrgb
            } else {
                TransparentPassTarget::LinearColor
            });
            // Mixed terrain can use a ready batch pipeline while the ordinary one compiles.
            if item.indexed {
                crate::chunk::pipeline::replay::transparent(self, item, &functions)?;
                continue;
            }
            let pipeline = self.cache.get_render_pipeline(item.pipeline)?;
            if id == names {
                let gpu = world.get_resource::<nametag_render::NametagGpu>()?;
                let (group, vertices, instances) = gpu.replay(item.batch_range.start)?;
                self.draws.nametag_clock = Some(nametag_render::clock_buffer(world)?.clone());
                self.push(pipeline, &[group], vertices, instances);
            } else if id == functions.get_id::<cloud_render::DrawCloudCommands>() {
                let gpu = world.get_resource::<cloud_render::CloudGpu>()?;
                let cloud = gpu.views.get(&item.entity.0)?;
                let count = cloud.record_count.checked_mul(6)?;
                self.push(pipeline, &[cloud.bind_group.as_ref()?], 0..count, 0..1);
            } else if id == functions.get_id::<DrawTransparentActorCommands>() {
                actor_render::phase::capture(self, Some(item))?;
            } else if let Some((group, range)) =
                crate::particle_render::replay(world, item, &functions)
            {
                self.push(pipeline, &[group, self.light?], 0..6, range);
            } else {
                let blocks = world.get_resource::<BlockEntityGpu>()?;
                blocks.capture_transparent(self, item.draw_function, &functions, pipeline)?;
            }
        }
        Some(())
    }
}

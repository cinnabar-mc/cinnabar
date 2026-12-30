//! Bounded owner-only actor coverage, using the scene's exact meshes, poses and cutouts.

pub(crate) mod hand;
use super::*;
use bevy::render::render_resource::BufferInitDescriptor;
use bevy::{
    camera::MainPassResolutionOverride,
    core_pipeline::{Core3d, Core3dSystems},
    prelude::{SubApp, SystemSet},
    render::{
        camera::ExtractedCamera,
        render_resource::RenderPassDepthStencilAttachment,
        renderer::{RenderContext, ViewQuery},
        view::ViewDepthStencilTexture,
    },
};
use mod_api::drawing::{
    DrawingHandle, MAX_MASK_ATTACHMENT_BYTES, MAX_MASK_VERTICES, MaskDepth, MaskEntity,
};
use mod_render::masks::Subjects;
use std::collections::{BTreeMap, HashMap};

pub(crate) const FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const PLACEMENT_BYTES: u64 = std::mem::size_of::<[f32; 4]>() as u64;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    actor: ActorPipelineKey,
    depth: MaskDepth,
}

impl SpecializerKey for Key {
    const IS_CANONICAL: bool = false;
    type Canonical = (ActorPipelineContract, MaskDepth);
}

struct MaskSpecializer;

/// The mask pass's own group. The companion depth, given by its sample mode, is present only in
/// the dissolve-colour pass, so the prepass never binds the private depth it writes.
fn mask_layout(companion_multisampled: Option<bool>) -> BindGroupLayoutDescriptor {
    let mut entries = vec![BindGroupLayoutEntry {
        binding: 0,
        visibility: ShaderStages::VERTEX,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: BufferSize::new(PLACEMENT_BYTES),
        },
        count: None,
    }];
    entries.extend(
        companion_multisampled.map(|multisampled| BindGroupLayoutEntry {
            binding: 1,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Depth,
                view_dimension: TextureViewDimension::D2,
                multisampled,
            },
            count: None,
        }),
    );
    BindGroupLayoutDescriptor::new("mask placement", &entries)
}

/// Identifies the private companion independently of authored material flags.
fn dissolve_depth(material: u32) -> bool {
    material & assets::EntityRenderMaterialState::KIND_MASK
        == assets::EntityRenderMaterial::DissolveDepth as u32
}

impl Specializer<RenderPipeline> for MaskSpecializer {
    type Key = Key;

    /// Preserves scene coverage and culling while replacing its colour and depth-write policy.
    fn specialize(
        &self,
        key: Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Key>, BevyError> {
        let contract = ActorPipelineSpecializer.specialize(key.actor, descriptor)?;
        let dissolve = key.actor.material & assets::EntityRenderMaterialState::KIND_MASK
            == assets::EntityRenderMaterial::DissolveColor as u32;
        descriptor.layout.push(mask_layout(
            dissolve.then_some(key.actor.msaa.samples() > 1),
        ));
        descriptor
            .vertex
            .shader_defs
            .push(bevy::shader::ShaderDefVal::Bool("ACTOR_MASK".into(), true));
        if dissolve_depth(key.actor.material) {
            descriptor
                .depth_stencil
                .as_mut()
                .unwrap()
                .depth_write_enabled = Some(true);
            descriptor.fragment.as_mut().unwrap().targets.clear();
            return Ok((contract, key.depth));
        }
        let depth = descriptor.depth_stencil.as_mut().unwrap();
        depth.depth_write_enabled = Some(false);
        depth.depth_compare = Some(if key.depth == MaskDepth::Always {
            CompareFunction::Always
        } else {
            CompareFunction::GreaterEqual
        });
        let fragment = descriptor.fragment.as_mut().unwrap();
        fragment.entry_point = Some("actor_mask_fragment".into());
        if dissolve {
            fragment.shader_defs.push(bevy::shader::ShaderDefVal::Bool(
                "MASK_DISSOLVE".into(),
                true,
            ));
            fragment.shader_defs.push(bevy::shader::ShaderDefVal::Bool(
                "MASK_DISSOLVE_MSAA".into(),
                key.actor.msaa.samples() > 1,
            ));
        }
        fragment.shader_defs.push(bevy::shader::ShaderDefVal::Bool(
            "MASK_BLEND".into(),
            key.actor.raster().blend.is_some(),
        ));
        let component = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Max,
        };
        fragment.targets[0] = Some(ColorTargetState {
            format: FORMAT,
            blend: Some(wgpu::BlendState {
                color: component,
                alpha: component,
            }),
            write_mask: ColorWrites::ALL,
        });
        Ok((contract, key.depth))
    }
}

/// One view and one owner's immutable-depth mask; every frame clears it before sampling.
#[derive(Clone)]
pub(crate) struct MaskTarget {
    texture: Texture,
    render_view: TextureView,
    _resolved: Option<Texture>,
    pub(crate) view: TextureView,
    dissolve_view: TextureView,
    /// The placement with the companion depth the dissolve-colour pass samples.
    dissolve_binding: Option<BindGroup>,
    placement: Buffer,
    uploaded_placement: [f32; 4],
    placement_binding: BindGroup,
    draws: Vec<Vec<(crate::actor::gpu::ActorDrawSpan, CachedRenderPipelineId)>>,
    subjects: Subjects,
    remaining_vertices: u64,
    frame_generation: u64,
    ready: bool,
    /// Whether a selected actor cannot draw yet. A first-person draw still publishes without it.
    actors_pending: bool,
    encoded: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ledger: Option<mod_render::GpuLedger>,
    _allocation: mod_render::GpuAllocation<()>,
}

impl MaskTarget {
    /// Accounts for all samples and the resolve attachment before allocating either texture.
    fn new(
        device: &RenderDevice,
        cache: &PipelineCache,
        depth: &ViewDepthStencilTexture,
        ledger: Option<&mod_render::GpuLedger>,
    ) -> Option<Self> {
        let size = depth.texture().size();
        let samples = depth.texture().sample_count();
        let bytes = mod_render::masks::attachment_bytes(size.width, size.height, samples)?;
        let allocation =
            mod_render::GpuAllocation::new(ledger, bytes.checked_add(PLACEMENT_BYTES)?, || {
                Some(())
            })?;
        let allocate = |samples| {
            device.create_texture(&TextureDescriptor {
                label: Some("owner actor mask"),
                size,
                mip_level_count: 1,
                sample_count: samples,
                dimension: TextureDimension::D2,
                format: FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            })
        };
        let (texture, resolved, dissolve) =
            gpu_allocation::checked(device, "owner actor mask", bytes, || {
                (
                    allocate(samples),
                    (samples > 1).then(|| allocate(1)),
                    device.create_texture(&TextureDescriptor {
                        label: Some("private mask dissolve depth"),
                        size,
                        mip_level_count: 1,
                        sample_count: samples,
                        dimension: TextureDimension::D2,
                        format: CORE_3D_DEPTH_FORMAT,
                        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                        texture_binding_view_dimension: None,
                        view_formats: &[],
                    }),
                )
            })?;
        let render_view = texture.create_view(&default());
        let view = resolved.as_ref().map_or_else(
            || render_view.clone(),
            |texture| texture.create_view(&default()),
        );
        let placement = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("mask placement"),
            contents: bytemuck::cast_slice(&[0.0f32; 4]),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        let placement_binding = device.create_bind_group(
            "mask placement",
            &cache.get_bind_group_layout(&mask_layout(None)),
            &[BindGroupEntry {
                binding: 0,
                resource: placement.as_entire_binding(),
            }],
        );
        Some(Self {
            texture,
            render_view,
            _resolved: resolved,
            view,
            dissolve_view: dissolve.create_view(&default()),
            dissolve_binding: None,
            placement,
            uploaded_placement: [0.0; 4],
            placement_binding,
            draws: Vec::new(),
            subjects: Subjects::default(),
            remaining_vertices: 0,
            frame_generation: 0,
            ready: false,
            actors_pending: false,
            encoded: Default::default(),
            ledger: ledger.cloned(),
            _allocation: allocation,
        })
    }

    /// Keeps this attachment group's charge alive while a consumer retains its sampled view.
    pub(crate) fn allocation(&self) -> mod_render::GpuAllocation<()> {
        self._allocation.clone()
    }

    /// Whether anything can publish. Only a frame without a native first-person draw or selected
    /// actors is known to be empty; one that cannot draw yet leaves the mask missing.
    fn part_ready(&self, captured: bool, replayed: bool) -> bool {
        replayed || !self.actors_pending && (!captured || !self.draws.is_empty())
    }

    /// Reallocates on physical size or sample-count changes, never by logical UI dimensions.
    fn matches(&self, depth: &ViewDepthStencilTexture) -> bool {
        self.texture.size() == depth.texture().size()
            && self.texture.sample_count() == depth.texture().sample_count()
    }
}

#[derive(Resource)]
pub(crate) struct MaskGpu {
    hands: hand::Views,
    hand_pipelines: hand::Pipelines,
    variants: Variants<RenderPipeline, MaskSpecializer>,
    pub(crate) targets: HashMap<(Entity, DrawingHandle), MaskTarget>,
    pub(crate) attachment_bytes: u64,
}

impl FromWorld for MaskGpu {
    /// Shares actor bind layouts and shader ownership; no new mesh buffers are allocated.
    fn from_world(world: &mut World) -> Self {
        world.init_resource::<ActorPipeline>();
        let descriptor =
            actor_pipeline_descriptor(world.resource::<ActorPipeline>().bind_group_layout.clone());
        Self {
            hands: default(),
            hand_pipelines: default(),
            variants: Variants::new(MaskSpecializer, descriptor),
            targets: HashMap::new(),
            attachment_bytes: 0,
        }
    }
}

impl MaskGpu {
    /// Returns only an admitted owner's ready mask in this view; absent masks skip the effect.
    pub(crate) fn sample(&self, view: Entity, handle: DrawingHandle) -> Option<&TextureView> {
        let target = self.targets.get(&(view, handle))?;
        (target.ready && target.encoded.load(std::sync::atomic::Ordering::Relaxed))
            .then_some(&target.view)
    }

    /// Allocates consumers before draw encoding; this view is never handed to a guest here.
    pub(crate) fn planned(&self, view: Entity, handle: DrawingHandle) -> Option<&TextureView> {
        let target = self.targets.get(&(view, handle))?;
        target.ready.then_some(&target.view)
    }
}

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MaskLabel;

/// Installs preparation once; the post-pass owner installs the per-view draw schedule.
pub(super) fn install(app: &mut SubApp) {
    app.add_systems(
        RenderStartup,
        bevy::render::init_gpu_resource::<MaskGpu>
            .after(bevy::render::init_gpu_resource::<ActorPipeline>),
    )
    .add_systems(
        Render,
        (prepare, hand::warm)
            .chain()
            .run_if(masks_due)
            .in_set(RenderSystems::PrepareBindGroups)
            .after(prepare_actor_bind_group),
    );
    install_graph(app.world_mut());
}

#[derive(Resource)]
struct Installed;

/// Runs mask preparation while the scene requests masks, and while any attachment or charge
/// remains so the pass that retires them still runs once the last mask leaves.
fn masks_due(
    scene: Option<Res<render_scene::ModRenderScene>>,
    masks: Option<Res<MaskGpu>>,
) -> bool {
    masks.is_none_or(|masks| !masks.targets.is_empty() || masks.attachment_bytes != 0)
        || scene.is_some_and(|scene| !scene.masks.is_empty())
}

/// Encodes mask passes only for retained attachments; the draw visits nothing otherwise.
fn masks_retained(masks: Option<Res<MaskGpu>>) -> bool {
    masks.is_some_and(|masks| !masks.targets.is_empty())
}

/// Draws masks after the world and hand, before any mod post effect or UI consumes them.
pub(crate) fn install_graph(world: &mut World) {
    if world.contains_resource::<Installed>() {
        return;
    }
    if world
        .try_schedule_scope(Core3d, |_, schedule| {
            schedule.add_systems(
                draw.run_if(masks_retained)
                    .in_set(MaskLabel)
                    .after(Core3dSystems::PostProcess)
                    .before(crate::mod_render::ModPassLabel)
                    .before(crate::ui_render::UiOverlayLabel),
            );
        })
        .is_ok()
    {
        world.insert_resource(Installed);
    }
}

/// Matches every layer of one actor incarnation; runtime ID reuse cannot inherit membership.
fn selected(mask: &mod_render::masks::Mask, identity: &render_model::ActorRenderIdentity) -> bool {
    mask.authorized()
        && mask.entities.contains(&MaskEntity {
            connection: identity.session_id,
            dimension: identity.dimension,
            runtime_id: identity.runtime_id,
            spawn_revision: identity.spawn_revision.get(),
        })
}

/// Identical authorized unions and depth policy can share attachments without sharing handles.
fn compatible(a: &mod_render::masks::Mask, b: &mod_render::masks::Mask) -> bool {
    a.session.connection == b.session.connection
        && a.session.dimension == b.session.dimension
        && a.depth == b.depth
        && a.subjects == b.subjects
        && a.entities == b.entities
        && a.position == b.position
}

/// Keeps fitting coverage groups, offering each owner one group before its next.
fn admit_groups(groups: &mut Vec<&mod_render::masks::Mask>, bytes: Option<u64>) -> u64 {
    let Some(bytes) = bytes.filter(|bytes| *bytes != 0) else {
        groups.clear();
        return 0;
    };
    let capacity = (MAX_MASK_ATTACHMENT_BYTES / bytes) as usize;
    if groups.len() > capacity {
        let mut counts = BTreeMap::<u64, usize>::new();
        let mut ordered: Vec<_> = groups
            .drain(..)
            .map(|mask| {
                let round = counts.entry(mask.handle.owner).or_default();
                let entry = (*round, mask);
                *round += 1;
                entry
            })
            .collect();
        ordered.sort_by_key(|(round, mask)| (*round, mask.handle.owner, mask.handle.slot));
        groups.extend(ordered.into_iter().take(capacity).map(|(_, mask)| mask));
    }
    bytes * groups.len() as u64
}

/// Selects only admitted draw spans, splitting shared spans at authorized entity boundaries.
/// A closing mask draws nothing visible, so it adds no coverage.
fn selection(
    mask: &mod_render::masks::Mask,
    gpu: &ActorGpu,
) -> Option<Vec<crate::actor::gpu::ActorDrawSpan>> {
    if mask.entities.is_empty() {
        return Some(Vec::new());
    }
    if gpu.instance_count == 0 {
        return None;
    }
    let mut draws = Vec::new();
    let mut vertices = 0u64;
    for span in if gpu.mask_spans.is_empty() {
        &gpu.spans
    } else {
        &gpu.mask_spans
    } {
        if span.material & crate::actor::material::CLOSING_MASK != 0 {
            continue;
        }
        for first in span.first..span.first.checked_add(span.count)? {
            let entry = gpu.manifest.get(first as usize)?;
            if !selected(mask, &entry.identity) {
                continue;
            }
            vertices = vertices.checked_add(u64::from(span.vertex_count))?;
            if vertices > MAX_MASK_VERTICES {
                return None;
            }
            draws.push(crate::actor::gpu::ActorDrawSpan {
                first,
                count: 1,
                ..*span
            });
        }
    }
    Some(draws)
}

/// Reuses the body's final render root for every layer of a translated mask.
fn displacement(mask: &mod_render::masks::Mask, gpu: &ActorGpu) -> [f32; 4] {
    let Some(position) = mask.position else {
        return [0.; 4];
    };
    gpu.manifest
        .iter()
        .zip(gpu.instances.iter())
        .find(|(entry, _)| {
            entry.identity.layer == render_model::ACTOR_LAYER_BODY
                && selected(mask, &entry.identity)
        })
        .map_or([0.; 4], |(_, instance)| {
            [
                position[0] - instance.world_from_actor[0][3],
                position[1] - instance.world_from_actor[1][3],
                position[2] - instance.world_from_actor[2][3],
                0.,
            ]
        })
}

/// Reclaims revoked owners/views before charging a complete frame's attachments.
pub(crate) fn prepare(
    scene: Option<Res<render_scene::ModRenderScene>>,
    gpu: Option<Res<ActorGpu>>,
    mut masks: ResMut<MaskGpu>,
    uploads: crate::upload_staging::FrameUploads,
    cache: Res<PipelineCache>,
    views: Query<(Entity, &Msaa, &ViewDepthStencilTexture)>,
) {
    masks.hands.clear();
    let device = &*uploads.device;
    let mut retired = Vec::new();
    let (Some(scene), Some(gpu)) = (scene, gpu) else {
        let old = std::mem::take(&mut masks.targets);
        if !old.is_empty() {
            crate::device_poll::on_frame_complete(&uploads.queue, move || drop(old));
        }
        masks.attachment_bytes = 0;
        return;
    };
    let active: Vec<_> = scene
        .masks
        .iter()
        .filter(|mask| {
            mask.authorized() && (!mask.entities.is_empty() || mask.subjects != Subjects::default())
        })
        .collect();
    let costs = views
        .iter()
        .try_fold((0u64, 0u64), |(coverage, halo), (_, _, depth)| {
            let size = depth.texture().size();
            Some((
                coverage.checked_add(mod_render::masks::attachment_bytes(
                    size.width,
                    size.height,
                    depth.texture().sample_count(),
                )?)?,
                halo.checked_add(mod_render::masks::halo_bytes(size.width, size.height)?)?,
            ))
        });
    let same_group = |a: &mod_render::masks::Mask, b: &mod_render::masks::Mask| {
        compatible(a, b)
            && mod_render::GpuReservation::ledger_for(&scene.gpu_reservations, a.handle.owner)
                == mod_render::GpuReservation::ledger_for(&scene.gpu_reservations, b.handle.owner)
    };
    let mut groups: Vec<&mod_render::masks::Mask> = Vec::new();
    for mask in &active {
        if !groups.iter().any(|other| same_group(mask, other)) {
            groups.push(mask);
        }
    }
    // Bounds global attachment storage across all views before admitting coverage groups.
    masks.attachment_bytes = admit_groups(&mut groups, costs.map(|(coverage, _)| coverage));
    // A previous union can split into several groups. Keep each old attachment for
    // at most one representative before rebuilding this frame's shared aliases.
    let mut retained = std::collections::HashSet::new();
    retired.extend(
        masks
            .targets
            .extract_if(|(view, handle), target| {
                !(views.contains(*view)
                    && groups.iter().any(|mask| mask.handle == *handle)
                    && retained.insert((*view, target.view.id())))
            })
            .map(|(_, target)| target),
    );
    for (entity, msaa, depth) in &views {
        for mask in &active {
            if !groups.iter().any(|group| same_group(mask, group)) {
                if let Some(old) = masks.targets.remove(&(entity, mask.handle)) {
                    retired.push(old);
                }
                continue;
            }
            let key = (entity, mask.handle);
            if let Some(group) = groups
                .iter()
                .find(|group| same_group(mask, group) && group.handle != mask.handle)
                && let Some(target) = masks.targets.get(&(entity, group.handle)).cloned()
            {
                masks.targets.insert(key, target);
                continue;
            }
            if masks.targets.get(&key).is_none_or(|target| {
                !target.matches(depth)
                    || target.ledger.as_ref()
                        != mod_render::GpuReservation::ledger_for(
                            &scene.gpu_reservations,
                            mask.handle.owner,
                        )
            }) {
                if let Some(old) = masks.targets.remove(&key) {
                    retired.push(old);
                }
                let Some(target) = MaskTarget::new(
                    device,
                    &cache,
                    depth,
                    mod_render::GpuReservation::ledger_for(
                        &scene.gpu_reservations,
                        mask.handle.owner,
                    ),
                ) else {
                    continue;
                };
                masks.targets.insert(key, target);
            }
            let spans = selection(mask, &gpu);
            let mut draws = BTreeMap::<_, Vec<_>>::new();
            let named = mask.subjects != Subjects::default();
            // Over budget skips the whole mask, but undrawn actors leave a named subject alone.
            let admitted = spans.is_some() || named && gpu.instance_count == 0;
            let mut actors_ready = spans.is_some();
            for span in spans.into_iter().flatten() {
                let actor = ActorPipelineKey {
                    msaa: *msaa,
                    format: render_scene::SCENE_COLOR_FORMAT,
                    material: span.material,
                    raster: span.raster,
                };
                let Ok(id) = masks.variants.specialize(
                    &cache,
                    Key {
                        actor,
                        depth: mask.depth,
                    },
                ) else {
                    actors_ready = false;
                    continue;
                };
                actors_ready &= cache.get_render_pipeline(id).is_some();
                actors_ready &=
                    (span.page == 0 || gpu.artwork_current) && gpu.bind_groups(span.page).is_some();
                let kind = span.material & assets::EntityRenderMaterialState::KIND_MASK;
                let companion = dissolve_depth(span.material)
                    || kind == assets::EntityRenderMaterial::DissolveColor as u32;
                let owner = companion.then(|| render_model::ActorRenderIdentity {
                    layer: 0,
                    ..gpu.manifest[span.first as usize].identity
                });
                draws.entry(owner).or_default().push((span, id));
            }
            if named && admitted {
                masks.hands.entry(entity).or_default();
            }
            let target = masks.targets.get_mut(&key).unwrap();
            target.subjects = mask.subjects;
            if named {
                target.remaining_vertices = MAX_MASK_VERTICES
                    - draws
                        .values()
                        .flatten()
                        .map(|(span, _)| u64::from(span.vertex_count))
                        .sum::<u64>();
            }
            let displacement = displacement(mask, &gpu);
            if bytemuck::bytes_of(&target.uploaded_placement) != bytemuck::bytes_of(&displacement) {
                uploads.write(&target.placement, 0, bytemuck::bytes_of(&displacement));
                target.uploaded_placement = displacement;
            }
            if target.dissolve_binding.is_none() {
                target.dissolve_binding =
                    gpu_allocation::checked(device, "mask dissolve binding", 0, || {
                        device.create_bind_group(
                            "mask dissolve binding",
                            &cache.get_bind_group_layout(&mask_layout(Some(msaa.samples() > 1))),
                            &[
                                BindGroupEntry {
                                    binding: 0,
                                    resource: target.placement.as_entire_binding(),
                                },
                                BindGroupEntry {
                                    binding: 1,
                                    resource: BindingResource::TextureView(&target.dissolve_view),
                                },
                            ],
                        )
                    });
            }
            actors_ready &= target.dissolve_binding.is_some();
            target.actors_pending = !actors_ready;
            target.ready = admitted && (named || actors_ready);
            target.draws = if actors_ready {
                draws.into_values().collect()
            } else {
                Vec::new()
            };
            target
                .encoded
                .store(false, std::sync::atomic::Ordering::Relaxed);
            target.frame_generation = gpu.frame_generation;
        }
    }
    if !retired.is_empty() {
        crate::device_poll::on_frame_complete(&uploads.queue, move || drop(retired));
    }
}

/// Only the last coverage pass publishes the union and retires its MSAA samples.
fn coverage_ops(first: bool, resolve: bool) -> wgpu::Operations<wgpu::Color> {
    wgpu::Operations {
        load: if first {
            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
        } else {
            wgpu::LoadOp::Load
        },
        store: if resolve {
            wgpu::StoreOp::Discard
        } else {
            wgpu::StoreOp::Store
        },
    }
}

/// Private depth prepasses never touch this attachment.
fn coverage_attachment(
    target: &MaskTarget,
    index: usize,
    count: usize,
) -> RenderPassColorAttachment<'_> {
    let resolve = index + 1 == count && target.texture.sample_count() > 1;
    RenderPassColorAttachment {
        view: &target.render_view,
        depth_slice: None,
        resolve_target: resolve.then_some(&target.view),
        ops: coverage_ops(index == 0, resolve),
    }
}

#[test]
fn coverage_preserves_intermediate_samples_and_single_sample_output() {
    for first in [true, false] {
        for resolve in [true, false] {
            let ops = coverage_ops(first, resolve);
            assert_eq!(matches!(ops.load, wgpu::LoadOp::Clear(_)), first);
            assert_eq!(ops.store == wgpu::StoreOp::Discard, resolve);
        }
    }
}

/// Clears even an empty or unavailable selection so a previous silhouette is never reused.
fn draw(
    world: &World,
    query: ViewQuery<(
        &ViewDepthStencilTexture,
        &ExtractedCamera,
        Option<&MainPassResolutionOverride>,
    )>,
    mut context: RenderContext,
) -> bevy::ecs::error::Result {
    let entity = query.entity();
    let (depth, camera, resolution) = query.into_inner();
    let (Some(masks), Some(gpu), Some(lightmap), Some(offset), Some(cache)) = (
        world.get_resource::<MaskGpu>(),
        world.get_resource::<ActorGpu>(),
        world.get_resource::<crate::lighting::LightmapGpu>(),
        world.get::<ViewUniformOffset>(entity),
        world.get_resource::<PipelineCache>(),
    ) else {
        return Ok(());
    };
    let mut drawn = std::collections::HashSet::new();
    for ((owner_view, _), target) in &masks.targets {
        if *owner_view != entity || !drawn.insert(target.view.id()) {
            continue;
        }
        let ready = target.ready && target.frame_generation == gpu.frame_generation;
        let viewport = crate::render_bounds::camera_viewport(
            camera.viewport.as_ref(),
            resolution,
            crate::render_bounds::extent(&target.render_view),
        );
        let captured = (target.subjects != Subjects::default())
            .then(|| masks.hands.get(&entity)?.get())
            .flatten();
        let ready = ready
            && captured.is_none_or(|frame| {
                frame
                    .vertices()
                    .is_some_and(|n| n <= target.remaining_vertices)
            });
        let hand = captured
            .filter(|_| ready)
            .and_then(|frame| frame.replay(cache, &masks.hand_pipelines, target.subjects));
        // Either part of a mixed mask draws while the other compiles or loads.
        let ready = ready && target.part_ready(captured.is_some(), hand.is_some());
        let Some(viewport) = viewport
            .as_ref()
            .filter(|_| ready && (!target.draws.is_empty() || hand.is_some()))
        else {
            let attachments = [Some(coverage_attachment(target, 0, 1))];
            drop(context.begin_tracked_render_pass(RenderPassDescriptor {
                label: Some("clear empty actor coverage"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            }));
            if ready && target.draws.is_empty() && viewport.is_some() {
                target
                    .encoded
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            continue;
        };
        if let Some(replay) = &hand
            && replay
                .encode(world, &mut context, target, offset.offset)
                .is_none()
        {
            continue;
        }
        let first = usize::from(hand.is_some());
        for (index, draws) in target.draws.iter().enumerate() {
            let paired = draws.iter().any(|(span, _)| {
                let kind = span.material & assets::EntityRenderMaterialState::KIND_MASK;
                dissolve_depth(span.material)
                    || kind == assets::EntityRenderMaterial::DissolveColor as u32
            });
            for prepass in [true, false] {
                if prepass && !paired {
                    continue;
                }
                // A depth-only group between coverage writers neither clears nor resolves.
                if !prepass
                    && paired
                    && index + first != 0
                    && (index + 1 != target.draws.len() || target.texture.sample_count() == 1)
                    && draws.iter().all(|(span, _)| dissolve_depth(span.material))
                {
                    continue;
                }
                let mut attachment = depth.get_attachment(wgpu::StoreOp::Store);
                attachment.depth_ops = Some(wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                });
                let private_depth = RenderPassDepthStencilAttachment {
                    view: &target.dissolve_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                };
                let attachments = [Some(coverage_attachment(
                    target,
                    index + first,
                    target.draws.len() + first,
                ))];
                let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
                    label: Some(if prepass {
                        "private mask dissolve depth"
                    } else {
                        "owner actor coverage"
                    }),
                    color_attachments: if prepass { &[] } else { &attachments },
                    depth_stencil_attachment: Some(if prepass {
                        private_depth
                    } else {
                        attachment
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_camera_viewport(viewport);
                pass.set_scissor_rect(
                    viewport.physical_position.x,
                    viewport.physical_position.y,
                    viewport.physical_size.x,
                    viewport.physical_size.y,
                );
                let mut bound = None;
                let mut page = None;
                for (span, id) in draws {
                    if dissolve_depth(span.material) != prepass {
                        continue;
                    }
                    let Some(pipeline) = cache.get_render_pipeline(*id) else {
                        continue;
                    };
                    let Some((frame, artwork)) = gpu.bind_groups(span.page) else {
                        continue;
                    };
                    let mask = if !prepass && paired {
                        target.dissolve_binding.as_ref().unwrap()
                    } else {
                        &target.placement_binding
                    };
                    phase::bind_pipeline(&mut pass, &mut bound, (*id, pipeline));
                    if page.is_none() {
                        pass.set_bind_group(0, frame, &[offset.offset]);
                        pass.set_bind_group(1, &lightmap.bind_group, &[]);
                        pass.set_bind_group(3, mask, &[]);
                    }
                    if page != Some(span.page) {
                        pass.set_bind_group(2, artwork, &[]);
                        page = Some(span.page);
                    }
                    gpu.draw_model(&mut pass, span);
                }
            }
        }
        target
            .encoded
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(())
}

#[cfg(test)]
mod tests;

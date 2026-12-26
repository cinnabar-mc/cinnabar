//! The gamma-space UI layer: UI quads blend in an 8-bit sRGB-encoded offscreen
//! target, then one pass composites that layer over the scene in sRGB values,
//! as vanilla's UI blends, instead of in linear light.
//!
//! The layer is retained per view and redrawn only when what it holds changes.
//! The last composite of a frame runs in place of the output blit, writing the
//! camera's output directly.
use super::damage::UiTiles;
use super::target::{NativeUiTarget, UiTarget};
use super::*;
use bevy::{
    camera::{CameraOutputMode, ClearColor, ClearColorConfig, MainPassResolutionOverride},
    core_pipeline::{Core3d, Core3dSystems, upscaling::upscaling},
    math::UVec2,
    render::{
        camera::ExtractedCamera,
        render_phase::TrackedRenderPass,
        render_resource::{
            BindGroup, BindGroupEntries, BindGroupLayout, BindGroupLayoutId, Extent3d, LoadOp,
            Operations, RenderPassColorAttachment, RenderPassDescriptor, StoreOp, Texture,
            TextureDescriptor, TextureDimension, TextureUsages, TextureView, TextureViewDescriptor,
            TextureViewId,
        },
        renderer::RenderContext,
    },
};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) const UI_COMPOSITE_SHADER_HANDLE: Handle<Shader> =
    uuid_handle!("f5b1f3c2-7a0e-4d0c-9c5e-3a8a4b1e6d21");
/// The UI layer's format: raw bytes, so blending happens on sRGB-encoded values.
pub(crate) const UI_LAYER_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
pub(super) const UI_LAYER_BYTES_PER_TEXEL: u64 = {
    assert!(matches!(UI_LAYER_FORMAT, TextureFormat::Rgba8Unorm));
    4
};

/// What a retained layer was drawn from; equal content means its pixels are still valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UiLayerContent {
    pub(crate) revision: u64,
    pub(crate) texture_generation: u64,
    pub(crate) skip: Option<Range<u32>>,
    pub(crate) viewport: Option<(UVec2, UVec2)>,
    pub(crate) model_depth: bool,
    /// Original publication batches belonging to this alpha segment.
    pub(crate) segment: Range<usize>,
    /// The live inversion immediately after this segment, when present.
    pub(crate) inverted: Option<usize>,
}

/// A view's retained UI layer for this frame.
#[derive(Component)]
pub(crate) struct UiLayerTexture {
    pub(crate) texture: Texture,
    pub(crate) view: TextureView,
    /// The drawn content and whether it encoded any batch.
    held: Arc<Mutex<Option<HeldLayer>>>,
    /// Bindings share the retained raster's lifetime and cover both scene ping-pong views.
    bindings: Arc<Mutex<CompositeBindings>>,
    /// Set when the frame's final layer is left for [`output::ui_present`] to composite.
    present: AtomicBool,
    /// Complete nonempty encoding is independent of retained-raster eligibility.
    content_drawn: AtomicBool,
    /// Whether a deferred layer reached the scene before ordinary output.
    composited: AtomicBool,
    /// Whether this frame composited a complete nonempty interface.
    content_presented: AtomicBool,
    /// Whether this frame already wrote the final camera output.
    presented: AtomicBool,
    /// The sole writer of its output with no blend, so the composite can replace the blit.
    direct_output: bool,
    /// All segments share the publication's coverage and pipeline selection.
    pub(super) tiled: bool,
    /// Earlier alpha segments; this component's own texture is always the final segment.
    segments: Vec<UiLayerTexture>,
    /// A leading invert left for the final composite to draw.
    pub(super) deferred_invert: super::deferred_invert::DeferredInvertSlot,
}

impl UiLayerTexture {
    /// Starts this frame's use of the same retained rasters, as a fresh [`frame_layer`] set
    /// would: no presentation state carries over. Whether `last` and `segments` are the rasters
    /// it already shares; when they are not, nothing changes.
    fn restart(
        &mut self,
        last: &RetainedLayer,
        segments: &[RetainedLayer],
        direct_output: bool,
    ) -> bool {
        if !self.shares(last)
            || self.segments.len() != segments.len()
            || !self
                .segments
                .iter()
                .zip(segments)
                .all(|(frame, layer)| frame.shares(layer))
        {
            return false;
        }
        self.clear_frame_state();
        self.direct_output = direct_output;
        self.tiled = last.uploaded != UiTiles::FULL;
        for segment in &mut self.segments {
            segment.clear_frame_state();
            segment.direct_output = false;
            segment.tiled = self.tiled;
        }
        true
    }

    /// Whether this frame component shares `layer`'s retained storage.
    fn shares(&self, layer: &RetainedLayer) -> bool {
        self.texture.id() == layer.texture.id()
            && Arc::ptr_eq(&self.held, &layer.held)
            && Arc::ptr_eq(&self.bindings, &layer.bindings)
    }

    /// Resets what one frame records about its presentation.
    fn clear_frame_state(&mut self) {
        for flag in [
            &self.present,
            &self.content_drawn,
            &self.composited,
            &self.content_presented,
            &self.presented,
        ] {
            flag.store(false, Ordering::Relaxed);
        }
    }

    /// Returns an independent raster only when the complete bounded segment set is resident.
    pub(super) fn segment(&self, index: usize, count: usize) -> Option<&Self> {
        if count != self.segments.len() + 1 || index >= count {
            return None;
        }
        if index + 1 == count {
            Some(self)
        } else {
            self.segments.get(index)
        }
    }

    /// Whether the layer already holds `content`, and if so whether that drew anything.
    pub(crate) fn holds(&self, content: &UiLayerContent) -> Option<bool> {
        let held = self.held.lock().expect("UI layer content lock");
        held.as_ref()
            .filter(|held| &held.content == content)
            .map(|held| held.encoded)
    }

    /// Preserves proven content when damage analysis permits reuse across publications.
    pub(super) fn retained_nonempty(&self) -> bool {
        self.held
            .lock()
            .expect("UI layer content lock")
            .as_ref()
            .is_some_and(|held| held.nonempty)
    }

    /// Records test content without a publication available for partial replay.
    #[cfg(test)]
    pub(crate) fn hold(&self, content: Option<(UiLayerContent, bool)>) {
        self.hold_publication(
            content.map(|(content, encoded)| (content, encoded, encoded)),
            None,
        );
    }

    /// Retains exactly the accepted publication that produced the completed layer.
    pub(super) fn hold_publication(
        &self,
        content: Option<(UiLayerContent, bool, bool)>,
        publication: Option<Arc<UiRenderInput>>,
    ) {
        *self.held.lock().expect("UI layer content lock") =
            content.map(|(content, encoded, nonempty)| HeldLayer {
                content,
                encoded,
                nonempty,
                publication,
            });
    }

    /// Plans replay only when the retained layer and publication share the same draw policy.
    pub(super) fn damage(
        &self,
        content: &UiLayerContent,
        input: &UiRenderInput,
        patch: Option<&super::damage::Patch>,
    ) -> super::damage::UiDamage {
        let held = self.held.lock().expect("UI layer content lock");
        held.as_ref().map_or(super::damage::UiDamage::Full, |held| {
            held.damage_with_patch(
                patch,
                content,
                input,
                [self.texture.width(), self.texture.height()],
            )
        })
    }

    /// Whether this frame composited complete content from every retained segment.
    pub(crate) fn presented_complete_content(&self) -> bool {
        self.content_presented.load(Ordering::Relaxed)
    }

    /// Records actual encoding, including scratch rasters and trailing inversion passes.
    pub(crate) fn record_content_draw(&self, complete: bool, encoded: bool) {
        self.content_drawn
            .store(complete && encoded, Ordering::Relaxed);
    }

    /// Incomplete or empty encoding never qualifies a destination screen for handoff.
    fn complete_content(&self) -> bool {
        self.content_drawn.load(Ordering::Relaxed)
    }

    /// Leaves the final layer for the output pass to composite.
    pub(crate) fn defer_present(&self) {
        self.present.store(true, Ordering::Relaxed);
    }

    /// Whether the final composite writes the camera output directly.
    pub(super) fn direct_output(&self) -> bool {
        self.direct_output
    }

    /// Whether this frame's final layer waits for the output pass.
    pub(super) fn present_deferred(&self) -> bool {
        self.present.load(Ordering::Relaxed)
    }

    /// A raster outside the per-view retained set, such as an element filter's offscreen group.
    pub(crate) fn detached(texture: Texture, view: TextureView) -> Self {
        Self {
            texture,
            view,
            held: Arc::default(),
            bindings: Arc::default(),
            present: AtomicBool::new(false),
            content_drawn: AtomicBool::new(false),
            composited: AtomicBool::new(false),
            content_presented: AtomicBool::new(false),
            presented: AtomicBool::new(false),
            direct_output: false,
            tiled: false,
            segments: Vec::new(),
            deferred_invert: Default::default(),
        }
    }
}

/// A completed raster and the immutable publication used to produce its pixels.
struct HeldLayer {
    content: UiLayerContent,
    encoded: bool,
    nonempty: bool,
    publication: Option<Arc<UiRenderInput>>,
}

impl HeldLayer {
    #[cfg(test)]
    fn damage(
        &self,
        content: &UiLayerContent,
        input: &UiRenderInput,
        extent: [u32; 2],
    ) -> super::damage::UiDamage {
        self.damage_with_patch(None, content, input, extent)
    }

    /// Partial replay requires an unchanged full-target policy and matching accepted revisions.
    fn damage_with_patch(
        &self,
        patch: Option<&super::damage::Patch>,
        content: &UiLayerContent,
        input: &UiRenderInput,
        extent: [u32; 2],
    ) -> super::damage::UiDamage {
        let Some(previous) = self.publication.as_ref() else {
            return super::damage::UiDamage::Full;
        };
        // A segment may gain or lose exactly the batches its publication did; any other change
        // moved batches across a segment boundary.
        let growth = |new: usize, old: usize| new as i64 - old as i64;
        let resized = growth(content.segment.len(), self.content.segment.len());
        if !self.encoded
            || (resized != 0 && resized != growth(input.batches.len(), previous.batches.len()))
            || self.content.skip.is_some()
            || content.skip.is_some()
            || self.content.viewport.is_some()
            || content.viewport.is_some()
            || self.content.inverted != content.inverted
            || self.content.model_depth != content.model_depth
            || self.content.texture_generation != content.texture_generation
            || self.content.revision != previous.revision
            || content.revision != input.revision
            || extent != input.viewport_size
        {
            return super::damage::UiDamage::Full;
        }
        if self.content.segment == content.segment
            && let Some(damage) = patch.and_then(|p| p.between(previous, input))
        {
            return damage;
        }
        super::damage::plan_layer(
            (previous, self.content.segment.clone()),
            (input, content.segment.clone()),
        )
    }
}

struct RetainedLayer {
    texture: Texture,
    view: TextureView,
    held: Arc<Mutex<Option<HeldLayer>>>,
    bindings: Arc<Mutex<CompositeBindings>>,
    uploaded: UiTiles,
}

#[path = "composite/bindings.rs"]
mod bindings;
use bindings::CompositeBindings;

/// Per-view layers kept across frames, unlike the frame-scoped texture cache.
#[derive(Default, Resource)]
pub(crate) struct UiLayerStore {
    device: Option<wgpu::Device>,
    views: HashMap<Entity, Vec<RetainedLayer>>,
    planned: PlannedLayers,
    /// Extent and segment count whose rasters ran out of memory.
    failed: crate::gpu_allocation::FailedRequests<(Extent3d, usize)>,
}

impl UiLayerStore {
    /// A replacement render device cannot use color or retained publication state from the old device.
    fn synchronize_device(&mut self, device: &RenderDevice) {
        if self.device.as_ref() != Some(device.wgpu_device()) {
            self.views.clear();
            self.failed = Default::default();
            self.device = Some(device.wgpu_device().clone());
        }
    }

    /// Releases rasters and their accepted publications when the owning view disappears.
    fn retain_live_views(&mut self, live: impl Fn(Entity) -> bool) {
        self.views.retain(|view, _| live(*view));
        self.failed.retain(live);
    }
}

type LayerView = (
    Entity,
    &'static ViewTarget,
    Option<&'static ExtractedCamera>,
    Option<&'static NativeUiTarget>,
    Option<&'static MainPassResolutionOverride>,
    Option<&'static crate::render_scale::RenderScaleOutput>,
    Option<&'static bevy::render::view::ViewDisplayTarget>,
);

/// Prepares a bounded independent raster set for each current view and accepted overlay topology.
pub(crate) fn prepare_ui_layers(
    mut commands: Commands,
    mut store: ResMut<UiLayerStore>,
    uploads: crate::upload_staging::FrameUploads,
    views: Query<LayerView>,
    gpu: Option<Res<UiGpu>>,
    profile: Option<Res<super::profile::UiProfile>>,
    mut frames: Query<&mut UiLayerTexture>,
) {
    let device = &uploads.device;
    let store = &mut *store;
    store.synchronize_device(device);
    store.retain_live_views(|view| views.contains(view));
    let planned = &mut store.planned;
    let requested = gpu
        .as_ref()
        .filter(|gpu| gpu.accepted_revision.is_some())
        .map_or(0, |gpu| planned.layer_count(&gpu.batches));
    let publication = gpu.as_ref().and_then(|gpu| {
        gpu.last_admitted_publication
            .upgrade()
            .filter(|input| Some(input.revision) == gpu.accepted_revision)
    });
    for (entity, target, camera, native, resolution, scaled, display) in &views {
        let target = UiTarget::new(target, native);
        let size = target.main_texture().size();
        let size = Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        };
        let count = retained_segment_count(requested.max(1), size);
        let layers = store.views.entry(entity).or_default();
        synchronize_view_layers(layers, &mut store.failed, entity, device, size, count);
        if layers.is_empty() {
            // Out of memory: the UI skips until its raster can be retried.
            commands.entity(entity).remove::<UiLayerTexture>();
            continue;
        }
        if requested == 0 {
            for layer in layers.iter() {
                *layer.held.lock().expect("UI layer content lock") = None;
            }
        } else {
            let tiles = publication
                .as_ref()
                .filter(|input| {
                    input.viewport_size == [size.width, size.height]
                        && camera.is_none_or(|camera| camera.viewport.is_none())
                        && resolution.is_none()
                        && (scaled.is_none() || target.is_native())
                })
                .map_or(&UiTiles::FULL, |input| {
                    planned.tiles(
                        input,
                        gpu.as_ref().and_then(|gpu| gpu.uploads.patch.as_ref()),
                    )
                });
            for layer in layers.iter_mut() {
                if layer.uploaded != *tiles {
                    let bindings = layer.bindings.lock().expect("UI composite bindings lock");
                    uploads.write(bindings.tiles(), 0, tiles.bytes());
                    layer.uploaded = *tiles;
                    if let Some(profile) = profile.as_deref() {
                        profile.record_upload(
                            super::profile::UploadKind::Viewport,
                            size_of::<UiTiles>() as u64,
                        );
                    }
                }
            }
        }
        // The output texture may only be acquired after preparation, so views sharing it are
        // found by their camera's target.
        let direct_output = !display.is_some_and(|display| display.is_hdr())
            && target.out_texture_size() == Some(UVec2::new(size.width, size.height))
            && camera.is_some_and(|camera| {
                matches!(
                    camera.output_mode,
                    CameraOutputMode::Write {
                        blend_state: None,
                        ..
                    }
                ) && views
                    .iter()
                    .filter_map(|(_, _, other, ..)| other)
                    .filter(|other| other.target == camera.target)
                    .count()
                    == 1
            });
        let (last, segments) = layers
            .split_last()
            .expect("one scratch layer is always resident");
        // A view still carrying this frame set's rasters starts the frame afresh in place.
        if let Ok(mut frame) = frames.get_mut(entity)
            && frame.restart(last, segments, direct_output)
        {
            continue;
        }
        let mut frame = frame_layer(last, direct_output);
        frame.segments = segments
            .iter()
            .map(|layer| frame_layer(layer, false))
            .collect();
        commands.entity(entity).insert(frame);
    }
}

/// The layer count planned for the last accepted batches, which the same batches would plan
/// again.
#[derive(Default)]
struct PlannedLayers {
    /// Held weakly, so later batches never reuse its address.
    batches: Option<std::sync::Weak<[render_model::UiRenderBatch]>>,
    count: usize,
    usage: sparse::BatchUse,
    coverage: Option<(Weak<UiRenderInput>, UiTiles)>,
}

impl PlannedLayers {
    /// A retained publication needs no new triangle walk, even across multiple views.
    fn tiles(
        &mut self,
        input: &Arc<UiRenderInput>,
        patch: Option<&super::damage::Patch>,
    ) -> &UiTiles {
        let (previous, tiles) = self
            .coverage
            .get_or_insert_with(|| (Weak::new(), UiTiles::EMPTY));
        if !std::ptr::eq(previous.as_ptr(), Arc::as_ptr(input)) {
            let old = previous.upgrade();
            if let Some(patch) = patch
                && old
                    .as_ref()
                    .is_some_and(|old| patch.between(old, input).is_some())
            {
                patch.extend(tiles);
            } else if !old.is_some_and(|old| input.shares_draw_buffers(&old)) {
                *tiles = UiTiles::coverage(input);
            }
            *previous = Arc::downgrade(input);
        }
        tiles
    }

    /// Weak ownership prevents address reuse while a plan is cached.
    fn matches(&self, batches: &Arc<[UiRenderBatch]>) -> bool {
        self.batches
            .as_ref()
            .is_some_and(|planned| std::ptr::addr_eq(planned.as_ptr(), Arc::as_ptr(batches)))
    }

    /// How many rasters `batches`' screen passes use, planned once per distinct batch list.
    fn layer_count(&mut self, batches: &Arc<[UiRenderBatch]>) -> usize {
        if self.matches(batches) {
            return self.count;
        }
        let screen: Vec<_> = batches
            .iter()
            .enumerate()
            .filter(|(_, batch)| {
                batch.world_projection == 0 && !super::backdrop::is_backdrop(batch)
            })
            .map(|(index, batch)| (index, batch, ()))
            .collect();
        self.usage = sparse::BatchUse::new(batches);
        self.count = super::segments::plan_ui_passes(&screen, false).layer_count();
        self.batches = Some(Arc::downgrade(batches));
        self.count
    }
}

/// Bounds extra full-extent rasters; larger topologies use the existing single-layer replay.
fn retained_segment_count(requested: usize, size: Extent3d) -> usize {
    const MAX_LAYERS: usize = 8;
    const MAX_EXTRA_BYTES: u64 = 64 * 1024 * 1024;
    let bytes = u64::from(size.width)
        .saturating_mul(u64::from(size.height))
        .saturating_mul(UI_LAYER_BYTES_PER_TEXEL);
    if requested > 0
        && requested <= MAX_LAYERS
        && bytes.saturating_mul(requested.saturating_sub(1) as u64) <= MAX_EXTRA_BYTES
    {
        requested
    } else {
        1
    }
}

/// Allocates the view's rasters with shared backoff, keeping single-layer replay when possible.
fn synchronize_view_layers(
    layers: &mut Vec<RetainedLayer>,
    failed: &mut crate::gpu_allocation::FailedRequests<(Extent3d, usize)>,
    view: Entity,
    device: &RenderDevice,
    size: Extent3d,
    count: usize,
) {
    failed.attempt(view, (size, count), || {
        synchronize_layers(layers, device, size, count);
        (layers.len() == count).then_some(())
    });
}

/// Drops removed rasters and every old extent before allocating the required bounded set.
/// Out of memory falls back to the single-layer replay, or to no layer at all.
fn synchronize_layers(
    layers: &mut Vec<RetainedLayer>,
    device: &RenderDevice,
    size: Extent3d,
    count: usize,
) {
    if layers
        .first()
        .is_some_and(|layer| layer.texture.size() != size)
    {
        layers.clear();
    }
    layers.truncate(count);
    while layers.len() < count {
        let Some(layer) = retained_layer(device, size) else {
            layers.truncate(1);
            return;
        };
        layers.push(layer);
    }
}

/// Shares retained storage into a frame component without carrying presentation state across frames.
fn frame_layer(layer: &RetainedLayer, direct_output: bool) -> UiLayerTexture {
    UiLayerTexture {
        texture: layer.texture.clone(),
        view: layer.view.clone(),
        held: Arc::clone(&layer.held),
        bindings: Arc::clone(&layer.bindings),
        present: AtomicBool::new(false),
        content_drawn: AtomicBool::new(false),
        composited: AtomicBool::new(false),
        content_presented: AtomicBool::new(false),
        presented: AtomicBool::new(false),
        direct_output,
        tiled: layer.uploaded != UiTiles::FULL,
        segments: Vec::new(),
        deferred_invert: Default::default(),
    }
}

/// Allocates one gamma-space raster on the current view/device lifetime; `None` when out of
/// memory.
fn retained_layer(device: &RenderDevice, size: Extent3d) -> Option<RetainedLayer> {
    let bytes = u64::from(size.width) * u64::from(size.height) * UI_LAYER_BYTES_PER_TEXEL
        + size_of::<UiTiles>() as u64;
    let (texture, tiles) =
        crate::gpu_allocation::checked(device, "retained gamma-space UI layer", bytes, || {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("retained gamma-space UI layer"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: UI_LAYER_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            });
            let tiles = device.create_buffer(&BufferDescriptor {
                label: Some("UI tile occupancy"),
                size: size_of::<UiTiles>() as u64,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (texture, tiles)
        })?;
    let view = texture.create_view(&TextureViewDescriptor::default());
    Some(RetainedLayer {
        texture,
        view,
        held: Arc::default(),
        bindings: Arc::new(Mutex::new(CompositeBindings::retained(tiles))),
        uploaded: UiTiles::EMPTY,
    })
}

#[derive(Resource)]
pub(crate) struct UiCompositePipeline {
    pub(crate) layout: BindGroupLayoutDescriptor,
    variants: Variants<RenderPipeline, UiCompositeSpecializer>,
    clear: Option<CachedRenderPipelineId>,
    sparse: [std::sync::OnceLock<CachedRenderPipelineId>; render_scene::SCENE_FORMATS.len()],
    sparse_layout: BindGroupLayoutDescriptor,
}

struct UiCompositeSpecializer;

/// The composite's colour target: the view's main texture or its output.
#[derive(Clone, Copy, PartialEq, Eq, Hash, SpecializerKey)]
pub(crate) struct UiCompositeKey {
    pub(crate) format: TextureFormat,
    tiled: bool,
}

impl Specializer<RenderPipeline> for UiCompositeSpecializer {
    type Key = UiCompositeKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        let fragment = descriptor.fragment.as_mut().unwrap();
        if key.tiled {
            fragment.entry_point = Some("tiled_composite_fragment".into());
        }
        fragment.targets[0].as_mut().unwrap().format = key.format;
        Ok(key)
    }
}

pub(super) const TILE_BINDING: u32 = 5;
const TILE_LAYOUT: BindGroupLayoutEntry = BindGroupLayoutEntry {
    binding: TILE_BINDING,
    visibility: ShaderStages::FRAGMENT,
    ty: BindingType::Buffer {
        ty: BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: BufferSize::new(size_of::<UiTiles>() as u64),
    },
    count: None,
};

impl FromWorld for UiCompositePipeline {
    fn from_world(_world: &mut World) -> Self {
        let texture = |binding| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: false },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = BindGroupLayoutDescriptor::new(
            "UI composite layout",
            &[texture(0), texture(1), TILE_LAYOUT],
        );
        let descriptor = composite_pipeline_descriptor(layout.clone());
        Self {
            layout,
            variants: Variants::new(UiCompositeSpecializer, descriptor),
            clear: None,
            sparse: default(),
            sparse_layout: BindGroupLayoutDescriptor::new(
                "sparse HUD",
                &[
                    BindGroupLayoutEntry {
                        visibility: ShaderStages::VERTEX_FRAGMENT,
                        ..texture(0)
                    },
                    BindGroupLayoutEntry {
                        visibility: ShaderStages::VERTEX,
                        ..TILE_LAYOUT
                    },
                ],
            ),
        }
    }
}

/// The composite draws one unblended full-target triangle writing every channel, which lets
/// [`composite_load`] skip loading or clearing the destination it fully replaces.
fn composite_pipeline_descriptor(layout: BindGroupLayoutDescriptor) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some("gamma-space UI composite".into()),
        layout: vec![layout],
        vertex: VertexState {
            shader: UI_COMPOSITE_SHADER_HANDLE,
            entry_point: Some("composite_vertex".into()),
            ..default()
        },
        fragment: Some(FragmentState {
            shader: UI_COMPOSITE_SHADER_HANDLE,
            entry_point: Some("composite_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: render_scene::SCENE_COLOR_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    }
}

impl UiCompositePipeline {
    pub(crate) fn specialize(
        &mut self,
        cache: &PipelineCache,
        key: UiCompositeKey,
    ) -> Option<CachedRenderPipelineId> {
        self.clear_pipeline_id(cache);
        self.variants.specialize(cache, key).ok()
    }

    /// Composites into a view's main texture and into its `output` format, if known.
    pub(crate) fn view_pipelines(
        &mut self,
        cache: &PipelineCache,
        format: wgpu::TextureFormat,
        output: Option<TextureFormat>,
        tiled: bool,
    ) -> Option<CompositePipelines> {
        let main = self.specialize(cache, UiCompositeKey { format, tiled })?;
        let output =
            output.and_then(|format| self.specialize(cache, UiCompositeKey { format, tiled }));
        Some(CompositePipelines { main, output })
    }

    /// Shares one rectangle-clear pipeline between startup warmup and all view formats.
    fn clear_pipeline_id(&mut self, cache: &PipelineCache) -> CachedRenderPipelineId {
        *self
            .clear
            .get_or_insert_with(|| cache.queue_render_pipeline(clear_pipeline_descriptor()))
    }

    /// Returns the unblended rectangle-clear pipeline once asynchronous compilation finishes.
    pub(super) fn clear_pipeline<'a>(
        &self,
        cache: &'a PipelineCache,
    ) -> Option<&'a RenderPipeline> {
        self.clear.and_then(|id| cache.get_render_pipeline(id))
    }
}

impl crate::pipeline_warmup::PrewarmPipelines for UiCompositePipeline {
    /// Covers the damage clear and the view's main and output composites.
    fn prewarm(
        &mut self,
        cache: &PipelineCache,
        view: crate::pipeline_warmup::WarmView,
        ids: &mut crate::pipeline_warmup::WarmupIds,
    ) -> Result<(), BevyError> {
        ids.push(self.clear_pipeline_id(cache));
        for tiled in [false, true] {
            if let Some(pipelines) = self.view_pipelines(cache, view.format, view.output, tiled) {
                ids.push(pipelines.main);
                ids.extend(pipelines.output);
            }
        }
        Ok(())
    }
}

/// Clears a scissored rectangle without reading or blending the old gamma-space layer.
pub(super) fn clear_pipeline_descriptor() -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some("retained UI damage clear".into()),
        vertex: VertexState {
            shader: UI_COMPOSITE_SHADER_HANDLE,
            entry_point: Some("composite_vertex".into()),
            ..default()
        },
        fragment: Some(FragmentState {
            shader: UI_COMPOSITE_SHADER_HANDLE,
            entry_point: Some("clear_fragment".into()),
            targets: vec![Some(ColorTargetState {
                format: UI_LAYER_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    }
}

/// A view's composite pipelines into its main texture and into its output.
#[derive(Clone, Copy)]
pub(crate) struct CompositePipelines {
    pub(crate) main: CachedRenderPipelineId,
    pub(crate) output: Option<CachedRenderPipelineId>,
}

/// Composite `layer` over the view's scene into its next main texture.
///
/// Returns the still-open pass so a following draw into the new main texture, such as
/// the HUD invert, can share it instead of beginning another pass.
pub(crate) fn composite<'c>(
    context: &'c mut RenderContext,
    world: &World,
    target: UiTarget<'_>,
    layer: &UiLayerTexture,
    pipeline: &'c RenderPipeline,
    layout: &BindGroupLayout,
) -> TrackedRenderPass<'c> {
    let write = target.post_process_write();
    let destination = RenderPassColorAttachment {
        view: write.destination,
        depth_slice: None,
        resolve_target: None,
        ops: Operations {
            load: composite_load(LoadOp::Clear(Default::default()), None),
            store: StoreOp::Store,
        },
    };
    encode_composite(
        context,
        world,
        CompositeSources {
            layer,
            scene: write.source,
            target,
        },
        destination,
        None,
        pipeline,
        layout,
    )
}

/// UI and scene views, together with the view that owns the live scene pair.
struct CompositeSources<'a> {
    layer: &'a UiLayerTexture,
    scene: &'a TextureView,
    target: UiTarget<'a>,
}

/// Chooses how a composite pass begins on its destination. Without a scissor the unblended
/// composite triangle writes every pixel, so the previous contents are never observed and
/// loading or clearing them would only cost a full-target memory pass. A scissored composite
/// keeps `outside`, the load that defines the pixels it does not cover, as does every composite
/// under strict WebGPU compliance, which rejects `DontCare`.
pub(super) fn composite_load(
    outside: LoadOp<wgpu::Color>,
    scissor: Option<render_model::UiScissor>,
) -> LoadOp<wgpu::Color> {
    if scissor.is_some() || crate::strict_webgpu::enabled() {
        return outside;
    }
    // SAFETY: the composite pipelines draw a full-target triangle with no blending, full write
    // mask and no discards before any other draw in the pass, so every pixel is written before
    // it can be blended, read or stored.
    LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })
}

/// Clips a viewport to a destination `extent`, or `None` when nothing of it is visible.
fn composite_scissor(
    (position, size): (UVec2, UVec2),
    extent: [u32; 2],
) -> Option<render_model::UiScissor> {
    crate::render_bounds::scissor(
        render_model::UiScissor::new(position.x, position.y, size.x, size.y),
        extent,
    )
}

/// Blends a raster over its current scene and releases bindings for retired scene targets.
fn encode_composite<'c>(
    context: &'c mut RenderContext,
    world: &World,
    sources: CompositeSources<'_>,
    destination: RenderPassColorAttachment<'_>,
    scissor: Option<render_model::UiScissor>,
    pipeline: &'c RenderPipeline,
    layout: &BindGroupLayout,
) -> TrackedRenderPass<'c> {
    let CompositeSources {
        layer,
        scene,
        target,
    } = sources;
    let bind_group = layer
        .bindings
        .lock()
        .expect("UI composite bindings lock")
        .get(
            context.render_device(),
            layout,
            [&layer.view, scene],
            [
                target.main_texture_view().id(),
                target.main_texture_other_view().id(),
            ],
        );
    if let Some(profile) = world.get_resource::<super::profile::UiProfile>() {
        profile.record_pass(render_scene::RuntimeStage::GpuUiComposite);
        profile.record_draw(render_scene::RuntimeStage::GpuUiComposite, 0);
    }
    let attachments = [Some(destination)];
    let mut pass = context.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("gamma-space UI composite"),
        color_attachments: &attachments,
        depth_stencil_attachment: None,
        timestamp_writes: crate::gpu_timing::ui_pass_timestamps(
            world,
            render_scene::RuntimeStage::GpuUiComposite,
        ),
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(rect) = scissor {
        pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
    }
    pass.set_render_pipeline(pipeline);
    // The pass outlives this cached binding's local handle; wgpu keeps it alive.
    pass.wgpu_pass().set_bind_group(0, &*bind_group, &[]);
    pass.draw(0..3, 0..1);
    pass
}

#[path = "composite/fused.rs"]
pub(crate) mod fused;
#[path = "composite/output.rs"]
pub(crate) mod output;
#[path = "composite/sparse.rs"]
pub(crate) mod sparse;

#[cfg(test)]
#[path = "composite_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "composite_raster_tests.rs"]
mod raster_tests;

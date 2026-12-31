//! Main-pass colour retains sample coverage until the final resolve before post-processing.

#[path = "scene_target/clear.rs"]
pub(crate) mod clear;
#[path = "scene_target/frame.rs"]
mod frame;
#[path = "scene_target/nodes.rs"]
pub(crate) mod nodes;
#[path = "scene_target/resolve_lut.rs"]
pub(crate) mod resolve_lut;
#[path = "scene_target/reuse.rs"]
mod reuse;
#[cfg(test)]
#[path = "scene_target/reuse_tests.rs"]
mod reuse_tests;
#[cfg(test)]
#[path = "scene_target/tests.rs"]
mod tests;

use crate::gpu_allocation::FailedRequests;
use bevy::{
    camera::CameraMainTextureUsages,
    core_pipeline::{Core3d, Core3dSystems},
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        camera::{CameraMainPassTextureFormats, ExtractedCamera},
        render_resource::*,
        renderer::{RenderAdapter, RenderContext, RenderDevice},
        view::{ExtractedView, ViewTarget},
    },
};
use std::sync::atomic::{AtomicBool, Ordering};

/// Compatible views share every colour sample across linear and encoded material passes.
#[derive(Component)]
pub(crate) struct SceneTarget {
    pub(crate) texture: Texture,
    encoded: TextureView,
    linear: TextureView,
    format: TextureFormat,
    /// Bevy's main textures when the scene draws into them; `None` when it owns `texture`.
    main: Option<[reuse::MainColour; 2]>,
    frame: frame::Frame,
    resolved: AtomicBool,
    /// The last opaque pass began without clearing colour; see `clear`.
    skipped_clear: AtomicBool,
    /// The final resolve was left for the first consumer of the resolved scene, or for a
    /// composite that resolves the samples itself; see [`Self::ensure_resolved`].
    pending: AtomicBool,
}

impl SceneTarget {
    /// Allocates only renderable samples; the single-sample path permits its final raw transfer.
    /// `None` when the device is out of memory.
    fn new(
        device: &RenderDevice,
        size: Extent3d,
        format: TextureFormat,
        samples: u32,
    ) -> Option<Self> {
        let encoded_format = format.remove_srgb_suffix();
        // Some Vulkan resolves use the image format even when the attachment view is sRGB.
        let (storage, alternate) = if samples == 2 {
            (format, encoded_format)
        } else {
            (encoded_format, format)
        };
        let view_formats = (storage != alternate).then_some([alternate]);
        let bytes = u64::from(size.width)
            * u64::from(size.height)
            * u64::from(samples)
            * u64::from(encoded_format.block_copy_size(None).unwrap_or(8));
        let texture =
            crate::gpu_allocation::checked(device, "shared main-pass colour", bytes, || {
                device.create_texture(&TextureDescriptor {
                    label: Some("shared main-pass colour"),
                    size,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: TextureDimension::D2,
                    format: storage,
                    usage: TextureUsages::RENDER_ATTACHMENT
                        | match samples {
                            1 => TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
                            // The UI composite may resolve two samples through `resolve_lut`.
                            2 => TextureUsages::TEXTURE_BINDING,
                            _ => TextureUsages::empty(),
                        },
                    texture_binding_view_dimension: None,
                    view_formats: view_formats.as_ref().map_or(&[], |formats| formats),
                })
            })?;
        let encoded = texture.create_view(&TextureViewDescriptor {
            format: Some(encoded_format),
            ..default()
        });
        let linear = texture.create_view(&TextureViewDescriptor {
            format: Some(format),
            ..default()
        });
        Some(Self {
            texture,
            encoded,
            linear,
            format,
            main: None,
            frame: default(),
            resolved: AtomicBool::new(false),
            skipped_clear: AtomicBool::new(false),
            pending: AtomicBool::new(false),
        })
    }

    /// Reuses an owned attachment until its dimensions, colour format or sample count changes.
    fn matches(&self, size: Extent3d, format: TextureFormat, samples: u32) -> bool {
        self.main.is_none()
            && self.texture.size() == size
            && self.format == format
            && self.texture.sample_count() == samples
    }

    /// The linear view's format, which pipelines writing `color_view(false)` target.
    pub(crate) const fn format(&self) -> TextureFormat {
        self.format
    }

    /// Selects the material's blend colour space without changing the underlying samples.
    pub(crate) fn color_view(&self, encoded: bool) -> &TextureView {
        if let Some(output) = self.direct_output()
            && self.texture.sample_count() == 1
        {
            return if encoded {
                &output.encoded
            } else {
                &output.linear
            };
        }
        if encoded { &self.encoded } else { &self.linear }
    }

    /// Bevy owns the first-clear flag; subsequent world passes load these same colour samples.
    pub(crate) fn color_attachment<'a>(
        &'a self,
        target: &ViewTarget,
        encoded: bool,
    ) -> RenderPassColorAttachment<'a> {
        let mut load = target.get_unsampled_color_attachment().ops.load;
        if encoded
            && self.format.has_srgb_suffix()
            && let LoadOp::Clear(colour) = load
        {
            let colour = Srgba::from(LinearRgba::new(
                colour.r as f32,
                colour.g as f32,
                colour.b as f32,
                colour.a as f32,
            ));
            load = LoadOp::Clear(wgpu::Color {
                r: colour.red.into(),
                g: colour.green.into(),
                b: colour.blue.into(),
                a: colour.alpha.into(),
            });
        }
        self.attachment(encoded, load, None)
    }

    /// A resolve consumes the final colour samples; intermediate passes always retain them.
    fn attachment<'a>(
        &'a self,
        encoded: bool,
        load: LoadOp<wgpu::Color>,
        resolve: Option<&'a TextureView>,
    ) -> RenderPassColorAttachment<'a> {
        RenderPassColorAttachment {
            view: self.color_view(encoded),
            depth_slice: None,
            resolve_target: resolve.map(|view| &**view),
            ops: Operations {
                load,
                store: if resolve.is_some() {
                    StoreOp::Discard
                } else {
                    StoreOp::Store
                },
            },
        }
    }

    /// A colour-reading consumer may resolve without discarding samples still needed by geometry.
    pub(crate) fn resolve_attachment<'a>(
        &'a self,
        destination: &'a TextureView,
        store: StoreOp,
    ) -> RenderPassColorAttachment<'a> {
        let mut attachment = self.attachment(false, LoadOp::Load, Some(destination));
        attachment.ops.store = store;
        attachment
    }

    /// The last ordinary draw resolves directly and makes the separate end boundary a no-op.
    pub(crate) fn final_attachment<'a>(
        &'a self,
        destination: &'a TextureView,
    ) -> RenderPassColorAttachment<'a> {
        self.resolved.store(true, Ordering::Relaxed);
        self.resolve_attachment(destination, StoreOp::Discard)
    }

    /// Whether the last opaque pass skipped its colour clear.
    #[cfg(test)]
    pub(crate) fn skipped_clear(&self) -> bool {
        self.skipped_clear.load(Ordering::Relaxed)
    }

    /// Lets overlays continue drawing after an effect has restored the scene colour.
    pub(crate) fn resume(&self) {
        self.resolved.store(false, Ordering::Relaxed);
    }

    /// A retained attachment must resolve again even when the viewport is unchanged.
    fn begin_frame(&self) {
        self.resolved.store(false, Ordering::Relaxed);
        self.pending.store(false, Ordering::Relaxed);
    }

    /// Ends the scene passes, leaving the final resolve pending when `lazy` and the samples are
    /// still unresolved: every consumer of the resolved scene then calls
    /// [`Self::ensure_resolved`] first, and the UI composite may resolve the samples itself.
    pub(crate) fn finish_lazily(
        &self,
        context: &mut RenderContext,
        world: &World,
        target: &ViewTarget,
        lazy: bool,
    ) {
        if lazy
            && self.direct_output().is_none()
            && !self.resolved.load(Ordering::Relaxed)
            && self.texture.sample_count() == 2
        {
            self.pending.store(true, Ordering::Relaxed);
            return;
        }
        self.finish(context, world, target);
    }

    /// The two-sample scene's encoded view while its final resolve is still pending.
    pub(crate) fn pending_samples(&self) -> Option<&TextureView> {
        self.pending
            .load(Ordering::Relaxed)
            .then_some(&self.encoded)
    }

    /// Resolves a pending final resolve now, before a consumer reads or writes the view's main
    /// texture; otherwise does nothing.
    pub(crate) fn ensure_resolved(
        &self,
        context: &mut RenderContext,
        world: &World,
        target: &ViewTarget,
    ) {
        if self.pending.load(Ordering::Relaxed) && self.pending.swap(false, Ordering::Relaxed) {
            self.finish(context, world, target);
        }
    }

    /// Makes the completed scene available to single-sample post-processing without a draw.
    pub(crate) fn finish(&self, context: &mut RenderContext, world: &World, target: &ViewTarget) {
        if self.resolved.load(Ordering::Relaxed) {
            return;
        }
        if self.texture.sample_count() == 1 {
            if self.direct_output().is_none() {
                self.copy_to_main(context, target);
            }
            self.resolved.store(true, Ordering::Relaxed);
            return;
        }
        let attachments = [Some(
            self.final_attachment(self.resolve_destination(target)),
        )];
        context
            .command_encoder()
            .begin_render_pass(&RenderPassDescriptor {
                label: Some("final scene colour resolve"),
                color_attachments: &attachments,
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::render_pass_timestamps(
                    world,
                    render_scene::RuntimeStage::GpuBlit,
                ),
                occlusion_query_set: None,
                multiview_mask: None,
            });
    }
}

/// Registers the retained main attachment before any consumer prepares its view resources.
pub(crate) fn install(app: &mut App) {
    use bevy::render::{
        renderer::{RenderGraph, RenderGraphSystems},
        view::window::{create_surfaces, need_surface_configuration, prepare_windows},
    };
    app.add_systems(Last, admit_copy_destination);
    install_formats(app.sub_app_mut(RenderApp));
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    crate::fast_replay::native::install(app.sub_app_mut(RenderApp));
    app.sub_app_mut(RenderApp)
        .add_systems(
            Render,
            (
                need_surface_configuration
                    .pipe(
                        |In(needed), mut pending: ResMut<SurfaceConfigurationPending>| {
                            pending.0 = needed
                        },
                    )
                    .run_if(crate::fast_replay::full_frame)
                    .after(crate::present_mode::SurfaceLatencySet)
                    .after(RenderSystems::ExtractCommands)
                    .before(create_surfaces),
                frame::configure_surface
                    .run_if(crate::fast_replay::full_frame)
                    .run_if(resource_equals(SurfaceConfigurationPending(true)))
                    .after(create_surfaces)
                    .before(prepare_windows),
            ),
        )
        .add_systems(
            RenderGraph,
            (
                frame::plan
                    .in_set(RenderGraphSystems::Begin)
                    .before(crate::fast_replay::ReplayDecision),
                frame::release.in_set(RenderGraphSystems::Finish),
            ),
        )
        .init_resource::<WithheldSamples>()
        .init_resource::<MultisampleFallback>()
        .add_systems(Render, render_systems())
        .add_systems(bevy::render::RenderStartup, resolve_lut::init);
}

/// Bevy clears the resize and recovery conditions before we can inspect the new Metal pool.
#[derive(Resource, Default, PartialEq)]
struct SurfaceConfigurationPending(bool);

/// Gives every custom renderer the same scene formats, even without retained terrain attachments.
pub(crate) fn install_formats(render_app: &mut SubApp) {
    if render_app
        .world()
        .contains_resource::<SurfaceConfigurationPending>()
    {
        return;
    }
    render_app
        .init_resource::<SurfaceConfigurationPending>()
        .init_resource::<CameraMainPassTextureFormats>()
        .add_systems(bevy::render::RenderStartup, init_bgra_scene_samples)
        .add_systems(
            Render,
            prepare_scene_formats
                .in_set(RenderSystems::PrepareViews)
                .after(bevy::render::view::window::prepare_windows)
                .before(withhold_view_samples)
                .before(bevy::render::view::prepare_view_targets),
        );
}

/// Allocates the shared attachment in place of Bevy's multisampled colour target.
fn render_systems() -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    use bevy::render::view::prepare_view_targets;
    (
        apply_multisample_fallback
            .in_set(RenderSystems::CreateViews)
            .after(crate::render_scale::RenderScaleSystems),
        withhold_view_samples
            .in_set(RenderSystems::PrepareViews)
            .before(prepare_view_targets),
        restore_view_samples
            .in_set(RenderSystems::PrepareViews)
            .after(prepare_view_targets),
        prepare_scene_targets
            .in_set(RenderSystems::PrepareResources)
            .after(prepare_view_targets),
        resolve_lut::build
            .in_set(RenderSystems::PrepareResources)
            .run_if(resource_exists::<resolve_lut::ResolveLutBuilder>),
    )
        .into_configs()
}

/// BGRA sample support belongs to the device and survives surface reconfiguration.
#[derive(Resource)]
struct BgraSceneSamples {
    backend: wgpu::Backend,
    flags: wgpu::TextureFormatFeatureFlags,
}

/// Backends whose SDR window scenes can use BGRA attachments.
fn supports_bgra(backend: wgpu::Backend) -> bool {
    matches!(
        backend,
        wgpu::Backend::Metal | wgpu::Backend::Dx12 | wgpu::Backend::Vulkan
    )
}

/// Refresh the supported sample counts when Bevy acquires a new device.
fn init_bgra_scene_samples(mut commands: Commands, adapter: Option<Res<RenderAdapter>>) {
    if let Some((adapter, backend)) = adapter
        .as_deref()
        .map(|adapter| (adapter, adapter.get_info().backend))
        && supports_bgra(backend)
    {
        commands.insert_resource(BgraSceneSamples {
            backend,
            flags: resolve_lut::resolve_flags(adapter, render_scene::SCENE_BGRA_FORMAT),
        });
    } else {
        commands.remove_resource::<BgraSceneSamples>();
    }
}

type SceneFormatView<'a> = (
    Entity,
    &'a mut ExtractedCamera,
    &'a mut ExtractedView,
    Option<&'a Msaa>,
    Option<&'a bevy::render::view::Tonemapping>,
);

/// Match SDR window byte order even when swap-chain acquisition is deferred.
fn prepare_scene_formats(
    mut formats: ResMut<CameraMainPassTextureFormats>,
    mut views: Query<SceneFormatView, With<Camera3d>>,
    bgra: Option<Res<BgraSceneSamples>>,
    windows: Query<(
        &bevy::render::sync_world::MainEntity,
        &bevy::render::view::window::ExtractedWindow,
    )>,
) {
    use bevy::camera::NormalizedRenderTarget;
    use render_scene::{SCENE_BGRA_FORMAT, SCENE_COLOR_FORMAT, SCENE_HDR_FORMAT};
    for (entity, mut camera, mut view, msaa, tonemapping) in &mut views {
        let format = if camera.hdr {
            SCENE_HDR_FORMAT
        } else if let Some(NormalizedRenderTarget::Window(window)) = &camera.target
            && let Some(bgra) = bgra.as_deref()
            && bgra
                .flags
                .sample_count_supported(msaa.map_or(1, Msaa::samples))
            && (bgra.backend == wgpu::Backend::Metal
                || windows.iter().any(|(main, extracted)| {
                    main.id() == window.entity()
                        && extracted.swap_chain_texture_view_format == Some(SCENE_BGRA_FORMAT)
                        && extracted.resolved_color_space
                            == Some(bevy::window::SurfaceColorSpace::Srgb)
                }))
        {
            SCENE_BGRA_FORMAT
        } else {
            SCENE_COLOR_FORMAT
        };
        // Bevy's separate tonemapping pass requires a floating-point main texture.
        let tonemap = !camera.hdr && tonemapping.is_some_and(|method| method.is_enabled());
        if camera.tonemap_in_shader != tonemap {
            camera.tonemap_in_shader = tonemap;
        }
        if view.target_format != format {
            view.target_format = format;
        }
        formats.insert(entity, format);
    }
}

/// Eager pipeline builds only need the formats the backend can select.
pub(crate) fn pipeline_formats(
    backend: wgpu::Backend,
) -> impl Iterator<Item = TextureFormat> + Clone {
    render_scene::SCENE_FORMATS
        .into_iter()
        .filter(move |&format| format != render_scene::SCENE_BGRA_FORMAT || supports_bgra(backend))
}

const HAND_SAMPLES: [u32; 4] = [1, 2, 4, 8];

/// One hand pipeline per scene format and supported sample count.
pub(crate) const HAND_VARIANTS: usize = render_scene::SCENE_FORMATS.len() * HAND_SAMPLES.len();

/// Both hand renderers share the same bounded set of scene attachment variants.
pub(crate) fn hand_slot(samples: u32, format: TextureFormat) -> Option<usize> {
    let sample = HAND_SAMPLES.iter().position(|n| *n == samples)?;
    let color = render_scene::SCENE_FORMATS
        .iter()
        .position(|f| *f == format)?;
    Some(sample * render_scene::SCENE_FORMATS.len() + color)
}

/// 3D sample counts hidden from Bevy's view-target allocation for the current frame.
#[derive(Resource, Default)]
struct WithheldSamples(Vec<(Entity, Msaa)>);

/// Bevy's view target then keeps only single-sample textures; `SceneTarget` owns the samples.
fn withhold_view_samples(
    mut withheld: ResMut<WithheldSamples>,
    mut views: Query<(Entity, &mut Msaa), With<Camera3d>>,
) {
    withheld.0.clear();
    for (entity, mut msaa) in &mut views {
        if *msaa != Msaa::Off {
            withheld.0.push((entity, *msaa));
            *msaa = Msaa::Off;
        }
    }
}

/// Restores sample counts before depth, pipelines and the shared attachment read them.
fn restore_view_samples(mut withheld: ResMut<WithheldSamples>, mut views: Query<&mut Msaa>) {
    for (entity, samples) in withheld.0.drain(..) {
        if let Ok(mut msaa) = views.get_mut(entity) {
            *msaa = samples;
        }
    }
}

/// The AA-off path transfers encoded bytes into Bevy's post-processing image, unless the scene
/// draws into that image.
/// Only cameras still missing the usage are written, so settled cameras are not marked changed.
fn admit_copy_destination(mut cameras: Query<&mut CameraMainTextureUsages, With<Camera3d>>) {
    for mut usages in &mut cameras {
        if !usages.0.contains(TextureUsages::COPY_DST) {
            usages.0 |= TextureUsages::COPY_DST;
        }
    }
}

/// A view whose scene colour could not be allocated; its world passes skip instead of drawing
/// into mismatched targets until an allocation succeeds.
#[derive(Component)]
pub(crate) struct SceneTargetUnavailable;

/// Resolves `view`'s pending final scene resolve before a pass reads or writes its main
/// texture. Every consumer of the resolved scene after [`ScenePass::Finish`] calls this.
pub(crate) fn ensure_resolved(world: &World, view: Entity, context: &mut RenderContext) {
    if let (Some(scene), Some(target)) = (
        world.get::<SceneTarget>(view),
        world.get::<ViewTarget>(view),
    ) {
        scene.ensure_resolved(context, world, target);
    }
}

/// Whether a view's world passes must skip because its scene colour is unavailable.
pub(crate) fn unavailable(world: &World, view: Entity) -> bool {
    world.get::<SceneTargetUnavailable>(view).is_some()
}

/// Selects retained content's colour attachment only while the view's scene is drawable.
pub(crate) fn retained_color_attachment<'a>(
    world: &'a World,
    view: Entity,
    target: &'a bevy::render::view::ViewTarget,
    encoded: bool,
) -> Option<RenderPassColorAttachment<'a>> {
    if unavailable(world, view) {
        return None;
    }
    Some(world.get::<SceneTarget>(view).map_or_else(
        || target.get_color_attachment(),
        |scene| scene.color_attachment(target, encoded),
    ))
}

/// Target sizes whose multisampled scene colour ran out of memory; those views render
/// single-sampled until their size changes.
#[derive(Resource, Default)]
pub(crate) struct MultisampleFallback(bevy::platform::collections::HashMap<Entity, UVec2>);

/// Runs before specialization, so pipelines, depth and scene colour all see the same samples.
fn apply_multisample_fallback(
    mut fallback: ResMut<MultisampleFallback>,
    mut views: Query<(&ExtractedCamera, &mut Msaa)>,
) {
    fallback
        .0
        .retain(|entity, size| match views.get_mut(*entity) {
            Ok((camera, mut msaa)) if camera.physical_target_size == Some(*size) => {
                *msaa = Msaa::Off;
                true
            }
            _ => false,
        });
}

type SceneTargetView<'a> = (
    Entity,
    &'a ViewTarget,
    Option<&'a ExtractedCamera>,
    &'a Msaa,
    reuse::SeparateColourEffects,
    Option<&'a mut SceneTarget>,
);

/// Keeps at most one bounded colour allocation per camera and drops stale camera resources.
/// Without an adapter, no optional capability is assumed.
pub(crate) fn prepare_scene_targets(
    mut commands: Commands,
    device: Res<RenderDevice>,
    adapter: Option<Res<RenderAdapter>>,
    mut fallback: ResMut<MultisampleFallback>,
    mut views: Query<SceneTargetView, With<Camera3d>>,
    removed: Query<Entity, (With<SceneTarget>, Without<ViewTarget>)>,
    mut failed: Local<FailedRequests<(Extent3d, TextureFormat, u32)>>,
) {
    for entity in &removed {
        commands.entity(entity).remove::<SceneTarget>();
    }
    failed.retain(|view| views.contains(view));
    let flags = adapter.map_or(wgpu::DownlevelFlags::empty(), |adapter| {
        adapter.get_downlevel_capabilities().flags
    });
    for (entity, target, camera, msaa, effects, previous) in &mut views {
        let size = target.main_texture().size();
        let format = target.main_texture_format();
        let samples = msaa.samples();
        let in_main = reuse::allowed(target, flags, samples, effects);
        let reused = previous.is_some_and(|mut scene| {
            let current = if in_main {
                scene.follow_main(target)
            } else {
                scene.matches(size, format, samples)
            };
            if current {
                scene.begin_frame();
            }
            current
        });
        if reused {
            continue;
        }
        let mut view = commands.entity(entity);
        if in_main {
            view.insert(SceneTarget::in_main(target))
                .remove::<SceneTargetUnavailable>();
            continue;
        }
        match failed.attempt(entity, (size, format, samples), || {
            SceneTarget::new(&device, size, format, samples)
        }) {
            Some(scene) => {
                view.insert(scene).remove::<SceneTargetUnavailable>();
            }
            None => {
                view.remove::<SceneTarget>().insert(SceneTargetUnavailable);
                if samples > 1
                    && let Some(size) = camera.and_then(|camera| camera.physical_target_size)
                {
                    fallback.0.insert(entity, size);
                }
            }
        }
    }
}

/// Only the last pass using an attachment may discard its contents.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WorldPass {
    Intermediate,
    Opaque,
    LateCull,
    Far,
    Transparent,
    WorldUi,
}

/// Boundaries that share multisampled scene colour in the main camera schedule.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ScenePass {
    Opaque,
    Transparent,
    Finish,
}

#[derive(Resource)]
struct PassesInstalled;

/// Whether [`nodes::scene_opaque`] replaces the stock opaque pass in this render world.
pub(crate) fn opaque_pass_installed(world: &World) -> bool {
    world.contains_resource::<PassesInstalled>()
}

/// Orders GPU submissions even when their systems only read ECS components.
pub(crate) fn order_camera_stages(schedule: &mut bevy::ecs::schedule::Schedule) {
    use Core3dSystems::*;
    schedule.configure_sets((Prepass, MainPass, EarlyPostProcess, PostProcess).chain());
}

/// Replaces the stock opaque pass and resolves shared samples before post-processing.
pub(crate) fn install_graph(world: &mut World) {
    if world.contains_resource::<PassesInstalled>() {
        return;
    }
    let installed = world
        .try_schedule_scope(Core3d, |world, schedule| {
            order_camera_stages(schedule);
            use bevy::ecs::schedule::ScheduleCleanupPolicy;
            schedule
                .remove_systems_in_set(
                    bevy::core_pipeline::core_3d::main_opaque_pass_3d,
                    world,
                    ScheduleCleanupPolicy::RemoveSystemsOnly,
                )
                .expect("replace the stock opaque pass");
            schedule.configure_sets(
                (ScenePass::Opaque, ScenePass::Transparent, ScenePass::Finish)
                    .chain()
                    .in_set(Core3dSystems::MainPass),
            );
            schedule
                .remove_systems_in_set(
                    bevy::core_pipeline::core_3d::main_transparent_pass_3d,
                    world,
                    ScheduleCleanupPolicy::RemoveSystemsOnly,
                )
                .expect("replace the stock transparent pass");
            schedule.add_systems(
                bevy::core_pipeline::core_3d::main_transparent_pass_3d
                    .in_set(ScenePass::Transparent),
            );
            schedule.add_systems((
                crate::gpu_timing::profiled(
                    nodes::scene_opaque::<false>,
                    Some(render_scene::RuntimeStage::GpuOpaque),
                    "MainOpaquePass",
                )
                .in_set(ScenePass::Opaque),
                crate::gpu_timing::profiled(
                    nodes::scene_finish,
                    Some(render_scene::RuntimeStage::GpuBlit),
                    "EndMainPass",
                )
                .run_if(nodes::needs_finish)
                .in_set(ScenePass::Finish),
            ));
        })
        .is_ok();
    if installed {
        world.insert_resource(PassesInstalled);
    }
}

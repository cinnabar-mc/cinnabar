//! The acquired output and last depth writer are known only after all view preparation.
use super::*;
use crate::render_scale::RenderScaleOutput;
use crate::ui_render::composite::sparse::{BatchUse, DirectOutput};
use bevy::{
    anti_alias::smaa::Smaa,
    camera::{
        Camera3dDepthLoadOp, ClearColorConfig, MainPassResolutionOverride, NormalizedRenderTarget,
    },
    core_pipeline::{core_3d::Transparent3d, upscaling::ViewUpscalingPipeline},
    ecs::schedule::ScheduleLabel,
    render::{
        render_phase::ViewSortedRenderPhases,
        renderer::RenderAdapterInfo,
        view::{
            ResolvedCompositingSpace, ViewDepthStencilTexture,
            window::{ExtractedWindow, SurfaceData},
        },
    },
};
use render_scene::{
    CameraMotionBlur, ModRenderScene, SCENE_BGRA_FORMAT, SCENE_COLOR_FORMAT,
    shaderpack::ShaderPackRendering,
};

#[derive(Default)]
pub(super) struct Frame {
    output: Option<Output>,
    depth: Option<WorldPass>,
    resolve: Option<WorldPass>,
}

/// Only the pass that produces native pixels can write the acquired image.
enum Output {
    Scene(DirectOutput),
    Upscale(DirectOutput),
}

impl SceneTarget {
    /// The opaque pass owns depth through discard, without later depth readers.
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    pub(crate) fn opaque_only_depth(&self) -> bool {
        self.frame.depth == Some(WorldPass::Opaque)
    }

    /// The acquired output, if the scene bypasses Bevy's main texture this frame.
    pub(crate) fn direct_output(&self) -> Option<&DirectOutput> {
        match &self.frame.output {
            Some(Output::Scene(output)) => Some(output),
            _ => None,
        }
    }

    /// A reduced world keeps its own colour and depth until the final upscale pass.
    pub(crate) fn upscale_output(&self) -> Option<&DirectOutput> {
        match &self.frame.output {
            Some(Output::Upscale(output)) => Some(output),
            _ => None,
        }
    }

    /// A failed upscale leaves the HUD on the ordinary fallback path.
    pub(crate) fn hud_output(&self, upscaled: bool) -> Option<&DirectOutput> {
        match &self.frame.output {
            Some(Output::Scene(output)) => Some(output),
            Some(Output::Upscale(output)) if upscaled => Some(output),
            _ => None,
        }
    }

    /// Both destinations use the same linear-light sRGB resolve.
    pub(crate) fn resolve_destination<'a>(&'a self, target: &'a ViewTarget) -> &'a TextureView {
        self.direct_output()
            .map_or_else(|| target.main_texture_view(), |out| &out.linear)
    }

    /// A final linear world draw can resolve in place when no hand or depth-free draw follows.
    pub(crate) fn world_attachments<'a>(
        &'a self,
        target: &'a ViewTarget,
        depth: &'a ViewDepthStencilTexture,
        encoded: bool,
        pass: WorldPass,
    ) -> (
        RenderPassColorAttachment<'a>,
        RenderPassDepthStencilAttachment<'a>,
    ) {
        let mut color = self.color_attachment(target, encoded);
        if !encoded && self.frame.resolve == Some(pass) {
            let load = color.ops.load;
            color = self.final_attachment(self.resolve_destination(target));
            color.ops.load = load;
        }
        (color, depth.get_attachment(self.depth_store(pass)))
    }

    /// Unplanned and shared views keep the original store policy.
    pub(crate) fn depth_store(&self, pass: WorldPass) -> StoreOp {
        if self.frame.depth == Some(pass) {
            StoreOp::Discard
        } else {
            StoreOp::Store
        }
    }
}

/// Keep the negotiated channel order for the scene and HUD.
fn surface_format(
    backend: wgpu::Backend,
    flags: wgpu::DownlevelFlags,
    negotiated: TextureFormat,
) -> Option<TextureFormat> {
    if !flags
        .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS | wgpu::DownlevelFlags::VIEW_FORMATS)
    {
        return None;
    }
    match negotiated {
        SCENE_BGRA_FORMAT if supports_bgra(backend) => Some(negotiated),
        SCENE_COLOR_FORMAT
            if matches!(
                backend,
                wgpu::Backend::Vulkan | wgpu::Backend::Dx12 | wgpu::Backend::BrowserWebGpu
            ) =>
        {
            Some(negotiated)
        }
        _ => None,
    }
}

#[cfg(any(test, target_os = "macos"))]
/// Immediate can fall back to direct drawables when the asynchronous pool fails to start.
fn mailbox(mode: wgpu::PresentMode, framebuffer_only: bool) -> bool {
    matches!(
        mode,
        wgpu::PresentMode::Immediate | wgpu::PresentMode::Mailbox
    ) && !framebuffer_only
}

#[cfg(any(test, target_os = "macos"))]
/// An occluded window supplies no drawable to distinguish a fallback from a live pool.
fn keep_mailbox_view(
    frame: wgpu::CurrentSurfaceTexture,
    pooled: impl FnOnce(&wgpu::Texture) -> bool,
) -> bool {
    match frame {
        wgpu::CurrentSurfaceTexture::Success(frame)
        | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => pooled(&frame.texture),
        _ => true,
    }
}

/// An alternate view also disables framebufferOnly on fallback drawables. Check the
/// private pool texture's usage after reconfiguration, before Bevy acquires a frame.
fn has_mailbox(surface: &wgpu::Surface<'_>, mode: wgpu::PresentMode, alternate: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        use objc2_metal::{MTLTexture, MTLTextureUsage};
        // SAFETY: Only read the configured layer while the HAL guard is held.
        if !unsafe { surface.as_hal::<wgpu::hal::api::Metal>() }
            .is_some_and(|metal| mailbox(mode, metal.render_layer().lock().framebufferOnly()))
        {
            return false;
        }
        if !alternate {
            return true;
        }
        keep_mailbox_view(surface.get_current_texture(), |texture| {
            // SAFETY: The single-plane BGRA image outlives the guard and is discarded on return.
            unsafe { texture.as_hal::<wgpu::hal::api::Metal>() }.is_some_and(|texture| {
                texture.raw_handle().usage()
                    == MTLTextureUsage::RenderTarget | MTLTextureUsage::PixelFormatView
            })
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (surface, mode, alternate);
        false
    }
}

/// Only a newly configured surface needs the raw view. A failed Metal pool must
/// revert to Bevy's original drawable configuration before acquisition.
fn configure_views(
    mut applied: wgpu::SurfaceConfiguration,
    backend: wgpu::Backend,
    flags: wgpu::DownlevelFlags,
    mut configure: impl FnMut(&wgpu::SurfaceConfiguration),
    mut live_mailbox: impl FnMut(bool) -> bool,
) {
    let Some(format) = surface_format(backend, flags, applied.format) else {
        return;
    };
    let raw = format.remove_srgb_suffix();
    let metal = backend == wgpu::Backend::Metal;
    // Browser canvases already expose the raw format. Only use the view Bevy acquired.
    if backend == wgpu::Backend::BrowserWebGpu
        || applied.color_space != wgpu::SurfaceColorSpace::Auto
        || applied.usage != TextureUsages::RENDER_ATTACHMENT
        || applied.view_formats.contains(&raw)
        || (metal && !live_mailbox(false))
    {
        return;
    }
    applied.view_formats.push(raw);
    configure(&applied);
    if metal && !live_mailbox(true) {
        applied.view_formats.clear();
        configure(&applied);
    }
}

/// Preserve Bevy's negotiated format and color space. Add only the alternate HUD view.
pub(super) fn configure_surface(
    windows: Query<(&ExtractedWindow, &SurfaceData)>,
    adapter: Option<Res<RenderAdapter>>,
    info: Option<Res<RenderAdapterInfo>>,
    device: Res<RenderDevice>,
    #[cfg(target_os = "macos")] _main: bevy::ecs::system::NonSendMarker,
) {
    let (Some(adapter), Some(info)) = (adapter, info) else {
        return;
    };
    let flags = adapter.get_downlevel_capabilities().flags;
    for (window, data) in &windows {
        if data.needs_reconfiguration()
            || window.swap_chain_texture.is_some()
            || !window.is_drawable(device.limits().max_texture_dimension_2d)
        {
            continue;
        }
        // Bevy retains its original descriptor. wgpu tracks the last configure per surface,
        // including recovery with an identical size and present mode.
        let Some(surface) = data.surface() else {
            continue;
        };
        let Some(applied) = surface.get_configuration() else {
            continue;
        };
        let mode = applied.present_mode;
        configure_views(
            applied,
            info.backend,
            flags,
            |config| device.configure_surface(surface, config),
            |alternate| has_mailbox(surface, mode, alternate),
        );
    }
}

/// Check the acquired image itself because Bevy can recreate the surface without the extra view.
fn encoded_format(texture: &wgpu::Texture) -> Option<TextureFormat> {
    let format = texture.format();
    let raw = format.remove_srgb_suffix();
    if raw == format {
        return Some(raw);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if texture.as_core()?.descriptor().view_formats.contains(&raw) {
        return Some(raw);
    }
    None
}

/// Both the raw attachment and the output view must match the scene.
pub(super) fn output_pair(
    scene: TextureFormat,
    format: TextureFormat,
    view: Option<TextureFormat>,
    usage: TextureUsages,
) -> bool {
    format == scene.remove_srgb_suffix()
        && view == Some(scene)
        && usage.contains(TextureUsages::RENDER_ATTACHMENT)
        && !usage.intersects(TextureUsages::TRANSIENT_ATTACHMENT | TextureUsages::COPY_SRC)
}

/// Vulkan can resolve to the image's native transfer function even through an sRGB view.
fn direct_resolve_supported(backend: wgpu::Backend, samples: u32, storage: TextureFormat) -> bool {
    samples != 2 || backend != wgpu::Backend::Vulkan || storage.has_srgb_suffix()
}

/// Disabled post effects can keep compiled pipelines without reading scene colour.
fn mod_color_consumers(world: &World) -> bool {
    world.get_resource::<ModRenderScene>().is_some_and(|mods| {
        mods.passes.iter().any(|pass| pass.enabled)
            || !mods.masks.is_empty()
            || !mods.retained.is_empty()
    })
}

/// Both direct paths use the window's sRGB attachment with no intervening filter.
fn direct_sdr(world: &World, view: Entity) -> bool {
    nodes::sdr_output(world, view)
        && ResolvedCompositingSpace::space(world.get(view)).is_none_or(|space| space.is_linear())
        && world.get::<Smaa>(view).is_none()
        && world.get::<CameraMotionBlur>(view).is_none()
        && world.get::<MainPassResolutionOverride>(view).is_none()
}

/// A world drawn on the window cannot supply a resolved scene to later passes.
fn direct_view(world: &World, view: Entity, samples: u32, format: TextureFormat) -> bool {
    matches!(samples, 1 | 2)
        && (samples == 1
            || world
                .get_resource::<resolve_lut::ResolveLut>()
                .and_then(|lut| lut.get(format))
                .is_some())
        && world.get::<RenderScaleOutput>(view).is_none()
        && direct_sdr(world, view)
        && world
            .get_resource::<render_scene::ScreenOverlayScene>()
            .is_none_or(|overlay| overlay.layers.is_empty())
        && !mod_color_consumers(world)
        && crate::hand_rig_render::node::permits_direct(world, samples, format)
}

/// The upscaler reads the resolved world and writes the same SDR format at native size.
fn direct_upscale(world: &World, view: Entity, samples: u32, extent: [u32; 2]) -> bool {
    samples == 1
        && world
            .get::<RenderScaleOutput>(view)
            .is_some_and(|scaled| scaled.0.to_array() == extent)
        && direct_sdr(world, view)
}

/// Validate the acquired image before routing either the world or its upscale into it.
fn direct_output(
    world: &World,
    view: Entity,
    camera: &ExtractedCamera,
    scene: &SceneTarget,
    ui: BatchUse,
) -> Option<Output> {
    let Some(NormalizedRenderTarget::Window(window)) = &camera.target else {
        return None;
    };
    if camera.viewport.is_some()
        || matches!(camera.clear_color, ClearColorConfig::None)
        || world
            .get_resource::<bevy::render::view::window::screenshot::RenderScreenshotTargets>()
            .is_some_and(|targets| targets.captures_window(window.entity()))
        || !world.contains_resource::<crate::chunk::transparent::gamma_pass::TransparentInstalled>()
        || world.get::<ViewUpscalingPipeline>(view).is_none()
    {
        return None;
    }
    let target = world.get::<ViewTarget>(view)?;
    let output = target.out_texture()?;
    let texture = output.texture();
    let backend = world.get_resource::<RenderAdapterInfo>()?.backend;
    let samples = scene.texture.sample_count();
    if !direct_resolve_supported(backend, samples, texture.format())
        || !output_pair(
            scene.format(),
            encoded_format(texture)?,
            target.out_texture_view_format(),
            texture.usage(),
        )
        || texture.sample_count() != 1
        || texture.mip_level_count() != 1
        || surface_format(
            backend,
            world
                .get_resource::<RenderAdapter>()?
                .get_downlevel_capabilities()
                .flags,
            scene.format(),
        ) != Some(scene.format())
    {
        return None;
    }
    route_output(world, view, scene, ui, output)
}

/// Route a compatible acquired view to the pass producing native pixels.
fn route_output(
    world: &World,
    view: Entity,
    scene: &SceneTarget,
    ui: BatchUse,
    output: &TextureView,
) -> Option<Output> {
    let samples = scene.texture.sample_count();
    if direct_upscale(world, view, samples, crate::render_bounds::extent(output)) {
        DirectOutput::prepare(world, view, output, ui).map(Output::Upscale)
    } else if output.texture().size() == scene.texture.size()
        && direct_view(world, view, samples, scene.format())
    {
        DirectOutput::prepare(world, view, output, ui).map(Output::Scene)
    } else {
        None
    }
}

/// Later consumers of this view's depth in the native 3D schedule.
#[derive(Default)]
struct DepthUsers {
    blur: bool,
    smaa: bool,
    pack: bool,
    mods: bool,
    viewmodel: bool,
    direct_cull: bool,
    blocks: bool,
    projected_ui: bool,
    transparent: bool,
    shadows: bool,
    far: bool,
    late_cull: bool,
}

impl DepthUsers {
    /// Presence is conservative while pipeline compilation can still suppress a draw.
    fn for_view(world: &World, entity: Entity, view: &ExtractedView, ui: BatchUse) -> Self {
        Self {
            blur: world.get::<CameraMotionBlur>(entity).is_some(),
            smaa: world.get::<Smaa>(entity).is_some(),
            pack: world.get::<ShaderPackRendering>(entity).is_some(),
            // Mod preparation retires the depth resolve when its last enabled reader leaves.
            mods: mod_color_consumers(world),
            viewmodel: world
                .get_resource::<render_scene::ViewmodelScene>()
                .is_some_and(|scene| scene.frame.is_some()),
            direct_cull: crate::chunk::direct_depth(world, entity),
            blocks: crate::chunk::blocks::drawing::contains(world, entity, None, None),
            projected_ui: ui.needs_depth,
            transparent: world
                .get_resource::<ViewSortedRenderPhases<Transparent3d>>()
                .and_then(|phases| phases.get(&view.retained_view_entity))
                .is_some_and(|phase| !phase.items.is_empty()),
            shadows: crate::entity_shadow_render::reads_depth(world, entity),
            far: crate::far_terrain::node::reads_depth(world, entity),
            late_cull: crate::chunk::late_depth(world, entity),
        }
    }

    /// Sampled readers have no depth attachment to discard. Unordered passes retain depth.
    fn last_writer(&self) -> Option<WorldPass> {
        if self.blur
            || self.smaa
            || self.pack
            || self.mods
            || self.viewmodel
            || self.direct_cull
            || self.blocks
        {
            None
        } else if self.projected_ui {
            Some(WorldPass::WorldUi)
        } else if self.transparent {
            Some(WorldPass::Transparent)
        } else if self.shadows {
            None
        } else if self.far {
            Some(WorldPass::Far)
        } else if self.late_cull {
            Some(WorldPass::LateCull)
        } else {
            Some(WorldPass::Opaque)
        }
    }
}

type Cameras = QueryState<(Entity, &'static ExtractedCamera)>;

/// Stacked cameras can share both colour and depth. Admit only a single active camera.
pub(super) fn plan(world: &mut World, mut cameras: Local<Option<Cameras>>) {
    let Ok((entity, camera)) = cameras.get_or_insert_with(|| world.query()).single(world) else {
        return;
    };
    let (Some(scene), Some(view), Some(depth)) = (
        world.get::<SceneTarget>(entity),
        world.get::<ExtractedView>(entity),
        world.get::<ViewDepthStencilTexture>(entity),
    ) else {
        return;
    };
    if camera.schedule != Core3d.intern()
        || !super::opaque_pass_installed(world)
        || crate::gpu_timing::splits_opaque_pass(world)
        || world
            .get_resource::<render_scene::PanoramaScene>()
            .is_some_and(|panorama| !panorama.game_visible())
        || depth.attachment.previous_frame_texture.is_some()
        || depth.texture().usage().contains(TextureUsages::COPY_SRC)
    {
        return;
    }
    let ui = BatchUse::current(world);
    let output = direct_output(world, entity, camera, scene, ui);
    let depth = match world
        .get::<Camera3d>(entity)
        .map(|camera| &camera.depth_load_op)
    {
        Some(Camera3dDepthLoadOp::Clear(_)) => {
            DepthUsers::for_view(world, entity, view, ui).last_writer()
        }
        _ => None,
    };
    // Colour can outlive world depth. Even a depth-free projected batch needs the samples.
    let resolve = if matches!(output, Some(Output::Scene(_)))
        && scene.texture.sample_count() == 2
        && world
            .get_resource::<render_scene::HandRigScene>()
            .is_none_or(|rig| !rig.is_active())
        && !ui.projected
    {
        depth
    } else {
        None
    };
    let frame = Frame {
        output,
        depth,
        resolve,
    };
    world.get_mut::<SceneTarget>(entity).unwrap().frame = frame;
}

/// Drop all acquired views before presentation or any surface reconfiguration.
pub(super) fn release(mut scenes: Query<&mut SceneTarget>) {
    for mut scene in &mut scenes {
        scene.frame = default();
    }
}

#[cfg(test)]
#[path = "frame_tests.rs"]
mod tests;

#[test]
fn disabled_post_effect_releases_opaque_depth() {
    let (mut world, entity, _, _) = super::tests::view_fixture();
    let mut mods = ModRenderScene::default();
    mods.passes = [::mod_render::Pass {
        name: String::new(),
        order: 0,
        depth: true,
        masks: vec![],
        source: "".into(),
        shader: "".into(),
        revision: 1,
        enabled: true,
        params: default(),
    }]
    .into();
    world.insert_resource(mods);
    let writer = |world: &World| {
        DepthUsers::for_view(
            world,
            entity,
            world.get(entity).unwrap(),
            BatchUse::default(),
        )
        .last_writer()
    };
    assert_eq!(writer(&world), None);
    std::sync::Arc::make_mut(&mut world.resource_mut::<ModRenderScene>().passes)[0].enabled = false;
    assert_eq!(writer(&world), Some(WorldPass::Opaque));
}

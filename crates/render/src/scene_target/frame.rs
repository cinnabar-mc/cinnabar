//! The acquired output and last depth writer are known only after all view preparation.
use super::*;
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
    CameraMotionBlur, ModRenderScene, SCENE_COLOR_FORMAT, shaderpack::ShaderPackRendering,
};

#[derive(Default)]
pub(super) struct Frame {
    pub(super) output: Option<DirectOutput>,
    depth: Option<WorldPass>,
    resolve: Option<WorldPass>,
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

impl SceneTarget {
    /// The acquired output, if the scene bypasses Bevy's main texture this frame.
    pub(crate) fn direct_output(&self) -> Option<&DirectOutput> {
        self.frame.output.as_ref()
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

/// Metal drawables are BGRA and FIFO may be framebuffer-only. GL lacks surface view formats.
fn compatible(backend: wgpu::Backend, flags: wgpu::DownlevelFlags) -> bool {
    matches!(
        backend,
        wgpu::Backend::Vulkan | wgpu::Backend::Dx12 | wgpu::Backend::BrowserWebGpu
    ) && flags
        .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS | wgpu::DownlevelFlags::VIEW_FORMATS)
}

/// Bevy configures the sRGB view of a UNORM surface, but not the reverse. Only select a
/// supported SDR pair before the first acquisition, without adding swap-chain usages.
pub(super) fn configure_surface(
    mut windows: Query<(&ExtractedWindow, &mut SurfaceData), Added<SurfaceData>>,
    adapter: Option<Res<RenderAdapter>>,
    info: Option<Res<RenderAdapterInfo>>,
    device: Res<RenderDevice>,
) {
    let (Some(adapter), Some(info)) = (adapter, info) else {
        return;
    };
    for (window, mut data) in &mut windows {
        let config = data.configuration();
        let raw = SCENE_COLOR_FORMAT.remove_srgb_suffix();
        if window.swap_chain_texture.is_some()
            || !matches!(
                config.format,
                TextureFormat::Rgba8UnormSrgb | TextureFormat::Bgra8UnormSrgb
            )
            || config.usage != TextureUsages::RENDER_ATTACHMENT
            || config.color_space != wgpu::SurfaceColorSpace::Auto
            || !compatible(info.backend, adapter.get_downlevel_capabilities().flags)
        {
            continue;
        }
        let Some(surface) = data.surface() else {
            continue;
        };
        let caps = surface.get_capabilities(&adapter);
        if caps.usages.contains(config.usage)
            && caps.formats.contains(&raw)
            && caps
                .color_spaces(raw)
                .contains(wgpu::SurfaceColorSpaces::SRGB)
        {
            data.set_format(&device, raw, wgpu::SurfaceColorSpace::Auto);
        }
    }
}

/// The raw view is legal by construction only when UNORM is the actual acquired format.
fn output_pair(format: TextureFormat, view: Option<TextureFormat>, usage: TextureUsages) -> bool {
    format == SCENE_COLOR_FORMAT.remove_srgb_suffix()
        && view == Some(SCENE_COLOR_FORMAT)
        && usage.contains(TextureUsages::RENDER_ATTACHMENT)
        && !usage.contains(TextureUsages::TRANSIENT_ATTACHMENT)
}

/// A mask can read depth and a styled mask can also read the scene.
fn mod_consumers(world: &World) -> bool {
    world.get_resource::<ModRenderScene>().is_some_and(|mods| {
        !mods.passes.is_empty() || !mods.masks.is_empty() || !mods.retained.is_empty()
    })
}

/// Excludes any pass that samples the resolved scene or needs its own colour transform.
fn direct_view(world: &World, view: Entity, samples: u32) -> bool {
    matches!(samples, 1 | 2)
        && (samples == 1 || world.contains_resource::<resolve_lut::ResolveLut>())
        && nodes::plain_output(world, view)
        && ResolvedCompositingSpace::space(world.get(view)).is_none_or(|space| space.is_linear())
        && world.get::<Smaa>(view).is_none()
        && world.get::<CameraMotionBlur>(view).is_none()
        && world.get::<MainPassResolutionOverride>(view).is_none()
        && world
            .get_resource::<render_scene::ScreenOverlayScene>()
            .is_none_or(|overlay| overlay.layers.is_empty())
        && !mod_consumers(world)
        && crate::hand_rig_render::node::permits_direct(world, samples)
}

/// Both the camera and the acquired texture must still match the prepared full-size scene.
fn direct_output(
    world: &World,
    view: Entity,
    camera: &ExtractedCamera,
    scene: &SceneTarget,
    ui: BatchUse,
) -> Option<DirectOutput> {
    if !matches!(camera.target, Some(NormalizedRenderTarget::Window(_)))
        || camera.viewport.is_some()
        || matches!(camera.clear_color, ClearColorConfig::None)
        || scene.format() != SCENE_COLOR_FORMAT
        || !world.contains_resource::<crate::chunk::transparent::gamma_pass::TransparentInstalled>()
        || world.get::<ViewUpscalingPipeline>(view).is_none()
    {
        return None;
    }
    let target = world.get::<ViewTarget>(view)?;
    let output = target.out_texture()?;
    let texture = output.texture();
    if !output_pair(
        texture.format(),
        target.out_texture_view_format(),
        texture.usage(),
    ) || texture.size() != scene.texture.size()
        || texture.sample_count() != 1
        || texture.mip_level_count() != 1
        || !compatible(
            world.get_resource::<RenderAdapterInfo>()?.backend,
            world
                .get_resource::<RenderAdapter>()?
                .get_downlevel_capabilities()
                .flags,
        )
        || !direct_view(world, view, scene.texture.sample_count())
    {
        return None;
    }
    DirectOutput::prepare(world, view, output, ui)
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
            mods: mod_consumers(world),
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
    let resolve = if output.is_some()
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

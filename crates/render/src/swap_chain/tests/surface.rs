//! A window surface that acquires textures, which the noop backend cannot do. It runs Bevy's own
//! window systems, so tests see the views and ordering of a real deferred acquisition.

use bevy::{
    app::SubApp,
    camera::RenderTarget,
    ecs::system::RunSystemOnce,
    prelude::*,
    render::{
        Render, RenderSystems,
        camera::SortedCameras,
        render_asset::RenderAssets,
        renderer::{RenderAdapter, RenderDevice, RenderInstance},
        sync_world::MainEntity,
        texture::{GpuImage, ManualTextureViews, TextureCache},
        view::{
            ViewTargetAttachments, clear_view_attachments, prepare_view_attachments,
            prepare_view_targets,
            window::{
                ExtractedWindow, acquire_deferred_swap_chains, create_surfaces, prepare_windows,
                screenshot::RenderScreenshotTargets,
            },
        },
    },
    window::{PresentMode, PrimaryWindow, RawHandleWrapper, WindowRef, WindowWrapper},
};
use std::{fmt, pin::Pin, sync::Arc};
use wgpu::{
    custom::{
        DispatchAdapter, DispatchDevice, DispatchSurface, DispatchSurfaceOutputDetail,
        DispatchTexture, DispatchTextureView, EnumerateAdapterFuture, InstanceInterface,
        RequestAdapterFuture, SurfaceInterface, SurfaceOutputDetailInterface, TextureInterface,
        TextureViewInterface,
    },
    rwh::{self, HasDisplayHandle, HasWindowHandle},
};

/// An instance and surface that call the closure on every acquisition, in place of the wait.
#[derive(Clone)]
struct Backend(Arc<dyn Fn() + Send + Sync>);

impl fmt::Debug for Backend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("test surface")
    }
}

impl InstanceInterface for Backend {
    fn new(_: wgpu::InstanceDescriptor) -> Self {
        unreachable!("tests construct the backend")
    }

    unsafe fn create_surface(
        &self,
        _: wgpu::SurfaceTargetUnsafe,
    ) -> Result<DispatchSurface, wgpu::CreateSurfaceError> {
        Ok(DispatchSurface::custom(self.clone()))
    }

    fn request_adapter(
        &self,
        _: &wgpu::RequestAdapterOptions<'_, '_>,
    ) -> Pin<Box<dyn RequestAdapterFuture>> {
        unreachable!("tests use a noop or native adapter")
    }

    fn poll_all_devices(&self, _: bool) -> bool {
        true
    }

    fn wgsl_language_features(&self) -> wgpu::WgslLanguageFeatures {
        wgpu::WgslLanguageFeatures::empty()
    }

    fn enumerate_adapters(&self, _: wgpu::Backends) -> Pin<Box<dyn EnumerateAdapterFuture>> {
        unreachable!("tests use a noop or native adapter")
    }
}

impl SurfaceInterface for Backend {
    fn get_capabilities(&self, _: &DispatchAdapter) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: vec![wgpu::TextureFormat::Rgba8UnormSrgb],
            present_modes: vec![wgpu::PresentMode::Fifo],
            ..Default::default()
        }
    }

    fn configure(&self, _: &DispatchDevice, _: &wgpu::SurfaceConfiguration) {}

    fn get_current_texture(
        &self,
        desc: Option<wgpu::TextureDescriptor<'static>>,
    ) -> (
        Option<DispatchTexture>,
        wgpu::SurfaceStatus,
        DispatchSurfaceOutputDetail,
    ) {
        (self.0)();
        (
            Some(DispatchTexture::custom(Output(
                desc.expect("configured surface"),
            ))),
            wgpu::SurfaceStatus::Good,
            DispatchSurfaceOutputDetail::custom(Handle),
        )
    }
}

/// An acquired texture and its view. It has a size and format, but nothing can draw to it.
#[derive(Debug)]
struct Output(wgpu::TextureDescriptor<'static>);

impl TextureInterface for Output {
    fn create_view(&self, _: &wgpu::TextureViewDescriptor<'_>) -> DispatchTextureView {
        DispatchTextureView::custom(Handle)
    }

    fn destroy(&self) {}

    fn size(&self) -> wgpu::Extent3d {
        self.0.size
    }

    fn mip_level_count(&self) -> u32 {
        self.0.mip_level_count
    }

    fn sample_count(&self) -> u32 {
        self.0.sample_count
    }

    fn dimension(&self) -> wgpu::TextureDimension {
        self.0.dimension
    }

    fn format(&self) -> wgpu::TextureFormat {
        self.0.format
    }

    fn usage(&self) -> wgpu::TextureUsages {
        self.0.usage
    }

    fn texture_binding_view_dimension(&self) -> Option<wgpu::TextureViewDimension> {
        self.0.texture_binding_view_dimension
    }
}

impl TextureViewInterface for Handle {}

impl SurfaceOutputDetailInterface for Handle {
    fn texture_discard(&self) {}

    fn texture_release(&self) {}
}

#[derive(Debug)]
struct Handle;

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> Result<rwh::WindowHandle<'_>, rwh::HandleError> {
        // SAFETY: This integer-only web fixture is never passed to a native API.
        Ok(unsafe { rwh::WindowHandle::borrow_raw(rwh::WebWindowHandle::new(1).into()) })
    }
}

impl HasDisplayHandle for Handle {
    fn display_handle(&self) -> Result<rwh::DisplayHandle<'_>, rwh::HandleError> {
        Ok(rwh::DisplayHandle::web())
    }
}

/// Opens the primary window, `main` in the main world, with a surface that calls `wait` on every
/// acquisition. A world without an adapter or device gets noop ones.
pub(crate) fn open_window(
    world: &mut World,
    main: Entity,
    size: [u32; 2],
    wait: impl Fn() + Send + Sync + 'static,
) {
    if !world.contains_resource::<RenderAdapter>() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            backend_options: wgpu::BackendOptions {
                noop: wgpu::NoopBackendOptions::enabled(),
                ..default()
            },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = bevy::tasks::block_on(instance.request_adapter(&default()))
            .expect("enabled NOOP adapter");
        if !world.contains_resource::<RenderDevice>() {
            let (device, _) =
                bevy::tasks::block_on(adapter.request_device(&default())).expect("NOOP device");
            world.insert_resource(RenderDevice::from(device));
        }
        world.insert_resource(RenderAdapter::new(adapter));
    }
    world.insert_resource(RenderInstance::new(wgpu::Instance::from_custom(Backend(
        Arc::new(wait),
    ))));
    world.init_resource::<SortedCameras>();
    world.spawn((
        MainEntity::from(main),
        PrimaryWindow,
        RawHandleWrapper::new(&WindowWrapper::new(Handle)).unwrap(),
        ExtractedWindow {
            physical_width: size[0],
            physical_height: size[1],
            present_mode: PresentMode::Fifo,
            desired_maximum_frame_latency: None,
            swap_chain_texture_view: None,
            swap_chain_texture: None,
            swap_chain_texture_format: None,
            swap_chain_texture_view_format: None,
            size_changed: false,
            present_mode_changed: false,
            transparent: false,
            display_target: Default::default(),
            color_space_request_changed: false,
            resolved_color_space: None,
            alpha_mode: default(),
            // Acquires even before a camera is sorted onto the window.
            needs_initial_present: true,
        },
    ));
    world.run_system_once(create_surfaces).unwrap();
}

/// Requests a screenshot of the primary window, which makes it acquire early.
pub(crate) fn capture_window(world: &mut World) {
    let main = world
        .query_filtered::<MainEntity, With<PrimaryWindow>>()
        .single(world)
        .unwrap();
    let target = RenderTarget::Window(WindowRef::Entity(main))
        .normalize(None)
        .unwrap();
    let mut targets = RenderScreenshotTargets::default();
    targets.insert(Entity::PLACEHOLDER, target);
    world.insert_resource(targets);
}

/// Runs Bevy's window and view preparation for one frame.
pub(crate) fn prepare_views(world: &mut World) {
    world.init_resource::<RenderAssets<GpuImage>>();
    world.init_resource::<ManualTextureViews>();
    world.init_resource::<ViewTargetAttachments>();
    world.init_resource::<TextureCache>();
    world.init_resource::<ClearColor>();
    world.run_system_once(clear_view_attachments).unwrap();
    world.run_system_once(prepare_windows).unwrap();
    world.run_system_once(prepare_view_attachments).unwrap();
    world.run_system_once(prepare_view_targets).unwrap();
}

/// Stands in for applying extracted commands, which orders frame-start markers in production.
fn apply_extracted(_: &mut World) {}

/// A render app that acquires once per frame, early or late, with Bevy's ordering.
pub(crate) fn render_app(wait: impl Fn() + Send + Sync + 'static) -> SubApp {
    let mut app = SubApp::new();
    app.add_schedule(Render::base_schedule()).add_systems(
        Render,
        (
            apply_extracted.in_set(RenderSystems::ExtractCommands),
            prepare_windows.in_set(RenderSystems::PrepareViews),
            acquire_deferred_swap_chains
                .after(RenderSystems::Prepare)
                .before(RenderSystems::Render),
        ),
    );
    let main = app.world_mut().spawn_empty().id();
    open_window(app.world_mut(), main, [4, 4], wait);
    app
}

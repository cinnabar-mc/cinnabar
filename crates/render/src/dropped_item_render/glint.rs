//! Item glint instance parameters, sampling and retained texture uploads.

use std::sync::Arc;

use bevy::{
    prelude::default,
    render::{
        render_resource::{
            AddressMode, Extent3d, FilterMode, Sampler, SamplerDescriptor, Texture,
            TextureDataOrder, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages,
            TextureView, TextureViewDescriptor,
        },
        renderer::{RenderDevice, RenderQueue},
    },
};
use render_scene::DroppedItemScene;

use super::{GpuItemInstance, ItemGpu};

/// Uploaded foil artwork and its immutable pixel identity for retained reuse.
pub(super) struct UploadedGlint {
    pub(super) _texture: Texture,
    pub(super) view: TextureView,
    pub(super) pixels: Option<Arc<[u8]>>,
    /// Original raster dimensions, before device fitting.
    pub(super) source_size: [u32; 2],
}

/// Packs one drawn copy, marking whether its per-vertex item glint scale applies. The rest of that
/// attribute carries what rounding took from the copy's position.
pub(super) fn pack_instance(
    instance: &render_model::DroppedItemInstance,
    placement: u32,
) -> GpuItemInstance {
    let [x, y, z] = instance.position_remainder;
    GpuItemInstance {
        rows: instance.world_from_item,
        meta: [
            placement,
            instance.block_level,
            instance.sky_level,
            instance.overlay_rgba8,
        ],
        glint: [if instance.glint { 1.0 } else { 0.0 }, x, y, z],
    }
}

/// Creates the repeat sampler used by the item's two animated glint layers.
pub(super) fn sampler(device: &RenderDevice) -> Sampler {
    device.create_sampler(&SamplerDescriptor {
        label: Some("repeat dropped item glint sampler"),
        address_mode_u: AddressMode::Repeat,
        address_mode_v: AddressMode::Repeat,
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    })
}

/// Uploads the scene's item glint, or a transparent texel without one, keeping the texture
/// while its dimensions and pixels are unchanged.
pub(super) fn upload(
    scene: &DroppedItemScene,
    device: &RenderDevice,
    queue: &RenderQueue,
    gpu: &mut ItemGpu,
) {
    let raster = scene.glint.as_ref();
    let size = raster.map_or([1, 1], |raster| {
        [u32::from(raster.width), u32::from(raster.height)]
    });
    let pixels = raster.map(|raster| Arc::clone(&raster.rgba8));
    if let Some(current) = &gpu.glint
        && current.source_size == size
        && match (&current.pixels, &pixels) {
            (Some(current), Some(pixels)) => Arc::ptr_eq(current, pixels),
            (None, None) => true,
            _ => false,
        }
    {
        return;
    }
    let fitted = raster.map(|raster| raster.fit_within(device.limits().max_texture_dimension_2d));
    let (width, height, data): (u32, u32, &[u8]) = match fitted.as_deref() {
        Some(raster) => (
            u32::from(raster.width),
            u32::from(raster.height),
            &raster.rgba8,
        ),
        None => (1, 1, &[0; 4]),
    };
    let texture = device.create_texture_with_data(
        queue,
        &TextureDescriptor {
            label: Some("dropped item glint"),
            size: Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        },
        TextureDataOrder::LayerMajor,
        data,
    );
    let view = texture.create_view(&TextureViewDescriptor::default());
    gpu.glint = Some(UploadedGlint {
        _texture: texture,
        view,
        pixels,
        source_size: size,
    });
    gpu.bind_group = None;
}

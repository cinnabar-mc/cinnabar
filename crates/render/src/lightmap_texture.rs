//! The world lightmap has one mip in gamma space, with block across and sky down.

use crate::queue_writes::ProfiledQueue as _;
use render_model::LIGHTMAP_SIDE;

/// Allocates the single view retained across lighting changes and atmosphere rebinds.
pub(crate) fn create(device: &wgpu::Device) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("world RGB lightmap"),
            size: wgpu::Extent3d {
                width: LIGHTMAP_SIDE,
                height: LIGHTMAP_SIDE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            texture_binding_view_dimension: None,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

/// Filters across adjacent light levels without wrapping the first and last rows or columns.
pub(crate) fn sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("world lightmap clamp linear"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

/// Queue writes accept tightly packed rows, including this texture's 64-byte rows.
pub(crate) fn upload(queue: &wgpu::Queue, view: &wgpu::TextureView, texels: &[[u8; 4]; 256]) {
    let texture = view.texture();
    queue.profiled_write_texture(
        texture.as_image_copy(),
        bytemuck::cast_slice(texels),
        wgpu::TexelCopyBufferLayout {
            bytes_per_row: Some(LIGHTMAP_SIDE * 4),
            ..Default::default()
        },
        texture.size(),
    );
}

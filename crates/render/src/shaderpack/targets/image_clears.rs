//! One zero buffer shared by all clearable images of a view.

use wgpu::{Buffer, CommandEncoder, Device, Extent3d, Texture};

/// One view shares this space across images, reusing it for each slab.
const MAX_CLEAR_BYTES: u64 = 8 << 20;

pub(super) struct ImageClears {
    zero: Buffer,
}

/// Aligned copy layout for one uncompressed storage image.
struct Layout {
    size: Extent3d,
    pitch: u32,
}

impl Layout {
    /// Includes row padding so whole slices can share a copy.
    fn new(size: Extent3d, texel_bytes: u32) -> Self {
        Self {
            pitch: (size.width * texel_bytes).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT),
            size,
        }
    }

    /// Storage images always have a single uncompressed texel per block.
    fn of(image: &Texture) -> Self {
        Self::new(
            image.size(),
            image
                .format()
                .block_copy_size(None)
                .expect("storage image texel size"),
        )
    }

    /// Scratch space for one copy of the entire image.
    fn bytes(&self) -> u64 {
        u64::from(self.pitch)
            * u64::from(self.size.height)
            * u64::from(self.size.depth_or_array_layers)
    }

    /// Packs whole slices when possible, otherwise copies strips of rows.
    fn copies(&self, capacity: u64) -> impl Iterator<Item = (wgpu::Origin3d, Extent3d)> {
        let rows = capacity / u64::from(self.pitch);
        let size = self.size;
        let height = rows.min(u64::from(size.height)) as u32;
        let layers =
            (rows / u64::from(size.height)).clamp(1, u64::from(size.depth_or_array_layers)) as u32;
        (0..size.depth_or_array_layers)
            .step_by(layers as usize)
            .flat_map(move |z| {
                (0..size.height).step_by(height as usize).map(move |y| {
                    (
                        wgpu::Origin3d { x: 0, y, z },
                        Extent3d {
                            width: size.width,
                            height: height.min(size.height - y),
                            depth_or_array_layers: layers.min(size.depth_or_array_layers - z),
                        },
                    )
                })
            })
    }
}

impl ImageClears {
    /// Returns `None` for an empty image list and falls back to one row under memory pressure.
    pub(super) fn new<'a>(
        device: &Device,
        images: impl Iterator<Item = &'a Texture>,
    ) -> Result<Option<Self>, String> {
        const LABEL: &str = "shader pack image clear zeros";
        let mut bytes = 0u64;
        let mut row = 0u64;
        for image in images {
            let layout = Layout::of(image);
            bytes = bytes.max(layout.bytes());
            row = row.max(u64::from(layout.pitch));
        }
        if bytes == 0 {
            return Ok(None);
        }
        let render_device = bevy::render::renderer::RenderDevice::from(device.clone());
        let create = |size| {
            crate::gpu_allocation::checked(&render_device, LABEL, size, || {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(LABEL),
                    size,
                    usage: wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                })
            })
        };
        let size = bytes
            .min(device.limits().max_buffer_size)
            .min(MAX_CLEAR_BYTES);
        let zero = if size > row
            && let Some(buffer) = create(size)
        {
            buffer
        } else {
            create(row).ok_or_else(|| format!("{LABEL} ran out of GPU memory"))?
        };
        Ok(Some(Self { zero }))
    }

    /// Clears every slice before the first pack program reads the image.
    pub(super) fn record(&self, encoder: &mut CommandEncoder, image: &Texture) {
        let layout = Layout::of(image);
        for (origin, size) in layout.copies(self.zero.size()) {
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: &self.zero,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(layout.pitch),
                        rows_per_image: Some(size.height),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    origin,
                    ..image.as_image_copy()
                },
                size,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_k_clear_uses_bounded_slabs_and_can_fall_back_to_one_row() {
        let (device, _) = Device::noop(&Default::default());
        let image = super::super::target(
            &device,
            "4K clear",
            wgpu::TextureFormat::Rgba32Uint,
            [3840, 2160],
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let layout = Layout::of(&image.texture);
        let allocate = || ImageClears::new(&device, std::iter::once(&image.texture));
        let clears = allocate().unwrap().unwrap();
        assert_eq!(clears.zero.size(), MAX_CLEAR_BYTES);
        let copies = layout.copies(clears.zero.size()).collect::<Vec<_>>();
        assert_eq!(copies.len(), 16);
        assert_eq!(
            copies.iter().map(|(_, size)| size.height).sum::<u32>(),
            layout.size.height
        );

        let row = u64::from(layout.pitch);
        {
            let _failure = crate::gpu_allocation::inject(move |_, bytes| bytes > row);
            assert_eq!(allocate().unwrap().unwrap().zero.size(), row);
        }
        let _failure = crate::gpu_allocation::inject(|_, _| true);
        assert!(allocate().is_err());
    }

    #[test]
    fn padded_volume_fits_in_one_copy() {
        let size = Extent3d {
            width: 17,
            height: 257,
            depth_or_array_layers: 3,
        };
        let layout = Layout::new(size, 16);
        assert_eq!(
            layout
                .copies(layout.bytes().min(MAX_CLEAR_BYTES))
                .collect::<Vec<_>>(),
            [(wgpu::Origin3d::ZERO, size)]
        );
    }

    #[test]
    fn limited_scratch_covers_partial_rows_and_slices() {
        let layout = Layout::new(
            Extent3d {
                width: 17,
                height: 5,
                depth_or_array_layers: 3,
            },
            4,
        );
        for (rows, count) in [(2, 9), (5, 3), (12, 2)] {
            let copies = layout
                .copies(rows * u64::from(layout.pitch))
                .collect::<Vec<_>>();
            assert_eq!(copies.len(), count);
            assert_eq!(
                copies
                    .iter()
                    .map(|(_, size)| size.height * size.depth_or_array_layers)
                    .sum::<u32>(),
                15
            );
        }
    }

    #[test]
    fn clears_cover_wide_rows_and_every_volume_slice() {
        let Some(gpu) = crate::gpu_snapshot::Gpu::new() else {
            return;
        };
        let wide_format = wgpu::TextureFormat::Rgba32Uint;
        let wide_texels = 4097;
        for (dimension, format, size, load) in [
            (
                wgpu::TextureDimension::D1,
                wide_format,
                [
                    gpu.device
                        .limits()
                        .max_texture_dimension_1d
                        .min(wide_texels),
                    1,
                    1,
                ],
                "textureLoad(image, i32(id.x), 0)",
            ),
            (
                wgpu::TextureDimension::D3,
                wgpu::TextureFormat::Rgba8Uint,
                [17, 257, 3],
                "textureLoad(image, vec3<i32>(i32(id.x % dims.x), i32((id.x / dims.x) % dims.y), i32(id.x / (dims.x * dims.y))), 0)",
            ),
        ] {
            let image = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: size[2],
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension,
                format,
                usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::TEXTURE_BINDING,
                texture_binding_view_dimension: None,
                view_formats: &[],
            });
            let texel_bytes = format.block_copy_size(None).unwrap();
            let count = size.into_iter().product::<u32>();
            gpu.queue.write_texture(
                image.as_image_copy(),
                &vec![255; (count * texel_bytes) as usize],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * texel_bytes),
                    rows_per_image: Some(size[1]),
                },
                image.size(),
            );
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            let clears = ImageClears::new(&gpu.device, std::iter::once(&image))
                .unwrap()
                .unwrap();
            clears.record(&mut encoder, &image);
            gpu.queue.submit([encoder.finish()]);
            let view = image.create_view(&Default::default());
            let shape = if dimension == wgpu::TextureDimension::D1 {
                "1d"
            } else {
                "3d"
            };
            let source = format!("@group(0) @binding(0) var image: texture_{shape}<u32>;
                @group(0) @binding(1) var<storage, read_write> output: array<vec4<u32>>;
                @compute @workgroup_size(1) fn witness(@builtin(global_invocation_id) id: vec3<u32>) {{ let dims = textureDimensions(image); output[id.x] = {load}; }}");
            let pixels = gpu.compute_readback(
                &source,
                &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
                1,
                count as usize,
                count,
            );
            assert!(pixels.iter().all(|pixel| *pixel == [0; 4]), "{dimension:?}");
        }
    }
}

//! Actor pages upload in row bands within a per-frame byte budget and bind only once complete.
use super::*;
use std::borrow::Cow;
use wgpu::Origin3d;

/// Bytes of page pixels written per frame; demanded pages spend it before prewarmed ones.
pub(super) const UPLOAD_BYTES_PER_FRAME: usize = 8 * 1024 * 1024;

/// A created page whose fitted pixels are still being written; it draws nothing until complete.
pub(super) struct PendingPage {
    pub(super) source: TextureKey,
    texture: Texture,
    pixels: render_model::PagePixels,
    size: Extent3d,
    /// Rows written so far, counted across layers in layer-major order.
    written_rows: u32,
    cursor: PartCursor,
    pub(super) multitexture: bool,
    reduce: bool,
    raw_views: ArtworkRawViews,
}

/// Creates a page's texture without writing it, halving fresh pages that cannot allocate.
pub(super) fn start_page(
    device: &RenderDevice,
    page: &render_model::ActorTexturePage,
    source: TextureKey,
    reduce: bool,
    raw_views: ArtworkRawViews,
) -> Option<PendingPage> {
    let mut fitted = page
        .fit_within(device.limits().max_texture_dimension_2d)
        .into_owned();
    loop {
        let size = Extent3d {
            width: u32::from(fitted.width),
            height: u32::from(fitted.height),
            depth_or_array_layers: fitted.layers,
        };
        let texture = gpu_allocation::texture(
            device,
            &TextureDescriptor {
                label: Some("immutable actor page"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8UnormSrgb,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                texture_binding_view_dimension: None,
                view_formats: raw_views.view_formats(),
            },
        );
        if let Some(texture) = texture {
            return Some(PendingPage {
                source,
                texture,
                pixels: fitted.shared_pixels(),
                size,
                written_rows: 0,
                cursor: PartCursor::default(),
                multitexture: page.multitexture,
                reduce,
                raw_views,
            });
        }
        let side = u32::from(fitted.width.max(fitted.height));
        if !reduce || side <= 1 {
            return None;
        }
        fitted = fitted.fit_within((side / 2).max(1)).into_owned();
    }
}

/// How far one frame's writes took a pending page.
pub(super) enum Progress {
    Done(GpuArtworkPage),
    Pending(PendingPage),
    /// A write or the view ran out of memory; the texture is released.
    Failed,
}

/// Uploads visit each shared allocation once, even when the frame budget splits a layer.
#[derive(Default)]
struct PartCursor {
    index: usize,
    start: usize,
}

impl PartCursor {
    /// Borrow contiguous bands and batch adjacent single-layer allocations into one write.
    fn band<'a>(
        &mut self,
        pixels: &'a render_model::PagePixels,
        start: usize,
        stride: usize,
        layers: usize,
    ) -> Cow<'a, [u8]> {
        let parts = pixels.parts();
        while let Some(part) = parts.get(self.index) {
            let offset = start - self.start;
            if offset == 0 && part.len() == stride && layers > 1 {
                let rest = &parts[self.index..];
                let count = rest
                    .iter()
                    .take(layers)
                    .take_while(|p| p.len() == stride)
                    .count();
                if count > 1 {
                    self.index += count;
                    self.start += count * stride;
                    return Cow::Owned(rest[..count].concat());
                }
            }
            if offset < part.len() {
                let count = ((part.len() - offset) / stride).min(layers);
                if count == 0 {
                    break;
                }
                return Cow::Borrowed(&part[offset..offset + count * stride]);
            }
            self.start += part.len();
            self.index += 1;
        }
        pixels.range(start, stride)
    }
}

/// Writes whole rows while `budget` lasts, publishing the page once every row is written.
pub(super) fn continue_page(
    device: &RenderDevice,
    queue: &RenderQueue,
    mut pending: PendingPage,
    budget: &mut usize,
) -> Progress {
    let Extent3d {
        width,
        height,
        depth_or_array_layers: layers,
    } = pending.size;
    let row_bytes = width as usize * 4;
    while pending.written_rows < height * layers && *budget >= row_bytes {
        let (layer, y) = (pending.written_rows / height, pending.written_rows % height);
        let rows = ((*budget / row_bytes).min((height - y) as usize)) as u32;
        // Partial rows never cross a layer boundary.
        let band_layers = if y == 0 && rows == height {
            (*budget / (height as usize * row_bytes)).min((layers - layer) as usize) as u32
        } else {
            1
        };
        let start = pending.written_rows as usize * row_bytes;
        let stride = rows as usize * row_bytes;
        let band = pending
            .cursor
            .band(&pending.pixels, start, stride, band_layers as usize);
        let bytes = band.len();
        let band_layers = (bytes / stride) as u32;
        *budget -= bytes;
        let written = gpu_allocation::checked(device, "actor page upload", bytes as u64, || {
            queue.profiled_write_texture(
                TexelCopyTextureInfo {
                    texture: &pending.texture,
                    mip_level: 0,
                    origin: Origin3d { x: 0, y, z: layer },
                    aspect: default(),
                },
                &band,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(rows),
                },
                Extent3d {
                    width,
                    height: rows,
                    depth_or_array_layers: band_layers,
                },
            );
        });
        drop(band);
        if written.is_none() {
            return retry_smaller(device, pending);
        }
        pending.written_rows += rows * band_layers;
    }
    if pending.written_rows < height * layers {
        return Progress::Pending(pending);
    }
    #[cfg(test)]
    super::work_tests::record_upload(pending.pixels.len());
    let Some(view) = gpu_allocation::checked(device, "actor page view", 0, || {
        pending.texture.create_view(&TextureViewDescriptor {
            dimension: Some(TextureViewDimension::D2Array),
            ..default()
        })
    }) else {
        return retry_smaller(device, pending);
    };
    Progress::Done(GpuArtworkPage {
        playback: Default::default(),
        source: pending.source,
        _texture: pending.texture,
        view,
        bind_group: None,
        multitexture: pending.multitexture,
        raw_views: pending.raw_views,
    })
}

/// Retries fresh pages at lower resolution after staging or view allocation fails.
fn retry_smaller(device: &RenderDevice, pending: PendingPage) -> Progress {
    let side = pending.size.width.max(pending.size.height);
    if !pending.reduce || side <= 1 {
        return Progress::Failed;
    }
    let page = render_model::ActorTexturePage {
        width: pending.size.width as u16,
        height: pending.size.height as u16,
        layers: pending.size.depth_or_array_layers,
        rgba8: pending.pixels,
        multitexture: pending.multitexture,
    };
    drop(pending.texture);
    let page = page.fit_within(side / 2);
    start_page(device, &page, pending.source, true, pending.raw_views)
        .map_or(Progress::Failed, Progress::Pending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_borrow_whole_layers_and_partial_rows_up_to_the_part_boundary() {
        let shared =
            render_model::PagePixels::from_layers([&Arc::from([1; 8]), &Arc::from([2; 4])]);
        let mut cursor = PartCursor::default();
        let first = cursor.band(&shared, 0, 4, 3);
        assert!(matches!(first, Cow::Borrowed(_)));
        assert_eq!(&*first, &[1; 8]);
        assert_eq!(&*cursor.band(&shared, 4, 4, 2), &[1; 4]);
        assert_eq!(&*cursor.band(&shared, 10, 2, 1), &[2; 2]);
        let split = render_model::PagePixels::from_layers([&Arc::from([1; 2]), &Arc::from([2; 6])]);
        assert_eq!(&*PartCursor::default().band(&split, 0, 4, 2), &[1, 1, 2, 2]);
    }
}

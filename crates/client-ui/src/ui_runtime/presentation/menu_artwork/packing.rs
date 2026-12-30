use std::{collections::HashMap, sync::Arc};

use {
    super::{Artwork, ArtworkSet, DecodeCache, Packed, Source, decode_bytes, sources},
    ui::IconRef,
    ui_engine::{
        pages::{ART_PAGE_GUTTER as GUTTER, WHOLE_ART_PAGE},
        textures::{MOD_MENU_TITLE_KEY, TITLE_KEY},
    },
};

const _: () = assert!(GUTTER > 0);

fn title() -> Option<&'static Artwork> {
    static TITLE: std::sync::OnceLock<Option<Artwork>> = std::sync::OnceLock::new();
    TITLE
        .get_or_init(|| {
            decode_bytes(launcher::branding::TITLE, WHOLE_ART_PAGE).map(
                |(pixels, width, height)| Artwork {
                    width,
                    height,
                    pixels,
                },
            )
        })
        .as_ref()
}

/// Shelf-packs ordinary art; full-width sources retain a dedicated page without edge gutters.
/// Art that no longer fits is left out, and smaller art after it still fills the open shelf.
pub(super) fn pack(set: &ArtworkSet, cache: &DecodeCache, id: u64, complete: bool) -> Packed {
    let side = render_model::UI_ART_PAGE_SIDE;
    let rest: Vec<(String, &Artwork, bool)> = sources(set)
        .iter()
        .filter_map(|source| {
            let key = source.key();
            let art = cache.get(&key)?;
            Some((key.0, art, matches!(source, Source::Item(_, false))))
        })
        .collect();
    let decoded: Vec<(String, &Artwork, bool)> = title()
        .map(|art| (TITLE_KEY.to_owned(), art, false))
        .into_iter()
        .chain(
            set.logo
                .as_ref()
                .map(|logo| (MOD_MENU_TITLE_KEY.to_owned(), logo.as_ref(), false)),
        )
        .chain(
            set.layers
                .iter()
                .map(|layer| (layer.key.clone(), &layer.art, true)),
        )
        .chain(rest)
        .collect();
    let mut buffers: Vec<PageLayout> = Vec::new();
    let mut refs = HashMap::with_capacity(decoded.len());
    let mut cursor = (None, GUTTER, GUTTER, 0u32);
    let mut omitted = Vec::new();
    for (index, (path, art, clamp_edges)) in decoded.iter().enumerate() {
        if art.width == 0
            || art.height == 0
            || art.width > side
            || art.height > side
            || art.pixels.len() != art.width as usize * art.height as usize * 4
        {
            continue;
        }
        if art.width + 2 * GUTTER > side || art.height + 2 * GUTTER > side {
            let dedicated = buffers.len();
            if dedicated >= render_model::MAX_UI_ART_PAGES {
                omitted.push(index);
                continue;
            }
            buffers.push(PageLayout::default());
            buffers[dedicated].place(side, [0, 0], art, *clamp_edges);
            refs.insert(path.clone(), icon(dedicated, [0, 0], art));
            continue;
        }
        // Committed only once the art is placed, so a misfit keeps the open shelf.
        let (mut page, mut x, mut y, mut shelf) = cursor;
        if x + art.width + GUTTER > side {
            x = GUTTER;
            y += shelf + GUTTER;
            shelf = 0;
        }
        if y + art.height + GUTTER > side {
            page = None;
            (x, y, shelf) = (GUTTER, GUTTER, 0);
        }
        let target_page = match page {
            Some(page) => page,
            None => {
                let next = buffers.len();
                if next >= render_model::MAX_UI_ART_PAGES {
                    omitted.push(index);
                    continue;
                }
                buffers.push(PageLayout::default());
                next
            }
        };
        buffers[target_page].place(side, [x, y], art, *clamp_edges);
        refs.insert(path.clone(), icon(target_page, [x, y], art));
        cursor = (
            Some(target_page),
            x + art.width + GUTTER,
            y,
            shelf.max(art.height),
        );
    }
    // Partial packs are transient; report only a request's final omissions.
    if complete
        && tracing::enabled!(target: "server_form", tracing::Level::DEBUG)
        && !omitted.is_empty()
    {
        let omitted: Vec<_> = omitted
            .iter()
            .map(|index| &decoded[*index])
            .map(|(path, art, _)| (path.as_str(), [art.width, art.height]))
            .collect();
        tracing::debug!(
            target: "server_form",
            dropped = omitted.len(),
            ?omitted,
            "art pages full; artwork that did not fit left out"
        );
    }
    let pages = buffers
        .into_iter()
        .map(|layout| layout.finish(side))
        .collect();
    Packed {
        id,
        #[cfg(any(test, feature = "test-support"))]
        complete,
        pages,
        refs,
    }
}

/// Records placements so partial packs allocate each shared pixel buffer just once.
#[derive(Default)]
struct PageLayout<'a> {
    rows: u32,
    images: Vec<([u32; 2], &'a Artwork, bool)>,
}

impl<'a> PageLayout<'a> {
    /// Retains the power-of-two height of the tallest placement, including its gutter.
    fn place(&mut self, side: u32, origin: [u32; 2], art: &'a Artwork, clamp_edges: bool) {
        let rows = (origin[1] + art.height + GUTTER)
            .next_power_of_two()
            .min(side);
        self.rows = self.rows.max(rows);
        self.images.push((origin, art, clamp_edges));
    }

    /// Writes in placement order so shared gutters keep their original contents.
    fn finish(self, side: u32) -> render_model::UiTexturePage {
        let mut pixels: Arc<[u8]> =
            std::iter::repeat_n(0, (self.rows * side * 4) as usize).collect();
        let page = Arc::get_mut(&mut pixels).unwrap();
        for (origin, art, clamp_edges) in self.images {
            copy_image(page, side, origin, art, clamp_edges);
        }
        render_model::UiTexturePage::owned([side, self.rows], pixels)
            .expect("art pages have exact checked dimensions")
    }
}

/// Copies texels and, for model textures, extends the far edges into their point-sampling gutter.
fn copy_image(page: &mut [u8], side: u32, [x, y]: [u32; 2], art: &Artwork, clamp_edges: bool) {
    let row_bytes = art.width as usize * 4;
    for row in 0..art.height as usize {
        let target = ((y as usize + row) * side as usize + x as usize) * 4;
        page[target..target + row_bytes]
            .copy_from_slice(&art.pixels[row * row_bytes..(row + 1) * row_bytes]);
        if clamp_edges && x + art.width < side {
            page[target + row_bytes..target + row_bytes + 4]
                .copy_from_slice(&art.pixels[(row + 1) * row_bytes - 4..(row + 1) * row_bytes]);
        }
    }
    if clamp_edges && y + art.height < side {
        let last_row = (art.height as usize - 1) * row_bytes;
        let target = (((y + art.height) * side + x) * 4) as usize;
        page[target..target + row_bytes]
            .copy_from_slice(&art.pixels[last_row..last_row + row_bytes]);
        if x + art.width < side {
            page[target + row_bytes..target + row_bytes + 4]
                .copy_from_slice(&art.pixels[last_row + row_bytes - 4..last_row + row_bytes]);
        }
    }
}

fn icon(page: usize, [x, y]: [u32; 2], art: &Artwork) -> IconRef {
    IconRef {
        color_mask: None,
        page: page as u16,
        uv: [
            x as u16,
            y as u16,
            (x + art.width) as u16,
            (y + art.height) as u16,
        ],
        glint: false,
    }
}

#[cfg(test)]
mod tests;

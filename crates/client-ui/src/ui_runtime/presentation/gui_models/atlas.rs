//! Full-source texels for GUI geometry, without thumbnail projection or reduction.

use std::{collections::BTreeMap, sync::Arc};

use render_model::{UiPageCanvas, UiTexturePage};
use sha2::{Digest, Sha256};

use {super::super::UiPresentationError, ui::IconRef};

const SIDE: usize = render_model::UI_MODEL_ATLAS_SIDE as usize;
const GUTTER: usize = 1;
const MIP_ALIGNMENT: usize = 1 << (assets::texture::VANILLA_TERRAIN_MIP_COUNT - 1);

/// Aligns terrain sources so every retained mip averages only texels within its source tile.
fn padding(size: [usize; 2], cursor: [usize; 2]) -> ([usize; 2], [usize; 2]) {
    let lead = [0, 1].map(|axis| {
        if size[axis] == SIDE {
            0
        } else if size[axis] + MIP_ALIGNMENT + GUTTER <= SIDE {
            (cursor[axis] + GUTTER).next_multiple_of(MIP_ALIGNMENT) - cursor[axis]
        } else {
            GUTTER
        }
    });
    let padded = [0, 1].map(|axis| (lead[axis] + size[axis] + GUTTER).min(SIDE));
    (lead, padded)
}

pub(super) type TextureKey = ([u16; 2], [u8; 32]);

pub(super) fn key(size: [u16; 2], pixels: &[u8]) -> TextureKey {
    (size, Sha256::digest(pixels).into())
}

/// Bounded shelf atlas. Identical sources share texels, never projected thumbnail pixels.
pub(super) struct Atlas {
    first: u16,
    limit: usize,
    pages: Vec<UiPageCanvas>,
    cursor: [usize; 2],
    row: usize,
    refs: BTreeMap<TextureKey, IconRef>,
}

impl Atlas {
    pub(super) fn new(first: u16, limit: usize) -> Self {
        Self {
            first,
            limit,
            pages: Vec::new(),
            cursor: [0; 2],
            row: 0,
            refs: BTreeMap::new(),
        }
    }

    /// Finds an existing source without allocating more atlas space.
    pub(super) fn get(&self, size: [u16; 2], pixels: &[u8]) -> Option<IconRef> {
        self.refs.get(&key(size, pixels)).copied()
    }

    /// Places full-resolution texels. Each side keeps a one-texel edge gutter where the page has
    /// room; a side as long as the page fills it, its page border clamping instead.
    pub(super) fn insert(
        &mut self,
        size: [u16; 2],
        pixels: &[u8],
    ) -> Result<IconRef, UiPresentationError> {
        let [width, height] = size.map(usize::from);
        if width == 0
            || height == 0
            || width > SIDE
            || height > SIDE
            || pixels.len() != width * height * 4
        {
            return Err(UiPresentationError::InvalidFontTexture);
        }
        let key = key(size, pixels);
        if let Some(icon) = self.refs.get(&key) {
            return Ok(*icon);
        }
        let (mut lead, mut padded) = padding([width, height], self.cursor);
        if self.cursor[0] + padded[0] > SIDE {
            self.cursor = [0, self.cursor[1] + self.row];
            self.row = 0;
            (lead, padded) = padding([width, height], self.cursor);
        }
        if self.pages.is_empty() || self.cursor[1] + padded[1] > SIDE {
            if self.pages.len() == self.limit {
                return Err(UiPresentationError::InvalidFontTexture);
            }
            let page = UiPageCanvas::new([SIDE as u32; 2])
                .map_err(|_| UiPresentationError::InvalidFontTexture)?;
            self.pages.push(page);
            self.cursor = [0; 2];
            self.row = 0;
            (lead, padded) = padding([width, height], self.cursor);
        }
        let image = self
            .pages
            .last_mut()
            .ok_or(UiPresentationError::InvalidFontTexture)?;
        let origin = self.cursor.map(|side| side as u32);
        image.draw_rows(origin, padded.map(|side| side as u32), |y, row| {
            let sy = y.saturating_sub(lead[1]).min(height - 1);
            for (x, texel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let sx = x.saturating_sub(lead[0]).min(width - 1);
                let source = (sy * width + sx) * 4;
                texel.copy_from_slice(&pixels[source..source + 4]);
            }
        });
        let [left, top] = [0, 1].map(|axis| self.cursor[axis] + lead[axis]);
        let icon = IconRef {
            color_mask: None,
            page: self
                .first
                .checked_add((self.pages.len() - 1) as u16)
                .ok_or(UiPresentationError::InvalidFontTexture)?,
            uv: [
                left as u16,
                top as u16,
                (left + width) as u16,
                (top + height) as u16,
            ],
            glint: false,
        };
        self.cursor[0] += padded[0];
        self.row = self.row.max(padded[1]);
        self.refs.insert(key, icon);
        Ok(icon)
    }

    /// Places full-resolution texels or box-filters by powers of two when size or budget requires it.
    /// Returns the stored region and size; returns None if even one texel cannot fit.
    pub(super) fn insert_fitted(
        &mut self,
        size: [u16; 2],
        pixels: &[u8],
        shrink: bool,
    ) -> Option<(IconRef, [u16; 2])> {
        let mut limit = SIDE as u32;
        loop {
            let fitted = render_model::fit_rgba_within(size[0], size[1], pixels, limit);
            let (size, pixels) = fitted
                .as_ref()
                .map_or((size, pixels), |(size, pixels)| (*size, pixels.as_slice()));
            if let Some(icon) = self.try_insert([(size, pixels)], |icons| icons.first().copied()) {
                return Some((icon, size));
            }
            let longest = u32::from(size[0].max(size[1]));
            if !shrink || longest <= 1 {
                return None;
            }
            limit = longest / 2;
        }
    }

    /// Places one source, or returns None with the atlas unchanged when it is full, so the
    /// caller can keep its fallback artwork.
    pub(super) fn insert_or_fallback(&mut self, size: [u16; 2], pixels: &[u8]) -> Option<IconRef> {
        self.try_insert([(size, pixels)], |icons| icons.first().copied())
    }

    /// Inserts optional mesh textures, restoring atlas capacity when insertion or mesh building fails.
    pub(super) fn try_insert<'a, T>(
        &mut self,
        sources: impl IntoIterator<Item = ([u16; 2], &'a [u8])>,
        build: impl FnOnce(&[IconRef]) -> Option<T>,
    ) -> Option<T> {
        let (cursor, row, pages) = (self.cursor, self.row, self.pages.len());
        let mut added = Vec::new();
        let result = (|| {
            let mut icons = Vec::new();
            for (size, pixels) in sources {
                let key = key(size, pixels);
                let known = self.refs.contains_key(&key);
                icons.push(self.insert(size, pixels).ok()?);
                if !known {
                    added.push(key);
                }
            }
            build(&icons)
        })();
        if result.is_none() {
            self.cursor = cursor;
            self.row = row;
            self.pages.truncate(pages);
            for key in added {
                self.refs.remove(&key);
            }
        }
        result
    }

    /// Returns the pages already occupied by required model textures.
    pub(super) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Shares the immutable pages, renewing only those that gained source or thumbnail texels.
    pub(super) fn pages(&mut self) -> Vec<UiTexturePage> {
        self.pages.iter_mut().map(UiPageCanvas::publish).collect()
    }

    pub(super) fn finish(
        self,
    ) -> Result<(Vec<UiTexturePage>, BTreeMap<TextureKey, IconRef>), UiPresentationError> {
        let pages = self
            .pages
            .into_iter()
            .map(|page| {
                UiTexturePage::owned([SIDE as u32; 2], Arc::from(page.into_pixels()))
                    .and_then(UiTexturePage::with_terrain_mips)
                    .map_err(|_| UiPresentationError::InvalidFontTexture)
            })
            .collect::<Result<_, _>>()?;
        Ok((pages, self.refs))
    }
}

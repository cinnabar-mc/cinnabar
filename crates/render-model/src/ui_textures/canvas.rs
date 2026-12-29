//! Pages producers redraw while the app runs, published without hashing their pixels.

use std::{ops::Range, sync::Arc};

use render_api::Stamp;

use super::{Pixels, UiTextureFormat, UiTexturePage, page_bytes};
use crate::ui::UiRenderRejectReason;

/// Leads every stamped identity, which so never equals a content digest.
const STAMPED_IDENTITY: [u8; 24] = *b"cinnabar ui canvas page\0";
const TEXEL: usize = UiTextureFormat::Rgba8.bytes_per_texel();

/// One page's retained pixels, redrawn in place, and the immutable page last published from
/// them. Unchanged pixels keep the published page and its identity, so they upload once.
#[derive(Debug)]
pub struct UiPageCanvas {
    dimensions: [u32; 2],
    pixels: Vec<u8>,
    /// Which rows hold a nonzero byte, so erasing the last one makes the page blank again.
    visible: Vec<bool>,
    published: Option<UiTexturePage>,
    /// The rows written since `published`, the only ones that can differ from it.
    written: Range<usize>,
}

impl UiPageCanvas {
    /// A transparent canvas of a supported page extent.
    pub fn new(dimensions: [u32; 2]) -> Result<Self, UiRenderRejectReason> {
        Ok(Self {
            dimensions,
            pixels: vec![0; page_bytes(dimensions)?],
            visible: vec![false; dimensions[1] as usize],
            published: None,
            written: 0..0,
        })
    }

    /// Gives up the canvas for its pixels, for a page that needs a content identity.
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    /// Makes every texel transparent.
    pub fn clear(&mut self) {
        if self.visible.contains(&true) {
            self.pixels.fill(0);
            self.visible.fill(false);
            self.written = 0..self.visible.len();
        }
    }

    /// Makes one rectangle's texels transparent.
    ///
    /// # Panics
    ///
    /// Panics when the rectangle leaves the page.
    pub fn erase(&mut self, origin: [u32; 2], size: [u32; 2]) {
        self.draw_rows(origin, size, |_, row| row.fill(0));
    }

    /// Copies `size` tightly packed RGBA8 texels to `origin`.
    ///
    /// # Panics
    ///
    /// Panics when the rectangle leaves the page or `texels` holds fewer than it covers.
    pub fn blit(&mut self, origin: [u32; 2], size: [u32; 2], texels: &[u8]) {
        let row_bytes = size[0] as usize * TEXEL;
        self.draw_rows(origin, size, |row, target| {
            target.copy_from_slice(&texels[row * row_bytes..(row + 1) * row_bytes]);
        });
    }

    /// Hands `draw` each row of the rectangle in turn to write its RGBA8 texels.
    ///
    /// # Panics
    ///
    /// Panics when the rectangle leaves the page.
    pub fn draw_rows(
        &mut self,
        [left, top]: [u32; 2],
        [width, height]: [u32; 2],
        mut draw: impl FnMut(usize, &mut [u8]),
    ) {
        assert!(
            left + width <= self.dimensions[0] && top + height <= self.dimensions[1],
            "a blit must stay on its page"
        );
        let columns = left as usize * TEXEL..(left + width) as usize * TEXEL;
        let rows = top as usize..(top + height) as usize;
        let stride = self.stride();
        for (row, y) in rows.clone().enumerate() {
            let line = &mut self.pixels[y * stride..(y + 1) * stride];
            draw(row, &mut line[columns.clone()]);
            // Only a row whose visible texels may all have been erased is read whole.
            self.visible[y] = visible(&line[columns.clone()]) || (self.visible[y] && visible(line));
        }
        self.written = if self.written.is_empty() {
            rows
        } else {
            self.written.start.min(rows.start)..self.written.end.max(rows.end)
        };
    }

    /// The immutable page holding these pixels: the last one published while they are unchanged,
    /// else a new one under an identity no other page in this process has.
    pub fn publish(&mut self) -> UiTexturePage {
        let written = std::mem::take(&mut self.written);
        let written = written.start * self.stride()..written.end * self.stride();
        if let Some(page) = &self.published
            && page.pixels()[written.clone()] == self.pixels[written]
        {
            return page.clone();
        }
        let page = UiTexturePage {
            dimensions: self.dimensions,
            identity: stamped_identity(Stamp::fresh()),
            format: UiTextureFormat::Rgba8,
            pixels: Pixels::Owned(Arc::from(self.pixels.as_slice())),
            blank: !self.visible.contains(&true),
            repeat_content: None,
            mips: Arc::from([]),
        };
        self.published = Some(page.clone());
        page
    }

    fn stride(&self) -> usize {
        self.dimensions[0] as usize * TEXEL
    }
}

/// Whether any byte of `texels` is nonzero.
fn visible(texels: &[u8]) -> bool {
    texels.iter().any(|&byte| byte != 0)
}

fn stamped_identity(stamp: Stamp) -> [u8; 32] {
    let mut identity = [0; 32];
    let (tag, value) = identity.split_at_mut(STAMPED_IDENTITY.len());
    tag.copy_from_slice(&STAMPED_IDENTITY);
    value.copy_from_slice(&stamp.get().to_le_bytes());
    identity
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> UiPageCanvas {
        UiPageCanvas::new([4, 4]).unwrap()
    }

    /// A redraw of the same pixels must not upload again, and changed ones always must.
    #[test]
    fn a_page_keeps_its_identity_until_its_pixels_change() {
        let mut canvas = canvas();
        canvas.blit([1, 1], [2, 1], &[7; 8]);
        let first = canvas.publish();
        assert_eq!(canvas.publish().identity(), first.identity());
        canvas.blit([1, 1], [2, 1], &[7; 8]);
        assert_eq!(canvas.publish().identity(), first.identity());
        canvas.clear();
        canvas.blit([1, 1], [2, 1], &[7; 8]);
        assert_eq!(canvas.publish().identity(), first.identity());
        canvas.blit([1, 1], [1, 1], &[8; 4]);
        let second = canvas.publish();
        assert_ne!(second.identity(), first.identity());
        canvas.blit([1, 1], [1, 1], &[7; 4]);
        assert_ne!(canvas.publish().identity(), second.identity());
        assert_eq!(first.pixels()[20..28], [7; 8], "published pixels stay");
    }

    /// A redraw that ends on the published texels must not upload the page again.
    #[test]
    fn a_redraw_that_restores_the_pixels_keeps_the_page() {
        let mut canvas = canvas();
        canvas.blit([1, 1], [2, 2], &[7; 16]);
        let page = canvas.publish();
        canvas.draw_rows([0, 0], [1, 1], |_, _| {});
        assert_eq!(canvas.publish().identity(), page.identity());
        canvas.blit([0, 3], [1, 1], &[9; 4]);
        canvas.blit([1, 1], [1, 1], &[8; 4]);
        canvas.blit([0, 3], [1, 1], &[0; 4]);
        canvas.blit([1, 1], [1, 1], &[7; 4]);
        assert_eq!(canvas.publish().identity(), page.identity());
        canvas.blit([0, 3], [1, 1], &[9; 4]);
        assert_ne!(canvas.publish().identity(), page.identity());
    }

    /// Two canvases never share an identity, whatever they hold, nor a content digest's.
    #[test]
    fn equal_canvases_have_their_own_identities() {
        let (mut left, mut right) = (canvas(), canvas());
        let (left, right) = (left.publish(), right.publish());
        assert_eq!(left.pixels(), right.pixels());
        assert_ne!(left.identity(), right.identity());
        let hashed = UiTexturePage::owned([4, 4], vec![0; 64].into()).unwrap();
        assert_ne!(left.identity(), hashed.identity());
    }

    /// Blank pages share a GPU layer, so transparent blits keep a page blank.
    #[test]
    fn a_page_is_blank_until_a_visible_texel_lands() {
        let mut canvas = canvas();
        assert!(canvas.publish().is_blank());
        canvas.blit([0, 0], [4, 1], &[0; 16]);
        assert!(canvas.publish().is_blank());
        canvas.blit([3, 3], [1, 1], &[0, 0, 0, 1]);
        assert!(!canvas.publish().is_blank());
        canvas.clear();
        let cleared = canvas.publish();
        assert!(cleared.is_blank());
        assert!(cleared.pixels().iter().all(|&byte| byte == 0));
    }

    /// Erasing a page's last visible texel returns it to the shared blank layer, and no sooner.
    #[test]
    fn a_page_is_blank_again_once_its_last_texel_is_erased() {
        let mut canvas = canvas();
        for origin in [[0, 1], [3, 1], [2, 2]] {
            canvas.blit(origin, [1, 1], &[5; 4]);
        }
        canvas.publish();
        // A neighbour in the same row, then one in another row, keep the page visible.
        for (origin, blank) in [([0, 1], false), ([3, 1], false), ([2, 2], true)] {
            canvas.blit(origin, [1, 1], &[0; 4]);
            assert_eq!(canvas.publish().is_blank(), blank, "{origin:?}");
        }
    }

    #[test]
    #[should_panic(expected = "stay on its page")]
    fn a_blit_past_the_right_edge_never_wraps() {
        canvas().blit([3, 0], [2, 1], &[1; 8]);
    }
}

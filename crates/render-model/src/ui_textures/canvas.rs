//! Pages producers redraw while the app runs, published without hashing their pixels.

use std::sync::Arc;

use render_api::Stamp;

use super::{Pixels, UiTextureFormat, UiTexturePage, page_bytes};
use crate::ui::UiRenderRejectReason;

/// Leads every stamped identity, which so never equals a content digest.
const STAMPED_IDENTITY: [u8; 24] = *b"cinnabar ui canvas page\0";

/// One page's retained pixels, redrawn in place, and the immutable page last published from
/// them. Unchanged pixels keep the published page and its identity, so they upload once.
#[derive(Debug)]
pub struct UiPageCanvas {
    dimensions: [u32; 2],
    pixels: Vec<u8>,
    blank: bool, // no blit since the last clear wrote a nonzero byte
    published: Option<UiTexturePage>,
    redraw: Redraw,
}

/// What happened to a canvas since it last published.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Redraw {
    None,
    Drawn,
    /// Cleared first, so the redraw may have restored the published pixels.
    Cleared,
}

impl UiPageCanvas {
    /// A transparent canvas of a supported page extent.
    pub fn new(dimensions: [u32; 2]) -> Result<Self, UiRenderRejectReason> {
        Ok(Self {
            dimensions,
            pixels: vec![0; page_bytes(dimensions)?],
            blank: true,
            published: None,
            redraw: Redraw::None,
        })
    }

    /// Gives up the canvas for its pixels, for a page that needs a content identity.
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    /// Makes every texel transparent.
    pub fn clear(&mut self) {
        if !self.blank {
            self.pixels.fill(0);
            self.blank = true;
            self.redraw = Redraw::Cleared;
        }
    }

    /// Copies `size` tightly packed RGBA8 texels to `origin`.
    ///
    /// # Panics
    ///
    /// Panics when the rectangle leaves the page or `texels` holds fewer than it covers.
    pub fn blit(&mut self, origin: [u32; 2], size: [u32; 2], texels: &[u8]) {
        let row_bytes = size[0] as usize * UiTextureFormat::Rgba8.bytes_per_texel();
        let unchanged = (0..size[1] as usize).all(|row| {
            self.pixels[self.row(origin, size, row)]
                == texels[row * row_bytes..(row + 1) * row_bytes]
        });
        if !unchanged {
            self.draw_rows(origin, size, |row, target| {
                target.copy_from_slice(&texels[row * row_bytes..(row + 1) * row_bytes]);
            });
        }
    }

    /// Hands `draw` each row of the rectangle in turn to write its RGBA8 texels.
    ///
    /// # Panics
    ///
    /// Panics when the rectangle leaves the page.
    pub fn draw_rows(
        &mut self,
        origin: [u32; 2],
        size: [u32; 2],
        mut draw: impl FnMut(usize, &mut [u8]),
    ) {
        for row in 0..size[1] as usize {
            let range = self.row(origin, size, row);
            let target = &mut self.pixels[range];
            draw(row, target);
            self.blank = self.blank && target.iter().all(|&byte| byte == 0);
        }
        if self.redraw == Redraw::None {
            self.redraw = Redraw::Drawn;
        }
    }

    /// Where a rectangle's `row` sits in `pixels`.
    fn row(
        &self,
        [left, top]: [u32; 2],
        [width, height]: [u32; 2],
        row: usize,
    ) -> std::ops::Range<usize> {
        assert!(
            left + width <= self.dimensions[0] && top + height <= self.dimensions[1],
            "a blit must stay on its page"
        );
        let texel = UiTextureFormat::Rgba8.bytes_per_texel();
        let start = ((top as usize + row) * self.dimensions[0] as usize + left as usize) * texel;
        start..start + width as usize * texel
    }

    /// The immutable page holding these pixels: the last one published while they are unchanged,
    /// else a new one under an identity no other page in this process has.
    pub fn publish(&mut self) -> UiTexturePage {
        let redraw = std::mem::replace(&mut self.redraw, Redraw::None);
        if let Some(page) = &self.published
            && match redraw {
                Redraw::None => true,
                Redraw::Drawn => false,
                Redraw::Cleared => page.pixels() == self.pixels,
            }
        {
            return page.clone();
        }
        let page = UiTexturePage {
            dimensions: self.dimensions,
            identity: stamped_identity(Stamp::fresh()),
            format: UiTextureFormat::Rgba8,
            pixels: Pixels::Owned(Arc::from(self.pixels.as_slice())),
            blank: self.blank,
            repeat_content: None,
            mips: Arc::from([]),
        };
        self.published = Some(page.clone());
        page
    }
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

    #[test]
    #[should_panic(expected = "stay on its page")]
    fn a_blit_past_the_right_edge_never_wraps() {
        canvas().blit([3, 0], [2, 1], &[1; 8]);
    }
}

//! The reserved dynamic pages: shelf packing and what is resident on them.

use std::collections::BTreeMap;

use render_model::UiTexturePage;

use super::{GUTTER, PAGE_SIDE, ServerTexture};

/// One reserved page: its pixels, shelf cursor, residents, and last use.
pub(super) struct Page {
    pub(super) pixels: Vec<u8>,
    pub(super) cursor: [u32; 3],
    pub(super) keys: Vec<String>,
    pub(super) used: u64,
    pub(super) image: UiTexturePage,
}

impl Page {
    pub(super) fn blank() -> Option<Self> {
        let pixels = vec![0; (PAGE_SIDE * PAGE_SIDE * 4) as usize];
        let image = UiTexturePage::owned([PAGE_SIDE; 2], pixels.clone().into()).ok()?;
        Some(Self {
            pixels,
            cursor: [0; 3],
            keys: Vec::new(),
            used: 0,
            image,
        })
    }

    /// A shelf slot for `size`, advancing the cursor, or `None` when full.
    pub(super) fn allocate(&mut self, size: [u32; 2]) -> Option<[u32; 2]> {
        let [mut x, mut y, mut shelf] = self.cursor;
        if x + size[0] > PAGE_SIDE {
            (x, y, shelf) = (0, y + shelf + GUTTER, 0);
        }
        if y + size[1] > PAGE_SIDE {
            return None;
        }
        self.cursor = [x + size[0] + GUTTER, y, shelf.max(size[1])];
        Some([x, y])
    }
}

/// Where resident textures sit in the reserved pages, and when each was last drawn.
#[derive(Default)]
pub(super) struct Residency {
    pub(super) resident: BTreeMap<String, ServerTexture>,
    pub(super) pages: Vec<Page>,
    pub(super) images: Vec<UiTexturePage>,
    pub(super) max_pages: usize,
    /// Counts requests; a page or slot is stamped with the last one that drew it.
    pub(super) clock: u64,
    /// The first requests of the previous and current frames, once a host marks frames.
    pub(super) frame_starts: Option<[u64; 2]>,
}

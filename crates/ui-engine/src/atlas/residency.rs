//! The reserved dynamic pages: shelf packing and what is resident on them.

use std::collections::BTreeMap;

use render_model::{UiPageCanvas, UiTexturePage};

use super::{GUTTER, PAGE_SIDE, ServerTexture};

/// One reserved page: its canvas, shelf cursor, residents, and last use.
pub(super) struct Page {
    pub(super) canvas: UiPageCanvas,
    pub(super) cursor: [u32; 3],
    pub(super) keys: Vec<String>,
    pub(super) used: u64,
    pub(super) image: UiTexturePage,
    /// Whether the page holds surface portraits and nothing else: an authored UV may read past
    /// its own image, so other images never share a page with a player's face.
    pub(super) heads: bool,
    /// Blank rects departed portraits left for later ones of the same size.
    free: Vec<[u16; 4]>,
}

impl Page {
    pub(super) fn blank() -> Option<Self> {
        let mut canvas = UiPageCanvas::new([PAGE_SIDE; 2]).ok()?;
        let image = canvas.publish();
        Some(Self {
            canvas,
            cursor: [0; 3],
            keys: Vec::new(),
            used: 0,
            image,
            heads: false,
            free: Vec::new(),
        })
    }

    /// Empties the page for `heads` or for other images.
    pub(super) fn clear(&mut self, heads: bool) {
        self.keys.clear();
        self.canvas.clear();
        self.cursor = [0; 3];
        self.used = 0;
        self.heads = heads;
        self.free.clear();
    }

    /// Erases a departed portrait and offers its place to the next one.
    pub(super) fn release(&mut self, key: &str, rect: [u16; 4]) {
        let [x, y, width, height] = rect.map(u32::from);
        self.canvas.erase([x, y], [width, height]);
        self.keys.retain(|held| held != key);
        self.free.push(rect);
    }

    /// A released rect or a shelf slot for `size`, advancing the cursor, or `None` when full.
    pub(super) fn allocate(&mut self, size: [u32; 2]) -> Option<[u32; 2]> {
        if let Some(index) = self
            .free
            .iter()
            .position(|[_, _, width, height]| [*width, *height].map(u32::from) == size)
        {
            let [x, y, ..] = self.free.swap_remove(index);
            return Some([x, y].map(u32::from));
        }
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
    pub(super) heads: HeadPages,
}

/// How surface portraits give way to other images when both want the last pages. Nothing painted
/// this frame can move, so they leave at the next frame's start and stay out until it ends.
#[derive(Default)]
pub(super) struct HeadPages {
    /// Another image found no page this frame while portraits held one.
    pub(super) starving: bool,
    /// Portraits take no page this frame.
    held: bool,
    /// A portrait found no page this frame.
    wanted: bool,
}

impl Residency {
    /// Room for `size`: an existing page of its kind, a new page, or the least recently drawn
    /// page not drawn since `protected`, cleared. Portraits share pages only with each other.
    pub(super) fn slot(
        &mut self,
        size: [u32; 2],
        heads: bool,
        protected: u64,
    ) -> Option<(usize, [u32; 2])> {
        if heads && self.heads.held {
            self.heads.wanted = true;
            return None;
        }
        for (index, page) in self.pages.iter_mut().enumerate() {
            if page.heads == heads
                && let Some(origin) = page.allocate(size)
            {
                return Some((index, origin));
            }
        }
        if self.pages.len() < self.max_pages {
            self.pages.push(Page::blank()?);
            let index = self.pages.len() - 1;
            self.pages[index].heads = heads;
            return Some((index, self.pages[index].allocate(size)?));
        }
        let idle = self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, page)| page.used < protected)
            .min_by_key(|(_, page)| page.used)
            .map(|(index, _)| index);
        let Some(index) = idle else {
            if heads {
                self.heads.wanted = true;
            } else {
                self.heads.starving |= self.pages.iter().any(|page| page.heads);
            }
            return None;
        };
        self.empty(index, heads);
        Some((index, self.pages[index].allocate(size)?))
    }

    /// Evicts everything on one page.
    fn empty(&mut self, index: usize, heads: bool) {
        let page = &mut self.pages[index];
        for key in &page.keys {
            if self
                .resident
                .get(key)
                .is_some_and(|slot| usize::from(slot.page) == index)
            {
                self.resident.remove(key);
            }
        }
        page.clear(heads);
    }

    /// Frees every portrait page when another image went without one last frame. Whether it did.
    pub(super) fn yield_heads(&mut self) -> bool {
        let held = std::mem::take(&mut self.heads).starving;
        self.heads.held = held;
        if held {
            for index in 0..self.pages.len() {
                if self.pages[index].heads {
                    self.empty(index, false);
                    // The next request may reuse only some of the yielded pages.
                    let page = &mut self.pages[index];
                    page.image = page.canvas.publish();
                    self.images[index] = page.image.clone();
                }
            }
        }
        held
    }

    /// Whether the next frame can place an image this one left out for want of a page.
    pub(super) fn heads_waiting(&self) -> bool {
        self.heads.starving
            || self.heads.wanted
                && self
                    .frame_starts
                    .is_some_and(|[_, current]| self.pages.iter().any(|page| page.used < current))
    }
}

//! Texture slots that each hold one server UI image too large, or left without room, for the
//! shared server pages.

use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::{Pixels, UiTextureFormat, UiTexturePage};

/// Slots of one size. Their page side is unique, so each group is its own texture bucket and
/// opening one moves no other page.
#[derive(Clone, Copy, Debug)]
pub struct UiServerImageGroup {
    /// The largest image side a slot holds.
    pub image_side: u32,
    /// The slot's texture side, leaving at least one texel to repeat the image's far edges in.
    pub page_side: u32,
    first: usize,
    count: usize,
}

impl UiServerImageGroup {
    /// The group's slots, counted from the first server image slot.
    pub const fn slots(&self) -> std::ops::Range<usize> {
        self.first..self.first + self.count
    }

    const fn bytes(&self) -> usize {
        self.count
            * self.page_side as usize
            * self.page_side as usize
            * UiTextureFormat::Rgba8.bytes_per_texel()
    }
}

/// Every group, smallest images first. A group costs memory only once an image needs it.
pub const UI_SERVER_IMAGE_GROUPS: [UiServerImageGroup; 5] =
    groups([(512, 8), (512, 8), (512, 8), (512, 8), (1024, 4)]);

const fn groups<const N: usize>(sizes: [(u32, usize); N]) -> [UiServerImageGroup; N] {
    let mut groups = [UiServerImageGroup {
        image_side: 0,
        page_side: 0,
        first: 0,
        count: 0,
    }; N];
    let mut first = 0;
    let mut index = 0;
    while index < N {
        let (image_side, count) = sizes[index];
        groups[index] = UiServerImageGroup {
            image_side,
            page_side: image_side + 1 + index as u32,
            first,
            count,
        };
        first += count;
        index += 1;
    }
    groups
}

const LAST: UiServerImageGroup = UI_SERVER_IMAGE_GROUPS[UI_SERVER_IMAGE_GROUPS.len() - 1];

/// The largest image side any slot holds; larger images draw from the original-image sheets.
pub const UI_SERVER_IMAGE_SIDE: u32 = LAST.image_side;
pub const UI_SERVER_IMAGE_PAGES: usize = LAST.slots().end;
/// Texture bytes with every group open.
pub const UI_SERVER_IMAGE_BYTES: usize = {
    let mut bytes = 0;
    let mut index = 0;
    while index < UI_SERVER_IMAGE_GROUPS.len() {
        bytes += UI_SERVER_IMAGE_GROUPS[index].bytes();
        index += 1;
    }
    bytes
};

/// The group `slot` belongs to.
pub fn ui_server_image_group(slot: usize) -> Option<&'static UiServerImageGroup> {
    const GROUPS: &[UiServerImageGroup] = &UI_SERVER_IMAGE_GROUPS;
    GROUPS.iter().find(|group| group.slots().contains(&slot))
}

/// The side of an unopened slot's page, so all of them share one texel.
pub(super) const EMPTY_SIDE: u32 = 1;

/// Whether `slot` accepts a page of `dimensions`: empty, or its group's size.
pub(super) fn valid_dimensions(slot: usize, dimensions: [u32; 2]) -> bool {
    dimensions == [EMPTY_SIDE; 2]
        || ui_server_image_group(slot).is_some_and(|group| dimensions == [group.page_side; 2])
}

impl UiTexturePage {
    /// The page of a server image slot whose group has not opened.
    pub fn empty_server_image() -> Self {
        Self::transparent(EMPTY_SIDE)
    }

    /// The page of an opened server image slot that holds no image yet.
    pub fn blank_server_image(group: &UiServerImageGroup) -> Self {
        Self::transparent(group.page_side)
    }

    /// A square transparent page, identified by its size: hashing megabytes of zeros would stall
    /// the frame that opens a group.
    fn transparent(side: u32) -> Self {
        let format = UiTextureFormat::Rgba8;
        let bytes = side as usize * side as usize * format.bytes_per_texel();
        let mut identity = Sha256::new();
        identity.update(b"transparent server image");
        identity.update(side.to_le_bytes());
        Self {
            dimensions: [side; 2],
            identity: identity.finalize().into(),
            format,
            pixels: Pixels::Owned(vec![0; bytes].into()),
            blank: true,
            repeat_content: None,
            mips: Arc::from([]),
        }
    }
}

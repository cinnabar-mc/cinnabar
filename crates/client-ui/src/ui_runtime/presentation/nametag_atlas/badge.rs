//! The original gem, the contributors' sparkle sheet and the unverified gem share a pinned atlas
//! cell, independent of name churn.

use std::sync::LazyLock;

use super::*;

use ui_screens::{
    contributor_badge,
    player_list::{Badge, CINNABAR_BADGE_PNG, UNVERIFIED_BADGE_PNG},
};

/// Squares in [`GEM`]: the two still gems around the contributors' sheet.
const SQUARES: u32 = contributor_badge::FRAMES + 2;

/// The plain gem, every frame of the contributors' badge, then the unverified gem, in one row of
/// equal squares.
static GEM: LazyLock<(u32, u32, Arc<[u8]>)> = LazyLock::new(|| {
    let images = [
        CINNABAR_BADGE_PNG,
        contributor_badge::CONTRIBUTOR_BADGE_PNG,
        UNVERIFIED_BADGE_PNG,
    ]
    .map(|png| {
        image::load_from_memory(png)
            .expect("embedded Cinnabar badges are valid PNGs")
            .into_rgba8()
    });
    let width = images.iter().map(image::RgbaImage::width).sum();
    let mut row = image::RgbaImage::new(width, images[0].height());
    let mut left = 0;
    for image in &images {
        image::imageops::replace(&mut row, image, left, 0);
        left += i64::from(image.width());
    }
    (row.width(), row.height(), row.into_raw().into())
});

/// The atlas texels of `badge` in the pinned cell; a contributor's draws its `sparkle` frame.
pub(in crate::ui_runtime::presentation) fn badge_cell(
    line: AtlasLine,
    badge: Badge,
    sparkle: u32,
) -> [u32; 4] {
    let [x, y, width, height] = line.cell;
    let side = width / SQUARES;
    let index = match badge {
        Badge::Gem => 0,
        Badge::Contributor => 1 + contributor_badge::in_sheet(sparkle),
        Badge::Unverified => SQUARES - 1,
    };
    [x + index * side, y, side, height]
}

impl NametagAtlas {
    /// Reuses the pinned badge cell without decoding, allocating or publishing on cache hits.
    pub(in crate::ui_runtime::presentation) fn badge(&mut self) -> Option<AtlasLine> {
        if let Some(cell) = self.cells.first().filter(|cell| cell.text.is_none()) {
            return Some(cell.line);
        }
        let (width, height, pixels) = &*GEM;
        if *width > NAMETAG_ATLAS_SIDE || *height > NAMETAG_ATLAS_SIDE {
            return None;
        }
        let (size, inset) = padded_cell([*width, *height]);
        let mut placement = self.allocate(size[0], size[1]);
        if placement.is_none() && self.reclaim_shelf(Some(size)) {
            placement = self.allocate(size[0], size[1]);
        }
        let Some((shelf, [x, y])) = placement else {
            self.rebuild_pending |= self.frame_active;
            return None;
        };
        let line = AtlasLine {
            cell: [x + inset[0], y + inset[1], *width, *height],
            width_px: *width as f32 / FONT_DESIGN_PIXEL_TEXELS as f32,
            top_px: 0.0,
            ink_y_px: [0.0, *height as f32 / FONT_DESIGN_PIXEL_TEXELS as f32],
        };
        // Index zero survives swap-removal of text cells, so its GPU upload stays reusable.
        for index in self.lines.values_mut() {
            *index += 1;
        }
        self.cells.insert(
            0,
            AtlasCell {
                text: None,
                line,
                allocation: [x, y, size[0], size[1]],
                rgba8: padded_pixels(pixels, [*width, *height]).into(),
                shelf,
                animation: None,
            },
        );
        self.reclamation = None;
        self.published = None;
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Warm calls preserve both the immutable pixels and upload revision without allocating.
    #[test]
    fn gem_is_retained_without_per_frame_allocation_or_upload() {
        let mut atlas = NametagAtlas::default();
        let cell = atlas.badge().unwrap();
        let (published, revision) = atlas.publish();
        let (_, allocations) = test_alloc::count(|| {
            assert_eq!(atlas.badge(), Some(cell));
            let (next, next_revision) = atlas.publish();
            assert!(Arc::ptr_eq(&published, &next));
            assert_eq!(revision, next_revision);
        });
        assert_eq!(allocations, 0);
        atlas.requested.insert("active".into());
        assert!(!atlas.reclaim_shelf(Some([NAMETAG_ATLAS_SIDE, NAMETAG_ATLAS_SIDE])));
        assert_eq!(atlas.badge(), Some(cell));
    }

    /// Evicting names preserves the pinned gem's position, pixels and upload identity.
    #[test]
    fn gem_survives_text_reclamation_without_upload() {
        let mut atlas = NametagAtlas::default();
        let gem = atlas.badge().unwrap();
        let width = NAMETAG_ATLAS_SIDE - atlas.cells[0].allocation[2];
        let height = NAMETAG_ATLAS_SIDE;
        let (shelf, [x, y]) = atlas.allocate(width, height).unwrap();
        let text: Arc<str> = "unused".into();
        atlas.lines.insert(Arc::clone(&text), atlas.cells.len());
        atlas.cells.push(AtlasCell {
            text: Some(text),
            line: AtlasLine {
                cell: [x, y, width, height],
                width_px: width as f32 / FONT_DESIGN_PIXEL_TEXELS as f32,
                top_px: 0.0,
                ink_y_px: [0.0, height as f32 / FONT_DESIGN_PIXEL_TEXELS as f32],
            },
            allocation: [x, y, width, height],
            rgba8: Arc::from([255; 4]),
            shelf,
            animation: None,
        });
        let (previous, _) = atlas.publish();
        atlas.requested.insert("new name".into());
        assert!(atlas.reclaim_shelf(Some([width, height])));
        assert_eq!(atlas.badge(), Some(gem));
        let (current, _) = atlas.publish();
        assert!(
            NametagAtlasRect::updates(&current, &previous)
                .next()
                .is_none()
        );
    }
}

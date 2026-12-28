//! Item sprites packed into shared atlas layers so equipment costs few texture pages.

use assets::IconSprite;
use render_model::{EquipmentRaster, equipment::blocks::SheetAnimation};
use std::{collections::BTreeMap, sync::Arc};

pub(super) const ATLAS_SIDE: u16 = 512;

/// Where one sprite sits in the atlas: layer index and pixel rectangle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Placement {
    pub(super) layer: usize,
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) width: u16,
    pub(super) height: u16,
    extent: [u16; 2],
}

impl Placement {
    /// The sprite's `[u0, v0, u1, v1]` region of its atlas layer.
    pub(super) fn uv_rect(self) -> [f32; 4] {
        let [width, height] = self.extent.map(f32::from);
        [
            f32::from(self.x) / width,
            f32::from(self.y) / height,
            f32::from(self.x + self.width) / width,
            f32::from(self.y + self.height) / height,
        ]
    }
}

#[derive(Clone)]
pub(super) struct SpriteAtlas {
    pub(super) animations: BTreeMap<usize, Arc<SheetAnimation>>,
    pub(super) layers: Vec<EquipmentRaster>,
    /// Indexed like the icon catalog's sprites; `None` for one that could not be placed.
    pub(super) placements: Vec<Option<Placement>>,
}

struct Layer {
    side: u16,
    rgba8: Vec<u8>,
    shelf_y: u16,
    shelf_height: u16,
    cursor_x: u16,
}

impl Layer {
    /// Allocates one admitted physical atlas layer.
    fn new(side: u16) -> Self {
        Self {
            side,
            rgba8: vec![0; usize::from(side) * usize::from(side) * 4],
            shelf_y: 0,
            shelf_height: 0,
            cursor_x: 0,
        }
    }

    /// Reserves a slot on the current or next shelf, leaving state unchanged if it cannot fit.
    fn reserve(&mut self, width: u16, height: u16) -> Option<(u16, u16)> {
        let next_shelf = self.cursor_x + width > self.side;
        let (x, y, shelf_height) = if next_shelf {
            (0, self.shelf_y + self.shelf_height, 0)
        } else {
            (self.cursor_x, self.shelf_y, self.shelf_height)
        };
        if width > self.side || y + height > self.side {
            return None;
        }
        self.shelf_y = y;
        self.cursor_x = x + width;
        self.shelf_height = shelf_height.max(height);
        Some((x, y))
    }

    /// Copies a sprite only after reserving a disjoint rectangle for it.
    fn place(&mut self, layer: usize, sprite: &IconSprite) -> Option<Placement> {
        let (x, y) = self.reserve(sprite.width, sprite.height)?;
        let row_bytes = usize::from(sprite.width) * 4;
        for (row, bytes) in sprite.rgba8.chunks_exact(row_bytes).enumerate() {
            let target = ((usize::from(y) + row) * usize::from(self.side) + usize::from(x)) * 4;
            self.rgba8[target..target + row_bytes].copy_from_slice(bytes);
        }
        Some(Placement {
            layer,
            x,
            y,
            width: sprite.width,
            height: sprite.height,
            extent: [self.side; 2],
        })
    }
}

impl SpriteAtlas {
    /// Shelf-packs every valid sprite, tallest first.
    pub(super) fn pack(sprites: &[IconSprite]) -> Self {
        Self::pack_blocks(sprites, BTreeMap::new())
    }

    /// Give animated sheets dedicated layers while the budget allows, then pack static copies.
    pub(super) fn pack_blocks(
        sprites: &[IconSprite],
        mut animations: BTreeMap<usize, Arc<SheetAnimation>>,
    ) -> Self {
        let policy = assets::texture::policy::device_policy();
        let valid = |sprite: &IconSprite| {
            sprite.width != 0
                && sprite.height != 0
                && policy.source_bytes(u32::from(sprite.width), u32::from(sprite.height), false)
                    == Some(sprite.rgba8.len())
        };
        let mut order = (0..sprites.len())
            .filter(|index| valid(&sprites[*index]) && !animations.contains_key(index))
            .collect::<Vec<_>>();
        order.sort_by_key(|index| {
            let sprite = &sprites[*index];
            (
                std::cmp::Reverse(sprite.height),
                std::cmp::Reverse(sprite.width),
                *index,
            )
        });
        let side = order
            .iter()
            .map(|&index| sprites[index].width.max(sprites[index].height))
            .max()
            .unwrap_or(ATLAS_SIDE)
            .max(ATLAS_SIDE)
            .next_power_of_two();
        let layer_bytes = policy.page_bytes(u32::from(side), u32::from(side));
        let max_layers = layer_bytes.map_or(0, |bytes| {
            assets::texture::policy::MAX_SUBSCRIBER_BYTES / bytes
        });
        let mut layers = Vec::<Layer>::new();
        let mut placements = vec![None; sprites.len()];
        for index in order {
            let sprite = &sprites[index];
            let mut slot = layers
                .iter_mut()
                .enumerate()
                .next_back()
                .and_then(|(i, layer)| layer.place(i, sprite));
            if slot.is_none() && layers.len() < max_layers {
                let mut layer = Layer::new(side);
                slot = layer.place(layers.len(), sprite);
                layers.push(layer);
            }
            placements[index] = slot;
        }
        let mut remaining = assets::texture::policy::MAX_SUBSCRIBER_BYTES
            .saturating_sub(layers.len() * layer_bytes.unwrap_or_default());
        animations.retain(|&index, _| {
            let Some(sprite) = sprites.get(index) else {
                return false;
            };
            if [sprite.width, sprite.height] != assets::BLOCK_ITEM_SHEET_SIZE || !valid(sprite) {
                return false;
            }
            if let Some(left) = remaining.checked_sub(sprite.rgba8.len()) {
                remaining = left;
                return true;
            }
            placements[index] = layers
                .iter_mut()
                .enumerate()
                .find_map(|(i, layer)| layer.place(i, sprite));
            false
        });
        let mut atlas = Self {
            animations: BTreeMap::new(),
            layers: layers
                .into_iter()
                .map(|layer| EquipmentRaster {
                    width: side,
                    height: side,
                    rgba8: layer.rgba8.into(),
                })
                .collect(),
            placements,
        };
        for (index, animation) in animations {
            let sprite = &sprites[index];
            let (width, height) = (sprite.width, sprite.height);
            let layer = atlas.layers.len();
            atlas.placements[index] = Some(Placement {
                layer,
                x: 0,
                y: 0,
                width,
                height,
                extent: [width, height],
            });
            atlas.layers.push(EquipmentRaster {
                width,
                height,
                rgba8: sprite.rgba8.clone(),
            });
            atlas.animations.insert(layer, animation);
        }
        atlas
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    /// Creates a square sprite filled with one byte value for atlas packing checks.
    fn sprite(side: u16, fill: u8) -> IconSprite {
        IconSprite {
            width: side,
            height: side,
            rgba8: vec![fill; usize::from(side) * usize::from(side) * 4].into(),
        }
    }

    #[test]
    fn atlas_places_sprites_without_overlap_and_copies_their_pixels() {
        let sprites = [sprite(16, 1), sprite(32, 2), sprite(16, 3)];
        let atlas = SpriteAtlas::pack(&sprites);
        assert_eq!(atlas.layers.len(), 1);
        let placements = atlas
            .placements
            .iter()
            .map(|placement| placement.expect("every sprite fits"))
            .collect::<Vec<_>>();
        for (index, placement) in placements.iter().enumerate() {
            let offset =
                (usize::from(placement.y) * usize::from(ATLAS_SIDE) + usize::from(placement.x)) * 4;
            assert_eq!(
                atlas.layers[placement.layer].rgba8[offset],
                sprites[index].rgba8[0]
            );
            for other in &placements[..index] {
                let disjoint = placement.x + placement.width <= other.x
                    || other.x + other.width <= placement.x
                    || placement.y + placement.height <= other.y
                    || other.y + other.height <= placement.y;
                assert!(disjoint);
            }
        }
        let rect = placements[1].uv_rect();
        assert!(rect[0] >= 0.0 && rect[2] <= 1.0 && rect[2] > rect[0] && rect[3] > rect[1]);
    }

    #[test]
    fn atlas_spills_into_extra_layers_and_skips_invalid_sprites() {
        let size = ATLAS_SIDE.min(32);
        let count = usize::from(ATLAS_SIDE).pow(2) / usize::from(size).pow(2) + 1;
        let mut sprites = (0..count).map(|_| sprite(size, 9)).collect::<Vec<_>>();
        sprites.push(IconSprite {
            width: 4,
            height: 4,
            rgba8: Arc::from([0u8; 3]),
        });
        let atlas = SpriteAtlas::pack(&sprites);
        assert!(
            atlas.layers.len() > 1,
            "sprites exceed a single atlas layer"
        );
        assert!(atlas.placements[..count].iter().all(Option::is_some));
        assert!(atlas.placements[count].is_none());
    }

    #[test]
    fn sheets_share_static_space_when_dedicated_layers_exceed_the_budget() {
        let mut sprites = vec![sprite(1536, 1); 4];
        let [width, height] = assets::BLOCK_ITEM_SHEET_SIZE;
        sprites.push(IconSprite {
            width,
            height,
            rgba8: vec![23; usize::from(width) * usize::from(height) * 4].into(),
        });
        let animation = Arc::new(SheetAnimation { tracks: Vec::new() });
        let atlas = SpriteAtlas::pack_blocks(&sprites, BTreeMap::from([(4, animation)]));
        let placement = atlas.placements[4].expect("the sheet fits beside a large sprite");
        assert!(atlas.animations.is_empty());
        assert!(atlas.placements.iter().all(Option::is_some));
        assert_eq!(atlas.layers.len(), 4);
        let page = &atlas.layers[placement.layer];
        let offset =
            (usize::from(placement.y) * usize::from(page.width) + usize::from(placement.x)) * 4;
        assert_eq!(page.rgba8[offset], 23);
        assert_eq!(page.rgba8[0], 1);
        assert_eq!([placement.width, placement.height], [width, height]);
    }

    #[test]
    fn failed_admission_keeps_every_occupied_layer() {
        let mut sprites = (0..4)
            .map(|index| IconSprite {
                width: 2048,
                height: 2047,
                rgba8: vec![index as u8 + 1; 2048 * 2047 * 4].into(),
            })
            .collect::<Vec<_>>();
        sprites.push(IconSprite {
            width: 16,
            height: 16,
            rgba8: vec![255; 16 * 16 * 4].into(),
        });
        let atlas = SpriteAtlas::pack(&sprites);
        assert_eq!(atlas.layers.len(), 4);
        assert!(atlas.placements[4].is_none());
        for (sprite, placement) in sprites.iter().zip(&atlas.placements).take(4) {
            let placement = placement.expect("admitted sprite keeps its layer");
            let layer = &atlas.layers[placement.layer];
            assert_eq!(&layer.rgba8[..sprite.rgba8.len()], &*sprite.rgba8);
        }
    }

    #[test]
    fn rejected_shelf_advance_leaves_room_for_a_shorter_sprite() {
        let mut layer = Layer::new(16);
        assert_eq!(layer.reserve(12, 8), Some((0, 0)));
        assert_eq!(layer.reserve(8, 9), None);
        assert_eq!(layer.reserve(4, 8), Some((12, 0)));
        assert_eq!(layer.reserve(16, 8), Some((0, 8)));
    }

    #[test]
    fn hd_held_sprites_keep_pixels_and_uv_extent() {
        let width = 1024;
        let height = 128;
        let pixels = (0..usize::from(width) * usize::from(height))
            .flat_map(|i| [if i % 2 == 0 { 255 } else { 0 }, 73, 91, 255])
            .collect::<Vec<_>>();
        let sprite = IconSprite {
            width,
            height,
            rgba8: pixels.clone().into(),
        };
        let atlas = SpriteAtlas::pack(&[sprite]);
        let placement = atlas.placements[0].unwrap();
        assert_eq!([placement.width, placement.height], [width, height]);
        assert_eq!(placement.uv_rect(), [0.0, 0.0, 1.0, 0.125]);
        let page = &atlas.layers[placement.layer];
        assert_eq!([page.width, page.height], [width; 2]);
        assert_eq!(&page.rgba8[..pixels.len()], &pixels);
    }
}

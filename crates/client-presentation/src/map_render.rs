//! Server map pixels with their decoration icons composited into a drawable RGBA canvas.

use std::sync::Arc;

use assets::entity::{MapDecorationArt, map_decoration_art};
use protocol::{MAP_IMAGE_SIDE, MapDecoration};

/// One map decoration source image, with RGBA pixels and its authored dimensions.
#[derive(Clone, Debug)]
pub struct MapIconTexture {
    pub width: u16,
    pub height: u16,
    pub rgba8: Arc<[u8]>,
}

impl MapIconTexture {
    fn texel(&self, x: u32, y: u32) -> [u8; 4] {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        if x >= width || y >= height {
            return [0; 4];
        }
        let index = ((y * width + x) * 4) as usize;
        let Some(pixel) = self.rgba8.get(index..index + 4) else {
            return [0; 4];
        };
        [pixel[0], pixel[1], pixel[2], pixel[3]]
    }
}

/// Converts packed map pixels to RGBA8 and draws the server's decorations over them.
///
/// Decorations are only drawn when `show_decorations` is set, matching Bedrock's
/// `map_display_players` item tag.
pub fn map_canvas(
    pixels: &[u32],
    decorations: &[MapDecoration],
    show_decorations: bool,
    texture: impl FnMut(&str) -> Option<MapIconTexture>,
) -> Vec<u8> {
    let mut canvas: Vec<u8> = pixels
        .iter()
        .flat_map(|pixel| pixel.to_le_bytes())
        .collect();
    if show_decorations && pixels.len() == (MAP_IMAGE_SIDE * MAP_IMAGE_SIDE) as usize {
        composite_decorations(&mut canvas, decorations, texture);
    }
    canvas
}

/// Composites server decorations onto an existing full-size RGBA8 map canvas.
///
/// Each icon covers an 8x8 map-pixel cell centered at `64 + x / 2.0` and
/// `64 + y / 2.0`, with the source artwork flipped vertically and rotated
/// clockwise by `rotation * 22.5°`. The ARGB colour field tints the icon's RGB
/// channels.
pub fn composite_decorations(
    canvas: &mut [u8],
    decorations: &[MapDecoration],
    mut texture: impl FnMut(&str) -> Option<MapIconTexture>,
) {
    if canvas.len() != (MAP_IMAGE_SIDE * MAP_IMAGE_SIDE * 4) as usize {
        return;
    }
    for decoration in decorations {
        let Some(art) = map_decoration_art(decoration.image_type) else {
            continue;
        };
        let identifier = match art {
            MapDecorationArt::Atlas { .. } => assets::entity::MAP_ICONS_TEXTURE_IDENTIFIER,
            MapDecorationArt::Standalone(identifier) => identifier,
        };
        let Some(icon) = texture(identifier) else {
            continue;
        };
        draw_decoration(canvas, decoration, art, &icon);
    }
}

fn draw_decoration(
    canvas: &mut [u8],
    decoration: &MapDecoration,
    art: MapDecorationArt,
    icon: &MapIconTexture,
) {
    let mut sprite = [[0u8; 4]; 64];
    match art {
        MapDecorationArt::Atlas { tile } => {
            let width = u32::from(icon.width);
            let height = u32::from(icon.height);
            if width == 0 || height == 0 {
                return;
            }
            let tile_column = u32::from(tile % 4);
            let tile_row = u32::from(tile / 4);
            for row in 0..8u32 {
                let source_y = (height * (tile_row * 16 + (7 - row) * 2 + 1)) / 64;
                for column in 0..8u32 {
                    let source_x = (width * (tile_column * 16 + column * 2 + 1)) / 64;
                    sprite[(row * 8 + column) as usize] = icon.texel(source_x, source_y);
                }
            }
        }
        MapDecorationArt::Standalone(_) => {
            for row in 0..8u32 {
                let source_y = (((7 - row) * 2 + 1) * u32::from(icon.height)) / 16;
                for column in 0..8u32 {
                    let source_x = ((column * 2 + 1) * u32::from(icon.width)) / 16;
                    sprite[(row * 8 + column) as usize] = icon.texel(source_x, source_y);
                }
            }
        }
    }
    let argb = decoration.color as u32;
    let tint = [(argb >> 16) & 0xff, (argb >> 8) & 0xff, argb & 0xff];
    for pixel in &mut sprite {
        for (channel, tint) in pixel[..3].iter_mut().zip(tint) {
            *channel = ((u32::from(*channel) * tint + 127) / 255) as u8;
        }
    }
    let side = MAP_IMAGE_SIDE as i32;
    let center_x = f64::from(side) / 2.0 + f64::from(decoration.x) / 2.0;
    let center_y = f64::from(side) / 2.0 + f64::from(decoration.y) / 2.0;
    let angle = f64::from(decoration.rotation & 0x0f) * (std::f64::consts::PI / 8.0);
    let (mut sin, mut cos) = angle.sin_cos();
    // Keep quarter turns exact so odd half-pixel offsets cannot cross a texel boundary.
    for value in [&mut sin, &mut cos] {
        if value.abs() < 1e-12 {
            *value = 0.0;
        } else if (value.abs() - 1.0).abs() < 1e-12 {
            *value = value.signum();
        }
    }
    let extent = 4.0 * (sin.abs() + cos.abs());
    let min_x = (center_x - extent).floor() as i32 - 1;
    let max_x = (center_x + extent).ceil() as i32 + 1;
    let min_y = (center_y - extent).floor() as i32 - 1;
    let max_y = (center_y + extent).ceil() as i32 + 1;
    for y in min_y..=max_y {
        if !(0..side).contains(&y) {
            continue;
        }
        for x in min_x..=max_x {
            if !(0..side).contains(&x) {
                continue;
            }
            let dx = f64::from(x) + 0.5 - center_x;
            let dy = f64::from(y) + 0.5 - center_y;
            let source_x = (dx * cos + dy * sin + 4.0).floor() as i32;
            let source_y = (-dx * sin + dy * cos + 4.0).floor() as i32;
            if !(0..8).contains(&source_x) || !(0..8).contains(&source_y) {
                continue;
            }
            let pixel = sprite[(source_y * 8 + source_x) as usize];
            let alpha = u32::from(pixel[3]);
            if alpha == 0 {
                continue;
            }
            let target = ((y as usize) * side as usize + x as usize) * 4;
            if alpha == 255 {
                canvas[target..target + 4].copy_from_slice(&pixel);
                continue;
            }
            let destination_alpha = u32::from(canvas[target + 3]);
            let inverse = 255 - alpha;
            let alpha_numerator = alpha * 255 + destination_alpha * inverse;
            for index in 0..3 {
                let source = u32::from(pixel[index]) * alpha * 255;
                let destination = u32::from(canvas[target + index]) * destination_alpha * inverse;
                let value = (source + destination + alpha_numerator / 2) / alpha_numerator;
                canvas[target + index] = value.min(255) as u8;
            }
            canvas[target + 3] = ((alpha_numerator + 127) / 255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoration(image_type: i8, x: i8, y: i8, rotation: u8, color: i32) -> MapDecoration {
        MapDecoration {
            image_type,
            rotation,
            x,
            y,
            color,
        }
    }

    fn pixels() -> Vec<u32> {
        vec![0; (MAP_IMAGE_SIDE * MAP_IMAGE_SIDE) as usize]
    }

    fn pixel(canvas: &[u8], x: usize, y: usize) -> [u8; 4] {
        let side = MAP_IMAGE_SIDE as usize;
        let index = (y * side + x) * 4;
        canvas[index..index + 4].try_into().unwrap()
    }

    fn texture(width: u16, height: u16, fill: impl Fn(u32, u32) -> [u8; 4]) -> MapIconTexture {
        let mut rgba8 = Vec::with_capacity(usize::from(width) * usize::from(height) * 4);
        for y in 0..u32::from(height) {
            for x in 0..u32::from(width) {
                rgba8.extend_from_slice(&fill(x, y));
            }
        }
        MapIconTexture {
            width,
            height,
            rgba8: rgba8.into(),
        }
    }

    #[test]
    fn standalone_icons_flip_vertically_and_center_on_the_offset() {
        let icon = texture(8, 8, |x, y| {
            if x == 0 && y == 0 {
                [255, 0, 0, 255]
            } else {
                [0; 4]
            }
        });
        let canvas = map_canvas(
            &pixels(),
            &[decoration(17, 2, -2, 0, -1)],
            true,
            |identifier| (identifier == "textures/map/village_desert").then(|| icon.clone()),
        );
        // x=2 -> center 65, top-left 61; y=-2 -> center 63, top-left 59.
        // The texture's top-left pixel is flipped to the bottom-left of the 8x8 cell.
        assert_eq!(pixel(&canvas, 61, 66), [255, 0, 0, 255]);
        assert_eq!(pixel(&canvas, 61, 59), [0, 0, 0, 0]);
    }

    #[test]
    fn atlas_tiles_downscale_from_odd_source_pixels_and_rotate_clockwise() {
        let icon = texture(64, 64, |x, y| {
            if x == 63 && y == 63 {
                [0, 255, 0, 255]
            } else {
                [0; 4]
            }
        });
        // Tile 15's bottom-right source pixel is (63, 63); after the vertical flip it lands
        // at the top-right of the unrotated cell, and rotation 4 turns it clockwise to bottom-right.
        let unrotated = map_canvas(&pixels(), &[decoration(15, 0, 0, 0, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&unrotated, 67, 60), [0, 255, 0, 255]);
        let rotated = map_canvas(&pixels(), &[decoration(15, 0, 0, 4, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&rotated, 67, 67), [0, 255, 0, 255]);
    }

    #[test]
    fn odd_offsets_keep_half_pixel_centers() {
        let icon = texture(8, 8, |_, _| [255, 255, 255, 255]);
        let left = map_canvas(&pixels(), &[decoration(17, -1, 0, 0, -1)], true, |_| {
            Some(icon.clone())
        });
        let right = map_canvas(&pixels(), &[decoration(17, 1, 0, 0, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&left, 59, 64), [255, 255, 255, 255]);
        assert_eq!(pixel(&left, 67, 64), [0, 0, 0, 0]);
        assert_eq!(pixel(&right, 59, 64), [0, 0, 0, 0]);
        assert_eq!(pixel(&right, 67, 64), [255, 255, 255, 255]);
    }

    #[test]
    fn quarter_turns_at_odd_offsets_sample_exact_texels() {
        let icon = texture(8, 8, |x, y| {
            if x == 6 && y == 1 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            }
        });
        let canvas = map_canvas(&pixels(), &[decoration(17, 1, -1, 8, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&canvas, 62, 61), [255, 0, 0, 255]);
    }

    #[test]
    fn tint_uses_argb_rgb_channels_and_ignores_alpha() {
        let icon = texture(8, 8, |_, _| [200, 100, 50, 255]);
        let canvas = map_canvas(
            &pixels(),
            &[decoration(17, 0, 0, 0, 0xff80_8000u32 as i32)],
            true,
            |_| Some(icon.clone()),
        );
        let center = pixel(&canvas, 64, 64);
        assert_eq!(center[0], 100);
        assert_eq!(center[1], 50);
        assert_eq!(center[2], 0);
        assert_eq!(center[3], 255);
    }

    #[test]
    fn atlas_tiles_cover_full_texture_dimensions_when_not_divisible_by_four() {
        let icon = texture(34, 34, |x, y| {
            if x == 33 && y == 33 {
                [0, 255, 0, 255]
            } else {
                [0; 4]
            }
        });
        let canvas = map_canvas(&pixels(), &[decoration(15, 0, 0, 0, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&canvas, 67, 60), [0, 255, 0, 255]);
    }

    #[test]
    fn rotated_decorations_cover_pixels_outside_the_unrotated_cell() {
        let icon = texture(8, 8, |_, _| [255, 255, 255, 255]);
        let canvas = map_canvas(&pixels(), &[decoration(17, 0, 0, 2, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&canvas, 59, 64), [255, 255, 255, 255]);
    }

    #[test]
    fn translucent_overlaps_keep_source_rgb_and_exact_alpha() {
        let icon = texture(8, 8, |_, _| [255, 255, 255, 128]);
        let canvas = map_canvas(
            &pixels(),
            &[decoration(17, 0, 0, 0, -1), decoration(17, 0, 0, 0, -1)],
            true,
            |_| Some(icon.clone()),
        );
        assert_eq!(pixel(&canvas, 64, 64), [255, 255, 255, 192]);
        let single = map_canvas(&pixels(), &[decoration(17, 0, 0, 0, -1)], true, |_| {
            Some(icon.clone())
        });
        assert_eq!(pixel(&single, 64, 64), [255, 255, 255, 128]);
    }

    #[test]
    fn hidden_decorations_nodraw_and_unknown_types_leave_pixels_untouched() {
        let icon = texture(8, 8, |_, _| [255, 0, 0, 255]);
        let pixels = pixels();
        for (show, image_type) in [(false, 17), (true, 16), (true, 30), (true, -1)] {
            let canvas = map_canvas(
                &pixels,
                &[decoration(image_type, 0, 0, 0, -1)],
                show,
                |_| Some(icon.clone()),
            );
            assert_eq!(canvas, map_canvas(&pixels, &[], false, |_| None));
        }
    }
}

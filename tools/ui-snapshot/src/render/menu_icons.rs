//! Pages for the pictures a menu view names by key or cached path.

use std::collections::HashMap;

use jsonui_editor::raster::Page;

use crate::carriers::Error;

/// Gives each inline menu thumbnail its own page, as the client's artwork worker does.
pub(super) fn install(
    view: &launcher::menu::MenuView,
    artwork: &mut HashMap<String, ui::IconRef>,
    pages: &mut Vec<Page>,
) -> Result<(), Error> {
    let icons = view
        .mods
        .library
        .installed
        .iter()
        .filter_map(|item| Some((item.icon_key()?, item.metadata.icon.as_ref()?)))
        .chain(
            view.storage
                .cached
                .iter()
                .filter_map(|item| Some((item.icon_key(), item.icon.as_ref()?))),
        );
    let decoded =
        icons.map(|(key, png)| image::load_from_memory(png).map(|image| (key, image.into_rgba8())));
    let avatars = view.feeds.server_avatars.values().flatten().map(|path| {
        let image = image::RgbaImage::from_pixel(256, 256, image::Rgba([40, 183, 155, 255]));
        Ok((path.clone(), image))
    });
    let gamerpics = view
        .social
        .people
        .iter()
        .filter(|friend| !friend.picture_path.is_empty())
        .map(|friend| Ok((friend.picture_path.clone(), gamerpic(&friend.xuid))));
    for result in decoded.chain(avatars).chain(gamerpics) {
        let (key, image) = result.map_err(|error| error.to_string())?;
        let (width, height) = image.dimensions();
        let page = u16::try_from(pages.len()).map_err(|error| error.to_string())?;
        artwork.insert(
            key,
            ui::IconRef {
                color_mask: None,
                page,
                uv: [0, 0, width as u16, height as u16],
                glint: false,
            },
        );
        pages.push(Page {
            repeat_content: None,
            width,
            height,
            rgba: image.into_raw().into(),
        });
    }
    Ok(())
}

/// An original mirrored pixel pattern standing in for the friend's downloaded gamerpic.
fn gamerpic(xuid: &str) -> image::RgbaImage {
    const COLORS: [[u8; 3]; 5] = [
        [214, 106, 72],
        [72, 142, 214],
        [150, 104, 206],
        [222, 176, 68],
        [84, 178, 128],
    ];
    let seed = xuid.bytes().fold(0x9e37_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let [r, g, b] = COLORS[seed as usize % COLORS.len()];
    image::RgbaImage::from_fn(64, 64, |x, y| {
        let (column, row) = ((x / 8).min(7 - x / 8), y / 8);
        if seed.rotate_right(row * 4 + column) & 1 == 1 {
            image::Rgba([r, g, b, 255])
        } else {
            image::Rgba([r / 3, g / 3, b / 3, 255])
        }
    })
}

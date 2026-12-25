use std::sync::Arc;

use super::*;
use crate::{
    pages::SERVER_UI_PAGES,
    sources::{ImageWork, RemoteImage, RemoteSource},
    textures::TextureSet,
};

/// Slots for images up to `side`.
fn slot_count(side: u32) -> usize {
    GROUPS
        .iter()
        .filter(|group| group.image_side == side)
        .map(|group| group.slots().len())
        .sum()
}

/// A drawn image: its key, size and color.
#[derive(Clone)]
struct Image {
    key: String,
    size: [u32; 2],
    color: [u8; 4],
}

/// `count` images of `size`, each its own color.
fn images(name: &str, count: usize, size: [u32; 2]) -> Vec<Image> {
    (0..count)
        .map(|index| Image {
            key: format!("textures/{name}{index:02}"),
            size,
            color: [index as u8, name.len() as u8, size[0] as u8, 255],
        })
        .collect()
}

fn encode(image: &Image, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(image.size[0], image.size[1], image::Rgba(image.color))
        .write_to(&mut bytes, format)
        .unwrap();
    bytes.into_inner()
}

/// The main presentation's atlas over `images`, decoding within the request.
fn atlas(images: &[Image]) -> ServerAtlas {
    let files: Vec<_> = images
        .iter()
        .map(|image| {
            let bytes = encode(image, image::ImageFormat::Png);
            (format!("{}.png", image.key), bytes)
        })
        .collect();
    over_files(&files)
}

fn over_files(files: &[(String, Vec<u8>)]) -> ServerAtlas {
    ServerAtlas::new(files, None, SERVER_UI_PAGES)
        .with_native_sheets(true)
        .with_image_work(ImageWork::inline())
}

/// One screen's request for `images`.
fn draw(atlas: &mut ServerAtlas, images: &[Image]) {
    atlas.require(images.iter().map(|image| image.key.as_str()));
}

/// The size `image` draws at, checking that its last texel is its own.
fn drawn_size(atlas: &ServerAtlas, image: &Image) -> Option<[u16; 2]> {
    let placed = atlas.placement(&image.key)?;
    let page = usize::from(placed.page);
    let page = match page.checked_sub(FIRST_PAGE) {
        Some(slot) => atlas.slot_pages()[slot].clone(),
        None => atlas.images()[page].clone(),
    };
    let [x, y, width, height] = placed.rect.map(usize::from);
    let texel = ((y + height - 1) * page.dimensions()[0] as usize + x + width - 1) * 4;
    assert_eq!(
        page.pixels()[texel..texel + 4],
        image.color,
        "{}",
        image.key
    );
    Some([width as u16, height as u16])
}

/// Every slot fills in one frame, each image at its source size.
#[test]
fn a_frame_fills_every_slot_with_sharp_images() {
    let small = images("icon", slot_count(512), [512, 8]);
    let large = images("banner", slot_count(1024), [1024, 8]);
    assert_eq!([small.len(), large.len()], [32, 4]);
    let all = [small, large].concat();
    let mut atlas = atlas(&all);
    atlas.begin_frame();
    draw(&mut atlas, &all);
    for image in &all {
        let size = image.size.map(|side| side as u16);
        assert_eq!(drawn_size(&atlas, image), Some(size), "{}", image.key);
    }
    assert_eq!(atlas.slots.unplaced, 0);
    assert!(atlas.native_pages().is_empty(), "sheets keep larger images");
}

/// A form drawn after the HUD in the same frame takes only what the HUD left, in slots and on
/// shared pages alike, and neither moves in the frames that follow.
#[test]
fn a_form_never_evicts_what_the_hud_drew_in_the_same_frame() {
    let hud = [
        images("hud-large", 1, [512, 8]),
        images("hud-small", 1, [256, 256]),
    ]
    .concat();
    let form = [
        images("form-large", slot_count(512), [512, 8]),
        images("form-small", SERVER_UI_PAGES, [256, 256]),
    ]
    .concat();
    let mut atlas = atlas(&[hud.clone(), form.clone()].concat());
    let placements = |atlas: &ServerAtlas| -> Vec<_> {
        hud.iter()
            .chain(&form)
            .map(|image| atlas.placement(&image.key).map(|placed| placed.page))
            .collect()
    };
    let mut frames = Vec::new();
    for _ in 0..3 {
        atlas.begin_frame();
        draw(&mut atlas, &hud);
        let before: Vec<_> = placements(&atlas)[..hud.len()].to_vec();
        draw(&mut atlas, &form);
        for (image, page) in hud.iter().zip(before) {
            assert!(page.is_some(), "{} is not drawn", image.key);
            assert_eq!(
                atlas.placement(&image.key).map(|placed| placed.page),
                page,
                "the form evicted {}",
                image.key
            );
        }
        frames.push(placements(&atlas));
    }
    assert_eq!(frames[0], frames[1]);
    assert_eq!(frames[1], frames[2]);
}

/// A new image replaces the one left undrawn longest; the others return without a decode.
#[test]
fn the_longest_idle_image_is_evicted_first() {
    let old = images("old", slot_count(512), [512, 8]);
    let new = images("new", 1, [512, 8]);
    let mut atlas = atlas(&[old.clone(), new.clone()].concat());
    for image in &old {
        atlas.begin_frame();
        draw(&mut atlas, std::slice::from_ref(image));
    }
    // The first image drawn becomes the most recent one.
    atlas.begin_frame();
    draw(&mut atlas, &old[..1]);
    atlas.begin_frame();
    draw(&mut atlas, &new);
    assert_eq!(drawn_size(&atlas, &new[0]), Some([512, 8]));
    let missing: Vec<_> = old
        .iter()
        .filter(|image| atlas.placement(&image.key).is_none())
        .map(|image| image.key.as_str())
        .collect();
    assert_eq!(missing, [old[1].key.as_str()]);
    atlas.take_dirty();
    atlas.begin_frame();
    draw(&mut atlas, &old[2..]);
    assert!(!atlas.take_dirty(), "a reopened form reuses its textures");
}

/// Past the largest slots an image shrinks to the next size, then onto a shared page.
#[test]
fn images_past_their_slots_shrink_instead_of_vanishing() {
    let large = images("banner", slot_count(1024) + 1, [1024, 8]);
    let mut wide = atlas(&large);
    wide.begin_frame();
    draw(&mut wide, &large);
    let sizes: Vec<_> = large.iter().map(|image| drawn_size(&wide, image)).collect();
    let (last, first) = sizes.split_last().unwrap();
    assert!(first.iter().all(|size| *size == Some([1024, 8])));
    assert_eq!(*last, Some([512, 4]));

    let icons = images("icon", slot_count(512) + 1, [512, 8]);
    let mut full = atlas(&icons);
    full.begin_frame();
    draw(&mut full, &icons);
    let shrunk = icons
        .iter()
        .filter(|image| drawn_size(&full, image) == Some([256, 4]))
        .count();
    assert_eq!(shrunk, 1);
    assert_eq!(full.slots.unplaced, 0);
}

/// The slots `image` holds, landed or not.
fn held(atlas: &ServerAtlas, image: &Image) -> usize {
    let key = Some(image.key.as_str());
    let slots = atlas.slots.slots.iter();
    slots.filter(|slot| slot.key.as_deref() == key).count()
}

/// A shrunk image drawn alone moves to a full-size slot once the others sat out a whole frame,
/// and the frame that had to wait asks for the next one.
#[test]
fn a_shrunk_image_moves_to_a_full_slot_once_one_is_idle() {
    for (side, shrunk) in [(512, [256, 4]), (1024, [512, 4])] {
        let all = images("banner", slot_count(side) + 1, [side, 8]);
        let last = &all[all.len() - 1..];
        let mut atlas = atlas(&all);
        atlas.begin_frame();
        draw(&mut atlas, &all);
        assert_eq!(drawn_size(&atlas, &last[0]), Some(shrunk));
        assert!(!atlas.completions_waiting(), "every slot is on screen");

        atlas.begin_frame();
        draw(&mut atlas, last);
        assert_eq!(drawn_size(&atlas, &last[0]), Some(shrunk));
        assert!(atlas.completions_waiting(), "the next frame can promote it");

        atlas.begin_frame();
        draw(&mut atlas, last);
        assert_eq!(drawn_size(&atlas, &last[0]), Some([side as u16, 8]));
        assert_eq!(held(&atlas, &last[0]), 1, "its smaller slot is free");
        assert!(!atlas.completions_waiting());
        let evicted = all.iter().filter(|image| held(&atlas, image) == 0);
        assert_eq!(evicted.count(), 1);
    }
}

/// The shrunk copy draws every frame until the worker's full-size decode lands.
#[test]
fn a_promoted_image_draws_its_shrunk_copy_until_the_decode_lands() {
    for (side, shrunk) in [(512, [256, 4]), (1024, [512, 4])] {
        let all = images("banner", slot_count(side) + 1, [side, 8]);
        let last = &all[all.len() - 1..];
        let mut atlas = atlas(&all);
        atlas.begin_frame();
        draw(&mut atlas, &all);
        let mut atlas = atlas.with_image_work(ImageWork::default());
        test_time::eventually("the full-size copy lands", || {
            atlas.begin_frame();
            draw(&mut atlas, last);
            let size = drawn_size(&atlas, &last[0]).expect("a copy always draws");
            assert!([shrunk, [side as u16, 8]].contains(&size));
            size != shrunk
        });
        assert_eq!(held(&atlas, &last[0]), 1);
    }
}

/// Losing the slot a promotion waits for leaves the shrunk copy drawing.
#[test]
fn a_promotion_that_loses_its_slot_keeps_the_shrunk_copy() {
    let all = images("banner", slot_count(1024) + 1, [1024, 8]);
    let last = all.last().unwrap();
    let mut atlas = atlas(&all);
    draw(&mut atlas, &all);
    let (clock, small) = (atlas.residency.clock, atlas.placement(&last.key).unwrap());
    let (slot, lost) = atlas
        .slots
        .claim_larger(&last.key, last.size, 512, clock + 2, clock + 1)
        .unwrap();
    assert!(atlas.vacated(slot, &lost.unwrap()));
    assert!(!atlas.vacated(slot, &last.key));
    assert_eq!(atlas.placement(&last.key).unwrap().page, small.page);
}

/// Screens drawn on alternate frames, or together, keep the slots they have.
#[test]
fn images_drawn_on_adjacent_frames_never_take_each_others_slots() {
    for side in [512, 1024] {
        let all = images("banner", slot_count(side) + 1, [side, 8]);
        let (last, first) = all.split_last().unwrap();
        let mut atlas = atlas(&all);
        atlas.begin_frame();
        draw(&mut atlas, &all);
        let pages = |atlas: &ServerAtlas| -> Vec<_> {
            all.iter()
                .map(|image| atlas.placement(&image.key).map(|placed| placed.page))
                .collect()
        };
        let before = pages(&atlas);
        for frame in 0..6 {
            atlas.begin_frame();
            if frame % 2 == 0 {
                draw(&mut atlas, std::slice::from_ref(last));
            } else {
                draw(&mut atlas, first);
            }
            assert_eq!(pages(&atlas), before, "alternate frame {frame}");
        }
        for _ in 0..3 {
            atlas.begin_frame();
            draw(&mut atlas, std::slice::from_ref(last));
            draw(&mut atlas, first);
            assert_eq!(pages(&atlas), before, "both screens in one frame");
            assert!(!atlas.completions_waiting(), "a settled frame repeats");
        }
    }
}

/// An image too wide for one sheet tile draws from its sheet, so its preview never opens the
/// largest slots.
#[test]
fn a_wide_original_sheet_keeps_its_preview_on_a_shared_page() {
    let image = images("watermark", 1, [5142, 706]);
    let mut atlas = atlas(&image);
    for _ in 0..3 {
        atlas.begin_frame();
        draw(&mut atlas, &image);
        assert!(atlas.native_sheet_ready(&image[0].key));
        assert_eq!(drawn_size(&atlas, &image[0]), Some([256, 35]));
        assert!(!atlas.slots.claimed(&image[0].key));
        assert!(atlas.slot_pages().is_empty(), "no slot group opened");
    }
}

/// Icons the shared pages have no room for take slots, but never one a larger image in the same
/// request needs; what is left over is counted each time it is drawn.
#[test]
fn overflowing_icons_yield_slots_to_large_images() {
    let icons = images("icon", SERVER_UI_PAGES + 1, [128, 128]);
    let large = images("large", slot_count(512), [512, 64]);
    let mut spacious = atlas(&icons);
    spacious.begin_frame();
    draw(&mut spacious, &icons);
    for icon in &icons {
        assert_eq!(drawn_size(&spacious, icon), Some([128, 128]));
    }

    let mut full = atlas(&[icons.clone(), large.clone()].concat());
    for frame in 1..=2 {
        full.begin_frame();
        draw(&mut full, &[icons.clone(), large.clone()].concat());
        for image in &large {
            assert_eq!(drawn_size(&full, image), Some([512, 64]));
        }
        let missing = icons
            .iter()
            .filter(|icon| drawn_size(&full, icon).is_none())
            .count();
        assert_eq!(missing, 1);
        assert_eq!(full.slots.unplaced, frame);
    }
}

/// A TGA image past the shared pages draws like any other.
#[test]
fn an_overflowing_tga_image_draws() {
    let icons = images("icon", SERVER_UI_PAGES, [128, 128]);
    let tga = images("tga", 1, [130, 130]).remove(0);
    let mut files: Vec<_> = icons
        .iter()
        .map(|icon| {
            let bytes = encode(icon, image::ImageFormat::Png);
            (format!("{}.png", icon.key), bytes)
        })
        .collect();
    files.push((
        format!("{}.tga", tga.key),
        encode(&tga, image::ImageFormat::Tga),
    ));
    let mut atlas = over_files(&files);
    let all = [icons, vec![tga.clone()]].concat();
    draw(&mut atlas, &all);
    let page = atlas.placement(&tga.key).unwrap().page;
    assert!(usize::from(page) >= FIRST_PAGE);
    assert_eq!(drawn_size(&atlas, &tga), Some([130, 130]));
}

/// The first image opens only its own group, from the slot the renderer sizes it by.
#[test]
fn opening_a_group_leaves_the_others_empty() {
    let image = images("icon", 1, [512, 8]);
    let mut atlas = atlas(&image);
    assert!(atlas.slot_pages().is_empty());
    draw(&mut atlas, &image);
    let pages = atlas.slot_pages();
    assert_eq!(pages.len(), UI_SERVER_IMAGE_PAGES);
    let opened = &GROUPS[0];
    for (slot, page) in pages.iter().enumerate() {
        if opened.slots().contains(&slot) {
            assert_eq!(page.dimensions(), [opened.page_side; 2]);
            assert_eq!(page.is_blank(), slot + 1 != opened.slots().end);
        } else {
            assert_eq!(page.dimensions(), [1; 2]);
        }
    }
}

/// A decode that lands after its slot went to another image changes nothing.
#[test]
fn a_late_decode_for_a_lost_slot_is_dropped() {
    let mut slots = ImageSlots::default();
    for index in 0..slot_count(512) {
        slots.claim(&format!("old{index}"), [512; 2], 1, 1).unwrap();
    }
    assert!(
        slots.claim("new", [512; 2], 1, 1).is_none(),
        "every slot is drawn by the current request"
    );
    let (index, lost) = slots.claim("new", [512; 2], 2, 2).unwrap();
    let group = ui_server_image_group(index).unwrap();
    let lost = lost.expect("a full class replaces an idle image");
    assert!(
        slots
            .fill(&lost, UiTexturePage::blank_server_image(group))
            .is_none()
    );
    assert!(slots.claimed("new"));
}

/// An undecodable image gives its slot back and is not decoded again.
#[test]
fn a_corrupt_image_frees_its_slot() {
    let image = images("broken", 1, [512, 8]);
    let mut bytes = encode(&image[0], image::ImageFormat::Png);
    let data = bytes.windows(4).position(|tag| tag == b"IDAT").unwrap();
    bytes.truncate(data + 6);
    let mut atlas = over_files(&[(format!("{}.png", image[0].key), bytes)]);
    for _ in 0..2 {
        atlas.begin_frame();
        draw(&mut atlas, &image);
        assert!(atlas.placement(&image[0].key).is_none());
        assert!(!atlas.slots.claimed(&image[0].key));
        assert!(!atlas.image_loading(&image[0].key));
    }
}

/// Workers finish slot images one at a time across frames, which stay loading until then.
#[test]
fn worker_decodes_fill_slots_over_later_frames() {
    let all = images("icon", 3, [512, 8]);
    let mut atlas = atlas(&all).with_image_work(ImageWork::default());
    draw(&mut atlas, &all);
    assert!(all.iter().all(|image| atlas.image_loading(&image.key)));
    test_time::eventually("every slot image lands", || {
        atlas.begin_frame();
        draw(&mut atlas, &all);
        all.iter()
            .all(|image| drawn_size(&atlas, image) == Some([512, 8]))
    });
    assert!(!atlas.image_loading(&all[0].key));
}

/// A finished slot decode is reported outside a request, so a menu that repeats its saved frame
/// without requesting anything still wakes to draw it.
#[test]
fn polling_reports_a_finished_slot_decode() {
    let image = images("logo", 1, [512, 8]);
    let mut atlas = atlas(&image).with_image_work(ImageWork::default());
    draw(&mut atlas, &image);
    test_time::eventually("the decode is reported", || atlas.poll_native_images());
    assert_eq!(drawn_size(&atlas, &image[0]), Some([512, 8]));
    assert!(atlas.take_dirty());
}

/// Ending a session returns every slot's memory, and a later draw starts afresh.
#[test]
fn released_slots_publish_no_pages() {
    let image = images("icon", 1, [512, 8]);
    let small = images("small", 1, [16, 16]);
    let mut atlas = atlas(&[image.clone(), small.clone()].concat());
    draw(&mut atlas, &[image.clone(), small.clone()].concat());
    atlas.take_dirty();
    atlas.release_slots();
    assert!(
        atlas.take_dirty(),
        "the pages must be published as released"
    );
    assert!(atlas.slot_pages().is_empty());
    assert!(atlas.placement(&image[0].key).is_none());
    assert!(atlas.placement(&small[0].key).is_some());
    draw(&mut atlas, &image);
    assert_eq!(drawn_size(&atlas, &image[0]), Some([512, 8]));
}

struct NoDownloads;
impl RemoteSource for NoDownloads {
    fn state(&self, _: &str) -> RemoteImage {
        RemoteImage::Failed
    }
}

/// A pack installed while a frame builds protects what the rest of that frame draws.
#[test]
fn a_pack_installed_mid_frame_keeps_the_frames_images() {
    let hud = images("hud", 1, [512, 8]);
    let form = images("form", slot_count(512), [512, 8]);
    let mut set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
    set.lock().begin_frame();
    set.set_atlas(atlas(&[hud.clone(), form.clone()].concat()), 0);
    draw(&mut set.lock(), &hud);
    draw(&mut set.lock(), &form);
    assert_eq!(drawn_size(&set.lock(), &hud[0]), Some([512, 8]));
}

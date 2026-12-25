//! Kept lookups answer as full ones do across every change to the sources.

use std::sync::Arc;

use assets::RuntimeUiAssets;

use super::super::{NoDownloads, TextureSet, Textures};
use crate::{atlas::ServerAtlas, sources::ImageWork};

const PACKED: &str = "textures/ui/packed";
const CARRIED: &str = "textures/ui/carried";
const ABSENT: &str = "textures/ui/absent";
/// Wider than any fitted image, so it draws from original tiles.
const SHEET: &str = "textures/ui/sheet";

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A carrier holding only [`CARRIED`], at `x`.
fn carrier(x: u16) -> Arc<RuntimeUiAssets> {
    let page = assets::UiAtlasPage {
        width: 8,
        height: 8,
        rgba8: vec![255; 8 * 8 * 4].into(),
    };
    let slot = assets::UiTexturePlacement {
        path: CARRIED.into(),
        page: 0,
        x,
        y: 0,
        width: 4,
        height: 4,
    };
    let bytes = assets::encode_ui_catalog([x as u8 + 1; 32], &[page], &[slot], &[], &[]).unwrap();
    Arc::new(RuntimeUiAssets::decode(&bytes).unwrap())
}

type Answer = (bool, Option<(u16, [f32; 4])>, bool);

fn answer(view: &Textures<'_>, path: &str) -> Answer {
    (
        view.native_sheet(path),
        view.sprite(path),
        view.missing(path),
    )
}

/// Every path's answer, checked against one with nothing kept.
fn answers(set: &TextureSet, assets: &RuntimeUiAssets, step: &str) -> [Answer; 4] {
    let atlas = set.lock();
    let view = Textures {
        assets,
        set,
        atlas: &atlas,
        images: None,
    };
    [PACKED, CARRIED, ABSENT, SHEET].map(|path| {
        let kept = answer(&view, path);
        *set.resolved.lock().unwrap() = Default::default();
        assert_eq!(kept, answer(&view, path), "{step}: {path} went stale");
        // The next step starts from this one's answers.
        assert_eq!(kept, answer(&view, path), "{step}: {path} changed");
        kept
    })
}

/// Fills the kept lookups for every path together, as one paint does.
fn paint(set: &TextureSet, assets: &RuntimeUiAssets) -> usize {
    let atlas = set.lock();
    let view = Textures {
        assets,
        set,
        atlas: &atlas,
        images: None,
    };
    for path in [PACKED, CARRIED, ABSENT, SHEET] {
        answer(&view, path);
    }
    set.resolved.lock().unwrap().lookups
}

#[test]
fn kept_lookups_follow_pack_swaps_atlas_updates_and_fallbacks() {
    let assets = carrier(0);
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    paint(&set, &assets);
    let [packed, carried, absent, _] = answers(&set, &assets, "no pack");
    assert_eq!(packed, (false, None, true));
    assert_eq!(carried, (false, Some((1, [0.0, 0.0, 4.0, 4.0])), false));
    assert_eq!(absent, (false, None, true));

    let pack = |side| {
        ServerAtlas::new(
            &[
                (format!("{PACKED}.png"), png(side, side)),
                (format!("{CARRIED}.png"), png(side, side)),
                (format!("{SHEET}.png"), png(4096, 9)),
            ],
            None,
            1,
        )
    };
    paint(&set, &assets);
    set.set_atlas(pack(16), 10);
    let [packed, ..] = answers(&set, &assets, "pack installed");
    assert_eq!(
        packed,
        (false, None, false),
        "its pixels are not placed yet"
    );

    paint(&set, &assets);
    set.lock().require([PACKED, CARRIED, SHEET]);
    let [packed, carried, _, sheet] = answers(&set, &assets, "pack drawn");
    assert_eq!(packed.1.unwrap().0, 10);
    assert_eq!(carried.1.unwrap().1[2..], [16.0, 16.0]);
    assert!(sheet.0, "an oversized image draws from its original tiles");

    paint(&set, &assets);
    set.set_atlas(pack(24), 11);
    set.lock().require([PACKED, CARRIED, SHEET]);
    let [packed, ..] = answers(&set, &assets, "pack swapped");
    let (page, rect) = packed.1.unwrap();
    assert_eq!((page, &rect[2..]), (11, &[24.0, 24.0][..]));

    paint(&set, &assets);
    set.set_atlas(ServerAtlas::new(&[], None, 1), 11);
    let [packed, carried, ..] = answers(&set, &assets, "pack removed");
    assert_eq!(packed, (false, None, true));
    assert_eq!(carried.1, Some((1, [0.0, 0.0, 4.0, 4.0])));

    paint(&set, &assets);
    let replaced = carrier(4);
    let [_, carried, ..] = answers(&set, &replaced, "carrier replaced");
    assert_eq!(carried.1, Some((1, [4.0, 0.0, 4.0, 4.0])));
}

#[test]
fn an_unchanged_paint_looks_nothing_up() {
    let assets = carrier(0);
    let mut set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    let files = [
        (format!("{PACKED}.png"), png(16, 16)),
        (format!("{SHEET}.png"), png(4096, 9)),
    ];
    set.set_atlas(ServerAtlas::new(&files, None, 1), 10);
    set.lock().require([PACKED, SHEET]);
    let first = paint(&set, &assets);
    assert!(first > 0);
    assert_eq!(paint(&set, &assets), first);
}

#[test]
fn caller_artwork_bypasses_kept_lookups() {
    let assets = carrier(0);
    let set = TextureSet::new(1, Arc::new(NoDownloads), ImageWork::inline());
    paint(&set, &assets);
    let icon = ui::IconRef {
        color_mask: None,
        page: 7,
        uv: [0, 0, 8, 8],
        glint: false,
    };
    let images = std::collections::HashMap::from([(CARRIED.to_owned(), icon)]);
    let atlas = set.lock();
    let mut view = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: Some(&images),
    };
    assert_eq!(view.sprite(CARRIED).unwrap().0, 7);
    view.images = None;
    assert_eq!(view.sprite(CARRIED).unwrap().0, 1);
}

use super::*;
use std::collections::HashSet;

#[test]
fn only_tintable_controls_get_masks() {
    let mut expected = HashSet::from([
        SWITCH_ON_IMAGE,
        SWITCH_OFF_IMAGE,
        CHEVRON_LEFT_IMAGE,
        CHEVRON_UP_IMAGE,
        CHEVRON_DOWN_IMAGE,
        SERVER_ADD_IMAGE,
        EXTERNAL_LINK_ICON,
        RESET_ICON,
    ]);
    expected.extend(ACTION_ICONS);
    let masks: HashSet<_> = referenced_keys().filter(|key| is_mask(key)).collect();
    assert_eq!(masks, expected);
}

#[test]
fn shipped_carrier_packs_masks_animations_and_loading_frames_without_game_files() {
    let still = |key: &str, side: u32, alpha: u8| assets::oreui_icons::OreUiIcon {
        key: key.into(),
        width: side,
        height: side,
        frames: vec![assets::oreui_icons::OreUiIconFrame {
            millis: 0,
            rgba8: [30, 60, 90, alpha].repeat((side * side) as usize).into(),
        }],
    };
    let animation = |key: &str| assets::oreui_icons::OreUiIcon {
        key: key.into(),
        width: 2,
        height: 2,
        frames: (0..3)
            .map(|index| assets::oreui_icons::OreUiIconFrame {
                millis: 100 + index,
                rgba8: [index as u8; 16].into(),
            })
            .collect(),
    };
    let sleep = format!("{SLEEP_ANIMATION_PREFIX}one.gif");
    let manifest =
        assets::canonical_source_manifest_sha256(assets::oreui_icons::OREUI_ICONS_SOURCE_MANIFEST);
    let bytes = assets::oreui_icons::encode_oreui_icons(
        manifest,
        &[
            still(CHEVRON_LEFT_IMAGE, 3, 77),
            still(HARDCORE_ICON, 4, 255),
            animation(LOADING_ANIMATION),
            animation(&sleep),
        ],
    )
    .unwrap();
    let images = pack(shipped::decode(&bytes).unwrap()).unwrap();
    let texel = |key: &str| {
        let sprite = images.sprites[key];
        let page = &images.pages[usize::from(sprite.page)];
        let start = (usize::from(sprite.bounds[1]) * page.dimensions[0] as usize
            + usize::from(sprite.bounds[0]))
            * 4;
        <[u8; 4]>::try_from(&page.pixels[start..start + 4]).unwrap()
    };
    assert_eq!(texel(CHEVRON_LEFT_IMAGE), [30, 60, 90, 77]);
    assert_eq!(
        texel(&format!("@mask/{CHEVRON_LEFT_IMAGE}")),
        [255, 255, 255, 77]
    );
    assert!(
        !images
            .sprites
            .contains_key(&format!("@mask/{HARDCORE_ICON}"))
    );
    let millis: Vec<_> = images.loading_frames.iter().map(|(_, ms)| *ms).collect();
    assert_eq!(millis, [100, 101, 102]);
    assert_eq!(texel(&images.loading_frames[2].0), [2; 4]);
    assert_eq!(images.animations[&sleep].len(), 3);
    assert_eq!(texel(&sleep), texel(&format!("{sleep}#0")));
    let mut corrupt = bytes;
    corrupt[20] ^= 1;
    assert!(shipped::decode(&corrupt).is_err());
}

/// A page costs the rows its images use, not the whole square.
#[test]
fn last_shared_page_is_cut_to_its_used_rows() {
    let mut pages = packing::Pages::new(8, usize::MAX);
    let full = pages.insert(&[10; 8 * 8 * 4], 8, 8).unwrap();
    let tall = pages.insert(&[20; 3 * 2 * 4], 3, 2).unwrap();
    let short = pages.insert(&[30; 3 * 4], 3, 1).unwrap();
    let pages = pages.finish();
    assert_eq!([full.page, tall.page, short.page], [0, 1, 1]);
    assert_eq!(pages[0].dimensions, [8, 8]);
    assert_eq!(pages[1].dimensions, [8, 2]);
    assert_eq!(pages[1].pixels.len(), 8 * 2 * 4);
    let start = usize::from(short.bounds[0]) * 4;
    assert_eq!(pages[1].pixels[start..start + 4], [30; 4]);
}

/// Every key a screen draws must ship, so no art is ever read from an installed game.
#[test]
fn every_referenced_key_ships_in_the_source_manifest() {
    let manifest: serde_json::Value =
        serde_json::from_slice(assets::oreui_icons::OREUI_ICONS_SOURCE_MANIFEST).unwrap();
    let shipped: HashSet<&str> = manifest["images"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|image| image["key"].as_str())
        .collect();
    for key in referenced_keys() {
        assert!(
            shipped.contains(key),
            "referenced art is not shipped: {key}"
        );
    }
}

use super::super::{Source, cosmetic_requests};
use super::*;

/// The title keeps its texels and filtering gutter without reserving a square page.
#[test]
fn title_page_stops_after_the_last_occupied_shelf() {
    let packed = pack(&ArtworkSet::default(), &DecodeCache::default(), 0, true);
    let title = title().unwrap();
    let icon = packed.refs[TITLE_KEY];
    let page = &packed.pages[usize::from(icon.page)];
    let [left, top, right, bottom] = icon.uv.map(u32::from);
    let [width, height] = page.dimensions();
    assert_eq!([left, top], [GUTTER; 2]);
    assert_eq!([right - left, bottom - top], [title.width, title.height]);
    assert_eq!(height, (bottom + GUTTER).next_power_of_two());
    assert_eq!(packed.pages.len(), 1);
    assert_eq!(page.byte_len(), 512 * 1024);
    let stride = width as usize * 4;
    for (y, row) in title
        .pixels
        .chunks_exact(title.width as usize * 4)
        .enumerate()
    {
        let start = (top as usize + y) * stride + left as usize * 4;
        assert_eq!(&page.pixels()[start..start + row.len()], row);
    }
    assert!(
        page.pixels()[bottom as usize * stride..]
            .iter()
            .all(|&b| b == 0)
    );
}

/// A shorter neighbor must not truncate an earlier image or its bottom edge.
#[test]
fn shelf_growth_keeps_tall_images_and_their_clamped_gutter() {
    let side = render_model::UI_ART_PAGE_SIDE;
    let mut layout = PageLayout::default();
    let images = [127, 2].map(|height| Artwork {
        width: 2,
        height,
        pixels: vec![37; height as usize * 8],
    });
    for (x, art) in [1, 4].into_iter().zip(&images) {
        layout.place(side, [x, 1], art, true);
    }
    let page = layout.finish(side);
    let edge = (128 * side as usize + 3) * 4;
    assert_eq!(&page.pixels()[edge..edge + 4], &[37; 4]);
    let rows = (1 + images[0].height + GUTTER).next_power_of_two();
    let mut expected = vec![0; (side * rows * 4) as usize];
    for (x, art) in [1, 4].into_iter().zip(&images) {
        for y in 1..=art.height + 1 {
            let offset = ((y * side + x) * 4) as usize;
            expected[offset..offset + 12].fill(37);
        }
    }
    assert!(page.pixels() == expected);
}

#[test]
fn cosmetic_texture_edge_uvs_sample_original_border_texels() {
    let item = render_model::hats::fixture::crown();
    let set = ArtworkSet {
        cosmetics: cosmetic_requests::requested(&[item], &[], false),
        paths: vec![("neighbor".into(), 2)],
        ..Default::default()
    };
    let colors = [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255; 4],
    ];
    let mut cache = DecodeCache::default();
    cache.insert(
        Source::Item(item, false).key(),
        Artwork {
            width: 2,
            height: 2,
            pixels: colors.into_iter().flatten().collect(),
        },
    );
    cache.insert(
        Source::File("neighbor".into(), 2).key(),
        Artwork {
            width: 2,
            height: 2,
            pixels: [77, 88, 99, 255].repeat(4),
        },
    );
    let packed = pack(&set, &cache, 1, true);
    let icon = packed.refs[&item.texture_key()];
    let page = &packed.pages[usize::from(icon.page)];
    let sample = |uv: [f32; 2]| {
        let [left, top, right, bottom] = icon.uv.map(f32::from);
        let x = (left + uv[0] * (right - left)) as usize;
        let y = (top + uv[1] * (bottom - top)) as usize;
        let index = (y * page.dimensions()[0] as usize + x) * 4;
        &page.pixels()[index..index + 4]
    };
    assert_eq!(sample([1.0, 0.25]), colors[1]);
    assert_eq!(sample([0.25, 1.0]), colors[2]);
    assert_eq!(sample([1.0, 1.0]), colors[3]);
    let neighbor = packed.refs["neighbor"];
    let page = &packed.pages[usize::from(neighbor.page)];
    let index = (usize::from(neighbor.uv[1]) * page.dimensions()[0] as usize
        + usize::from(neighbor.uv[0]))
        * 4;
    assert_eq!(&page.pixels()[index..index + 4], &[77, 88, 99, 255]);
}

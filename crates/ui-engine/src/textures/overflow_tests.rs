use {
    super::*,
    crate::pages::{ART_PAGE_GUTTER, SERVER_UI_PAGES},
    ui::IconRef,
};

const ICON: u32 = 128;
/// Where the fixture's art page sits, past every server page.
const ART_PAGE: u16 = 40;

/// Encodes one icon.
fn icon(color: u8) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(ICON, ICON, image::Rgba([color, 0, 0, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// Lays the offered sources out in rows on one art page, as the artwork packer does.
fn art_copies(offered: &crate::atlas::OversizedTextures) -> HashMap<String, IconRef> {
    let step = ICON + ART_PAGE_GUTTER;
    let columns = (render_model::UI_ART_PAGE_SIDE - ART_PAGE_GUTTER) / step;
    (0u32..)
        .zip(offered.iter())
        .map(|(index, (key, _))| {
            let [x, y] =
                [index % columns, index / columns].map(|cell| ART_PAGE_GUTTER + cell * step);
            assert!(y + ICON < render_model::UI_ART_PAGE_SIDE);
            let art = IconRef {
                color_mask: None,
                page: ART_PAGE,
                uv: [x, y, x + ICON, y + ICON].map(|edge| edge as u16),
                glint: false,
            };
            (key.clone(), art)
        })
        .collect()
}

/// A server menu drawing more icons than the server pages hold resolves every one of them, at
/// its source size, once the art pages have the overflow.
#[test]
fn icons_past_the_server_pages_draw_from_the_art_pages() {
    for count in [SERVER_UI_PAGES + 1, 24] {
        let keys: Vec<_> = (0..count)
            .map(|index| format!("textures/ui/icon{index:02}"))
            .collect();
        let files: Vec<_> = (0u8..)
            .zip(&keys)
            .map(|(color, key)| (format!("{key}.png"), icon(color)))
            .collect();
        let assets = test_carrier();
        let mut set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
        set.set_atlas(ServerAtlas::new(&files, None, SERVER_UI_PAGES), 0);
        set.lock().require(keys.iter().map(String::as_str));
        let ended = set.end_oversized_frame(&Default::default());
        assert!(ended.uncovered, "the overflow asks for art copies");
        assert_eq!(
            ended.changed.map(|drawn| drawn.len()),
            Some(count - SERVER_UI_PAGES)
        );

        set.set_full_res(art_copies(&set.oversized()));
        set.lock().require(keys.iter().map(String::as_str));
        assert!(!set.end_oversized_frame(&Default::default()).uncovered);
        let atlas = set.lock();
        let textures = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        let mut placed = std::collections::BTreeSet::new();
        for key in &keys {
            let (page, rect) = textures
                .sprite(key)
                .unwrap_or_else(|| panic!("{key} of {count} is invisible"));
            assert_eq!(rect[2..], [ICON as f32; 2]);
            assert_eq!(
                textures.texture(key).unwrap().pixels,
                [f64::from(ICON); 2],
                "layout keeps the source size its UVs scale by"
            );
            assert_eq!(page == ART_PAGE, atlas.placement(key).is_none());
            assert!(
                placed.insert((page, rect.map(|edge| edge as u32))),
                "{key} shares another icon's texels"
            );
        }
        let on_art_pages = placed.iter().filter(|(page, _)| *page == ART_PAGE).count();
        assert_eq!(on_art_pages, count - SERVER_UI_PAGES);
    }
}

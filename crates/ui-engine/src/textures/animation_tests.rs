use {super::*, ui::IconRef};

fn strip(size: [u32; 2]) -> Vec<u8> {
    let mut pixels = image::RgbaImage::new(size[0], size[1]);
    for (x, _, pixel) in pixels.enumerate_pixels_mut() {
        *pixel = image::Rgba(if x % 8 < 4 { [255; 4] } else { [0; 4] });
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn animation_strip_waits_for_original_texels_instead_of_a_resized_preview() {
    let path = "textures/ui/test_strip";
    let assets = test_carrier();
    let mut set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::default());
    let mut atlas = ServerAtlas::new(&[(format!("{path}.png"), strip([640, 8]))], None, 1);
    atlas.require([path]);
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert!(
        textures.sprite(path).is_some(),
        "static images retain their preview"
    );
    assert!(
        textures.animation_sprite(path).is_none(),
        "resizing destroys frame columns"
    );

    set.set_full_res(HashMap::from([(
        path.into(),
        IconRef {
            color_mask: None,
            page: 7,
            uv: [0, 0, 640, 8],
            glint: false,
        },
    )]));
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert_eq!(
        textures.animation_sprite(path),
        Some((7, [0.0, 0.0, 640.0, 8.0]))
    );
}

#[test]
fn animation_with_native_atlas_pixels_does_not_wait_for_artwork() {
    let path = "textures/ui/test_strip";
    let assets = test_carrier();
    let set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::default());
    let mut atlas = ServerAtlas::new(&[(format!("{path}.png"), strip([32, 8]))], None, 1);
    atlas.require([path]);
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert_eq!(textures.animation_sprite(path), textures.sprite(path));
    assert!(textures.animation_sprite(path).is_some());
}

#[test]
fn animation_larger_than_an_art_page_still_draws_its_settled_artwork() {
    let path = "textures/ui/test_strip";
    let assets = test_carrier();
    let mut set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::default());
    let mut atlas = ServerAtlas::new(&[(format!("{path}.png"), strip([2048, 8]))], None, 1);
    atlas.require([path]);
    set.set_full_res(HashMap::from([(
        path.into(),
        IconRef {
            color_mask: None,
            page: 7,
            uv: [0, 0, 1022, 3],
            glint: false,
        },
    )]));
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert_eq!(
        textures.animation_sprite(path),
        Some((7, [0.0, 0.0, 1022.0, 3.0]))
    );
}

/// A download whose state the test sets.
struct Download(Mutex<crate::sources::RemoteImage>);

impl RemoteSource for Download {
    fn state(&self, _: &str) -> crate::sources::RemoteImage {
        self.0.lock().unwrap().clone()
    }
}

#[test]
fn image_loads_until_its_decode_settles() {
    let path = "textures/ui/test_strip";
    let whole = strip([32, 8]);
    let data = whole.windows(4).position(|tag| tag == b"IDAT").unwrap();
    let truncated = whole[..data + 6].to_vec();
    let assets = test_carrier();
    let set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
    // No page has room for an image in an atlas without pages.
    for (bytes, pages, drawn) in [
        (whole.clone(), 1, true),
        (truncated, 1, false),
        (whole, 0, false),
    ] {
        let mut atlas = ServerAtlas::new(&[(format!("{path}.png"), bytes)], None, pages)
            .with_image_work(ImageWork::inline());
        let loading = |atlas: &ServerAtlas| {
            let textures = Textures {
                assets: &assets,
                set: &set,
                atlas,
                images: None,
            };
            (textures.loading(path), textures.sprite(path).is_some())
        };
        assert_eq!(loading(&atlas), (true, false), "nothing decoded it yet");
        atlas.require([path]);
        assert_eq!(loading(&atlas), (false, drawn));
    }
}

#[test]
fn absent_images_and_failed_downloads_are_not_loading() {
    use crate::sources::RemoteImage;
    let url = "https://example.invalid/art.png";
    let assets = test_carrier();
    let set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
    let download = Arc::new(Download(Mutex::new(RemoteImage::Loading)));
    let atlas = ServerAtlas::new(&[], None, 1).with_fallbacks(None, Some(download.clone()));
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    assert!(!textures.loading("textures/ui/absent"));
    assert!(textures.loading(url));
    *download.0.lock().unwrap() = RemoteImage::Failed;
    assert!(!textures.loading(url));
}

use super::*;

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

/// A strip too large for a shared page animates from its own slot; the small copy a package
/// screen's atlas packs instead would merge its frames.
#[test]
fn animation_strip_draws_from_original_texels_never_a_resized_copy() {
    let path = "textures/ui/test_strip";
    let assets = test_carrier();
    let set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
    for (slots, size) in [(false, [256.0, 3.0]), (true, [640.0, 8.0])] {
        let mut atlas = ServerAtlas::new(&[(format!("{path}.png"), strip([640, 8]))], None, 1)
            .with_native_sheets(slots)
            .with_image_work(ImageWork::inline());
        atlas.require([path]);
        let textures = Textures {
            assets: &assets,
            set: &set,
            atlas: &atlas,
            images: None,
        };
        let sprite = textures.sprite(path).expect("static images always draw");
        assert_eq!(sprite.1[2..], size);
        assert_eq!(textures.animation_sprite(path), slots.then_some(sprite));
    }
}

/// A strip shrunk into a smaller slot would blend neighbouring frames, so it does not animate.
#[test]
fn animation_strip_never_draws_from_a_shrunk_slot() {
    let assets = test_carrier();
    let set = TextureSet::new(0, Arc::new(NoDownloads), ImageWork::inline());
    let largest = render_model::UI_SERVER_IMAGE_GROUPS.last().unwrap();
    let side = largest.image_side;
    let paths: Vec<_> = (0..=largest.slots().len())
        .map(|index| format!("textures/ui/test_strip{index}"))
        .collect();
    let files: Vec<_> = paths
        .iter()
        .map(|path| (format!("{path}.png"), strip([side, 8])))
        .collect();
    let mut atlas = ServerAtlas::new(&files, None, 1)
        .with_native_sheets(true)
        .with_image_work(ImageWork::inline());
    atlas.require(paths.iter().map(String::as_str));
    let textures = Textures {
        assets: &assets,
        set: &set,
        atlas: &atlas,
        images: None,
    };
    let (shrunk, full) = paths.split_last().unwrap();
    for path in full {
        assert!(textures.animation_sprite(path).is_some(), "{path}");
    }
    let sprite = textures.sprite(shrunk).expect("static images always draw");
    assert!(sprite.1[2] < side as f32);
    assert_eq!(textures.animation_sprite(shrunk), None);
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

use super::*;
use std::sync::Arc;

/// Builds a synthetic selection without game assets.
fn selection(width: u32, height: u32) -> LocalPlayerSkin {
    let mut skin = LocalPlayerSkin::generated_default("fixture");
    skin.default_fallback = false;
    skin.width = width;
    skin.height = height;
    skin.rgba8 = vec![75; (width * height * 4) as usize].into();
    skin
}

/// Decodes the actual payload a profile would receive.
fn decode(skin: CinnabarProfileSkin) -> image::RgbaImage {
    let png = STANDARD.decode(skin.png_base64).unwrap();
    assert!(png.len() <= CINNABAR_PROFILE_SKIN_MAX_BYTES);
    image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .to_rgba8()
}

#[test]
fn profile_skin_preserves_native_pixels_and_deduplicates_content() {
    for (width, height) in [(64, 32), (64, 64), (128, 128)] {
        let mut local = selection(width, height);
        let mut sync = ProfileSkinSync::default();
        let skin = sync.changed(&local).unwrap();
        assert!(!skin.slim);
        let decoded = decode(skin);
        assert_eq!(decoded.dimensions(), (width, height));
        assert_eq!(decoded.as_raw().as_slice(), &*local.rgba8);
        local.rgba8 = local.rgba8.to_vec().into();
        assert!(sync.changed(&local).is_none());
        local.skin_model = SkinModel::Slim;
        assert!(sync.changed(&local).unwrap().slim);
        local.rgba8 = vec![43; local.rgba8.len()].into();
        assert_eq!(
            decode(sync.changed(&local).unwrap()).get_pixel(0, 0).0,
            [43; 4]
        );
    }
}

/// Generates deterministic, poorly compressible pixels.
fn noise(len: usize) -> Vec<u8> {
    let mut state = 1u32;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as u8
        })
        .collect()
}

#[test]
fn profile_skin_downscales_only_oversized_hd_pngs() {
    let mut local = selection(128, 128);
    let mut pixels = noise(local.rgba8.len());
    for y in (0..128).step_by(2) {
        for x in (0..128).step_by(2) {
            let start = (y * 128 + x) * 4;
            pixels[start..start + 4].copy_from_slice(&[x as u8, y as u8, 1, 255]);
        }
    }
    assert!(encode(&pixels, 128, 128).unwrap().len() > CINNABAR_PROFILE_SKIN_MAX_BYTES);
    local.rgba8 = pixels.into();
    let image = decode(ProfileSkinSync::default().changed(&local).unwrap());
    assert_eq!(image.dimensions(), (64, 64));
    for (x, y, pixel) in image.enumerate_pixels() {
        assert_eq!(pixel.0, [(x * 2) as u8, (y * 2) as u8, 1, 255]);
    }
    for size in [64, 128] {
        let mut local = selection(size, size);
        local.rgba8 = noise(local.rgba8.len()).into();
        assert!(ProfileSkinSync::default().changed(&local).is_none());
    }
}

#[test]
fn profile_skin_skips_fallback_geometry_and_invalid_rasters() {
    let mut sync = ProfileSkinSync::default();
    assert!(
        sync.changed(&LocalPlayerSkin::generated_default("fixture"))
            .is_none()
    );
    assert!(sync.changed(&selection(128, 64)).is_none());
    let mut local = selection(64, 64);
    local.geometry = Some(Arc::new(render_api::SkinGeometrySource {
        resource_patch: "{}".into(),
        geometry_data: "{}".into(),
        animations: Arc::default(),
    }));
    // Catalog imports attach built-in classic/slim geometry and must still sync.
    assert!(sync.changed(&local).is_some());
    local.skin_model = SkinModel::Custom;
    assert!(sync.changed(&local).is_none());
    local.skin_model = SkinModel::Classic;
    local.geometry = None;
    local.rgba8 = vec![0; 8].into();
    assert!(sync.changed(&local).is_none());
}

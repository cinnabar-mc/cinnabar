//! Bounded numbered sky textures from the admitted resource stack.

use assets::texture::policy::{MAX_IMAGE_BYTES, device_policy, rgba8_bytes};
use assets::{PackSkybox, SkyboxDimension, SkyboxFace};
use image::{ImageReader, Limits};
use pack_compile_input::texture_path::{IMAGE_EXTENSIONS, detect_image_format};
use resource_pack::{LayeredPackView, MAX_FILE_BYTES};
use std::io::Cursor;

/// Resolves each face independently so upper packs can replace individual images.
pub fn prepare_pack_skyboxes(view: &LayeredPackView) -> [PackSkybox; SkyboxDimension::ALL.len()] {
    SkyboxDimension::ALL.map(|dimension| PackSkybox {
        faces: std::array::from_fn(|face| {
            let path = format!("{}{face}", dimension.texture_prefix());
            load_face(view, &path)
        }),
    })
}

/// Chooses the highest pack, then its first image extension; an invalid winner stays absent.
fn load_face(view: &LayeredPackView, path: &str) -> Option<SkyboxFace> {
    let candidates = IMAGE_EXTENSIONS
        .into_iter()
        .map(|(extension, _)| (extension, true))
        .chain([("hdr", false), ("ktx", false)])
        .map(|(extension, supported)| {
            let path = format!("{path}.{extension}");
            view.track_file(&path, MAX_FILE_BYTES);
            (path, supported)
        })
        .collect::<Vec<_>>();
    for pack in view.stack().packs().iter().rev() {
        for (path, supported) in &candidates {
            if let Some(bytes) = pack.read_shared(path, MAX_FILE_BYTES).ok()? {
                return if *supported {
                    decode_face(&bytes)
                } else {
                    None
                };
            }
        }
    }
    None
}

/// Fits large faces to the device and retained pixel budget before expanding to RGBA8.
fn decode_face(bytes: &[u8]) -> Option<SkyboxFace> {
    let policy = device_policy();
    let mut limits = Limits::default();
    limits.max_alloc = Some(policy.decode_bytes());
    let mut reader = ImageReader::with_format(Cursor::new(bytes), detect_image_format(bytes));
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    let mut side = policy.max_side();
    if rgba8_bytes(image.width(), image.height())? > MAX_IMAGE_BYTES {
        side = side.min((MAX_IMAGE_BYTES / 4).isqrt() as u32);
    }
    if image.width().max(image.height()) > side {
        image = image.thumbnail(side, side);
    }
    let (width, height) = (image.width(), image.height());
    policy.source_bytes(width, height, false)?;
    Some(SkyboxFace {
        width,
        height,
        rgba8: image.into_rgba8().into_raw().into_boxed_slice(),
    })
}

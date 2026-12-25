//! Texture sidecar metadata: the `textures/ui/<name>.json` companion that gives a
//! sprite its native `base_size` and, when present, its nine-slice insets. Parsed
//! here so both layout (natural size) and emit (nine-slice split) share one model.
//! The sidecar bytes are Mojang DATA read from `.local`; nothing is committed.

use serde_json::Value;

/// Nine-slice insets in source pixels: the fixed border widths held to a 1:1 scale.
/// A zero inset collapses that border, letting the neighbouring region stretch to
/// the edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NineSlice {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

/// A sprite's pixel size, its sidecar `base_size` (the unit nine-slice insets
/// are in) and any nine-slice split.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureMeta {
    pub base_size: [f64; 2],
    pub nineslice: Option<NineSlice>,
    /// The image's size in texels, the space `uv`/`uv_size` address.
    pub pixels: [f64; 2],
}

impl TextureMeta {
    /// A plain texture of `pixels` texels with no sidecar.
    pub fn plain(pixels: [f64; 2]) -> Self {
        Self {
            base_size: pixels,
            nineslice: None,
            pixels,
        }
    }
}

/// Resolves a `texture` path to its sidecar metadata (base size, nine-slice). The
/// atlas is bound later; only the metadata is needed to size and slice a sprite.
pub trait TextureSource {
    fn texture(&self, path: &str) -> Option<TextureMeta>;

    /// Changes when metadata or its source namespace changes; immutable providers may keep zero.
    fn metadata_revision(&self) -> u64 {
        0
    }

    /// An aseprite sheet's sidecar, for `aseprite_flip_book`.
    fn aseprite_sheet(&self, _path: &str) -> Option<std::sync::Arc<AsepriteSheet>> {
        None
    }

    /// Whether the image at `path` is still on its way; a missing or failed one is not.
    fn loading(&self, _path: &str) -> bool {
        false
    }
}

/// Parse a sidecar JSON value; `pixels` is left at the sidecar's `base_size`
/// for the caller to replace with the image's real size. An unusable `base_size`
/// reads zero, which nine-slicing treats as the source region's size.
pub fn parse_texture_meta(value: &Value) -> Option<TextureMeta> {
    let object = value.as_object()?;
    let base_size = object
        .get("base_size")
        .and_then(read_size)
        .unwrap_or([0.0, 0.0]);
    let nineslice = object.get("nineslice_size").and_then(parse_nineslice);
    if base_size == [0.0, 0.0] && nineslice.is_none() {
        return None;
    }
    Some(TextureMeta {
        base_size,
        nineslice,
        pixels: base_size,
    })
}

/// One aseprite frame: its sheet position and duration in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AsepriteFrame {
    pub x: i64,
    pub y: i64,
    pub duration_ms: i64,
}

/// An aseprite sheet's timeline and the sheet size its sidecar was authored for.
#[derive(Clone, Debug, PartialEq)]
pub struct AsepriteSheet {
    pub frames: Vec<AsepriteFrame>,
    /// `meta.size`; an axis without a usable value is zero.
    pub size: [f32; 2],
}

/// An aseprite sheet sidecar: its `frames` in order and its `meta.size`.
pub fn parse_aseprite_sheet(value: &Value) -> Option<AsepriteSheet> {
    let frames = value.get("frames")?.as_array()?;
    let frames = frames
        .iter()
        .map(|frame| {
            let rect = frame.get("frame")?;
            Some(AsepriteFrame {
                x: rect.get("x")?.as_i64()?,
                y: rect.get("y")?.as_i64()?,
                duration_ms: frame.get("duration")?.as_i64()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let axis = |pointer: &str| {
        value
            .pointer(pointer)
            .and_then(Value::as_i64)
            .map_or(0.0, |size| size.max(0) as f32)
    };
    Some(AsepriteSheet {
        frames,
        size: [axis("/meta/size/w"), axis("/meta/size/h")],
    })
}

/// A scalar or four-edge `nineslice_size`.
pub(crate) fn parse_nineslice(value: &Value) -> Option<NineSlice> {
    match value {
        Value::Number(number) => {
            let inset = number.as_f64()?;
            Some(NineSlice {
                left: inset,
                top: inset,
                right: inset,
                bottom: inset,
            })
        }
        Value::Array(items) if items.len() == 4 => {
            let read = |index: usize| items[index].as_f64();
            Some(NineSlice {
                left: read(0)?,
                top: read(1)?,
                right: read(2)?,
                bottom: read(3)?,
            })
        }
        _ => None,
    }
}

fn read_size(value: &Value) -> Option<[f64; 2]> {
    let items = value.as_array()?;
    if items.len() < 2 {
        return None;
    }
    Some([items[0].as_f64()?, items[1].as_f64()?])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scalar_nineslice_expands_to_four_equal_insets() {
        let meta =
            parse_texture_meta(&json!({ "nineslice_size": 4, "base_size": [16, 16] })).unwrap();
        assert_eq!(meta.base_size, [16.0, 16.0]);
        assert_eq!(
            meta.nineslice,
            Some(NineSlice {
                left: 4.0,
                top: 4.0,
                right: 4.0,
                bottom: 4.0,
            })
        );
    }

    #[test]
    fn array_nineslice_keeps_per_edge_insets() {
        let meta =
            parse_texture_meta(&json!({ "nineslice_size": [8, 23, 8, 8], "base_size": [18, 33] }))
                .unwrap();
        assert_eq!(
            meta.nineslice,
            Some(NineSlice {
                left: 8.0,
                top: 23.0,
                right: 8.0,
                bottom: 8.0,
            })
        );
    }

    #[test]
    fn plain_sprite_has_base_size_without_nineslice() {
        let meta = parse_texture_meta(&json!({ "base_size": [64, 64] })).unwrap();
        assert!(meta.nineslice.is_none());
    }

    #[test]
    fn unusable_base_size_keeps_its_independent_slice() {
        for base in [
            json!(60),
            json!(null),
            json!(false),
            json!({}),
            json!([]),
            json!([8]),
        ] {
            let meta = parse_texture_meta(&json!({
                "base_size": base,
                "nineslice_size": 1
            }))
            .unwrap();
            assert_eq!(meta.base_size, [0.0, 0.0]);
            assert_eq!(meta.nineslice.unwrap().left, 1.0);
        }
    }

    #[test]
    fn base_size_uses_the_first_two_array_elements() {
        let meta = parse_texture_meta(&json!({ "base_size": [9, 13, 99] })).unwrap();
        assert_eq!(meta.base_size, [9.0, 13.0]);
    }

    // A nine-slice sidecar without `base_size` keeps its slice.
    #[test]
    fn missing_base_size_keeps_the_slice() {
        let meta = parse_texture_meta(&json!({ "nineslice_size": 4 })).unwrap();
        assert_eq!(meta.base_size, [0.0, 0.0]);
        assert_eq!(meta.nineslice.map(|slice| slice.left), Some(4.0));
        assert!(parse_texture_meta(&json!({ "frames": [] })).is_none());
    }

    // An unusable `meta.size` axis reads zero and never costs the sheet its frames.
    #[test]
    fn aseprite_sheet_keeps_usable_authored_axes() {
        for (meta, size) in [
            (json!({ "size": { "w": 818, "h": 64 } }), [818.0, 64.0]),
            (json!({ "size": { "w": 0, "h": 64 } }), [0.0, 64.0]),
            (json!({ "size": { "w": 818, "h": -1 } }), [818.0, 0.0]),
            (json!({ "size": { "w": "818", "h": null } }), [0.0, 0.0]),
            (json!({ "size": { "h": 64 } }), [0.0, 64.0]),
            (json!({ "size": [818, 64] }), [0.0, 0.0]),
            (json!({}), [0.0, 0.0]),
            (json!(null), [0.0, 0.0]),
        ] {
            let sheet = parse_aseprite_sheet(&json!({
                "frames": [{ "frame": { "x": 8, "y": 4, "w": 8, "h": 8 }, "duration": 50 }],
                "meta": meta,
            }))
            .unwrap();
            assert_eq!(sheet.size, size, "{meta}");
            assert_eq!(
                sheet.frames,
                [AsepriteFrame {
                    x: 8,
                    y: 4,
                    duration_ms: 50,
                }]
            );
        }
        let bare = json!({ "frames": [{ "frame": { "x": 8, "y": 4 }, "duration": 50 }] });
        assert_eq!(parse_aseprite_sheet(&bare).unwrap().size, [0.0, 0.0]);
    }
}

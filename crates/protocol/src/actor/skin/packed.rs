//! Listed skins kept compressed until their player is drawn.

use std::{
    fmt,
    io::{Read, Write},
    sync::{Arc, Weak},
};

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use render_api::{
    CapeImage, SkinAnimation, SkinAnimationKind, SkinGeometrySource, SkinRgba8, StandardSkin,
};
use sha2::{Digest, Sha256};

/// One player's whole appearance, compressed. Clones share one allocation.
#[derive(Clone)]
pub struct PackedSkin(Arc<Packed>);

struct Packed {
    layout: Layout,
    unpacked_bytes: usize,
    /// Every section of `layout`, in order, as one deflate stream.
    stream: Box<[u8]>,
    /// SHA-256 of `stream`, so comparing skins reads neither stream.
    digest: [u8; 32],
}

/// Shapes of the compressed sections.
#[derive(PartialEq, Eq)]
struct Layout {
    size: [u32; 2],
    raster: usize,
    cape: Option<([u32; 2], usize)>,
    geometry: Option<GeometryLayout>,
}

#[derive(PartialEq, Eq)]
struct GeometryLayout {
    resource_patch: usize,
    geometry_data: usize,
    animations: Box<[AnimationLayout]>,
}

#[derive(PartialEq, Eq)]
struct AnimationLayout {
    kind: SkinAnimationKind,
    size: [u32; 2],
    bytes: usize,
    frames: u32,
    blinking: bool,
}

impl PackedSkin {
    /// Compresses `skin`; several milliseconds for the largest, so keep it off the frame thread.
    #[must_use]
    pub fn pack(skin: &StandardSkin) -> Self {
        let mut stream = DeflateEncoder::new(Vec::new(), Compression::fast());
        let mut unpacked_bytes = 0;
        let mut section = |bytes: &[u8]| {
            stream.write_all(bytes).expect("writing into a Vec");
            unpacked_bytes += bytes.len();
            bytes.len()
        };
        let layout = Layout {
            size: [skin.width, skin.height],
            raster: section(&skin.rgba8),
            cape: skin
                .cape
                .as_ref()
                .map(|cape| ([cape.width, cape.height], section(&cape.rgba8))),
            geometry: skin.geometry.as_ref().map(|source| GeometryLayout {
                resource_patch: section(source.resource_patch.as_bytes()),
                geometry_data: section(source.geometry_data.as_bytes()),
                animations: source
                    .animations
                    .iter()
                    .map(|image| AnimationLayout {
                        kind: image.kind,
                        size: [image.width, image.height],
                        bytes: section(&image.rgba8),
                        frames: image.frames,
                        blinking: image.blinking,
                    })
                    .collect(),
            }),
        };
        let stream: Box<[u8]> = stream.finish().expect("writing into a Vec").into();
        Self(Arc::new(Packed {
            layout,
            unpacked_bytes,
            digest: Sha256::digest(&stream).into(),
            stream,
        }))
    }

    /// Restores the packed appearance, as costly as [`Self::pack`] is.
    #[must_use]
    pub fn unpack(&self) -> StandardSkin {
        let mut stream = DeflateDecoder::new(&*self.0.stream);
        let mut section = |bytes: usize| {
            let mut unpacked = vec![0; bytes];
            stream
                .read_exact(&mut unpacked)
                .expect("the stream holds every packed section");
            unpacked
        };
        let layout = &self.0.layout;
        let [width, height] = layout.size;
        StandardSkin {
            width,
            height,
            rgba8: SkinRgba8::from(section(layout.raster)),
            cape: layout.cape.map(|([width, height], bytes)| CapeImage {
                width,
                height,
                rgba8: section(bytes).into(),
            }),
            geometry: layout.geometry.as_ref().map(|layout| {
                let mut text = |bytes| -> Arc<str> {
                    String::from_utf8(section(bytes))
                        .expect("packed from a string")
                        .into()
                };
                Arc::new(SkinGeometrySource {
                    resource_patch: text(layout.resource_patch),
                    geometry_data: text(layout.geometry_data),
                    animations: layout
                        .animations
                        .iter()
                        .map(|image| SkinAnimation {
                            kind: image.kind,
                            width: image.size[0],
                            height: image.size[1],
                            rgba8: section(image.bytes).into(),
                            frames: image.frames,
                            blinking: image.blinking,
                        })
                        .collect(),
                })
            }),
        }
    }

    /// Bytes this skin keeps allocated while packed.
    #[must_use]
    pub fn packed_bytes(&self) -> usize {
        let animations = (self.0.layout.geometry.as_ref())
            .map_or(0, |geometry| size_of_val(&*geometry.animations));
        size_of::<Packed>() + animations + self.0.stream.len()
    }

    /// Bytes [`Self::unpack`] allocates.
    #[must_use]
    pub fn unpacked_bytes(&self) -> usize {
        self.0.unpacked_bytes
    }

    /// This skin's identity, which keeps none of its bytes.
    #[must_use]
    pub fn id(&self) -> PackedSkinId {
        PackedSkinId(Arc::downgrade(&self.0))
    }

    /// Whether both are clones of one packed skin.
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Names one packed skin without keeping it; the reserved address can name no other.
#[derive(Clone)]
pub struct PackedSkinId(Weak<Packed>);

impl PackedSkinId {
    /// Whether `skin` is a clone of the named skin.
    #[must_use]
    pub fn names(&self, skin: &PackedSkin) -> bool {
        self.0.as_ptr() == Arc::as_ptr(&skin.0)
    }

    /// Whether any clone of the named skin is still held.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.0.strong_count() > 0
    }
}

impl fmt::Debug for PackedSkinId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "PackedSkinId({:p})", self.0.as_ptr())
    }
}

/// Equal skins pack to equal bytes, so neither is unpacked. Servers list unchanged players again
/// by the hundred, so this stays independent of the skins' sizes.
impl PartialEq for PackedSkin {
    fn eq(&self, other: &Self) -> bool {
        self.ptr_eq(other)
            || (self.0.digest == other.0.digest
                && self.0.unpacked_bytes == other.0.unpacked_bytes
                && self.0.layout == other.0.layout)
    }
}

impl Eq for PackedSkin {}

impl fmt::Debug for PackedSkin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PackedSkin")
            .field("size", &self.0.layout.size)
            .field("packed_bytes", &self.packed_bytes())
            .field("unpacked_bytes", &self.unpacked_bytes())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A skin using every section, with recognisable bytes in each.
    fn full_skin() -> StandardSkin {
        let image = |kind, value, frames, blinking| SkinAnimation {
            kind,
            width: 8,
            height: 16,
            rgba8: vec![value; 8 * 16 * 4].into(),
            frames,
            blinking,
        };
        StandardSkin {
            width: 64,
            height: 64,
            rgba8: (0..64 * 64 * 4)
                .map(|at| at as u8)
                .collect::<Vec<_>>()
                .into(),
            cape: Some(CapeImage {
                width: 64,
                height: 32,
                rgba8: vec![9; 64 * 32 * 4].into(),
            }),
            geometry: Some(Arc::new(SkinGeometrySource {
                resource_patch: "pâtch".into(),
                geometry_data: "model".into(),
                animations: Arc::from([
                    image(SkinAnimationKind::Face, 3, 2, true),
                    image(SkinAnimationKind::Body128, 4, 1, false),
                ]),
            })),
        }
    }

    #[test]
    fn unpacking_restores_every_section() {
        let skin = full_skin();
        let packed = PackedSkin::pack(&skin);
        let unpacked = packed.unpack();
        assert_eq!(unpacked, skin);
        assert_eq!(unpacked.rgba8[..], skin.rgba8[..]);
        let cape = skin.cape.as_ref().unwrap().rgba8.len();
        let geometry = skin.geometry.as_ref().unwrap().byte_len();
        assert_eq!(packed.unpacked_bytes(), skin.rgba8.len() + cape + geometry);
        let bare = StandardSkin {
            cape: None,
            geometry: None,
            ..skin
        };
        assert_eq!(PackedSkin::pack(&bare).unpack(), bare);
    }

    #[test]
    fn equal_skins_pack_equal_and_changed_ones_differ() {
        let skin = full_skin();
        let packed = PackedSkin::pack(&skin);
        let resent = PackedSkin::pack(&skin);
        assert!(packed == resent && !packed.ptr_eq(&resent));
        let caped = StandardSkin { cape: None, ..skin };
        assert_ne!(packed, PackedSkin::pack(&caped));
    }
}

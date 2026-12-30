//! Reads HUD images, sidecars and animation frames on the reload worker before first use.

use std::collections::{BTreeMap, BTreeSet};

use json_ui::TextureMeta;

use super::frame_sidecars::{FrameSidecars, Frames};
use super::{IMAGE_EXTENSIONS, PackTextures, ServerAtlas, Source};

/// First-use reads of named pack textures, as the atlas makes them.
#[derive(Default)]
pub struct PrereadTextures {
    images: BTreeMap<String, Option<Source>>,
    blank: BTreeSet<String>,
    sidecars: BTreeMap<String, Option<TextureMeta>>,
    /// Animation frames the pack itself has; a miss still falls back to the local vanilla pack.
    frames: BTreeMap<String, Frames>,
}

impl std::fmt::Debug for PrereadTextures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PrereadTextures")
            .field("images", &self.images.len())
            .field("sidecars", &self.sidecars.len())
            .field("frames", &self.frames.len())
            .finish()
    }
}

impl PrereadTextures {
    /// Keeps known-transparent artwork from showing the carrier while its pixels load.
    pub fn with_blank_images(mut self, keys: impl IntoIterator<Item = String>) -> Self {
        self.blank.extend(keys);
        self
    }

    /// Reads `keys` from `view` under the spelling an atlas over it looks up on first use.
    pub fn read(view: &resource_pack::LayeredPackView, keys: &BTreeSet<String>) -> Self {
        let keys: BTreeSet<&str> = keys
            .iter()
            .map(|key| super::gui_sheet::canonical_key(key))
            .collect();
        let pack = PackTextures::index(view.clone());
        let frames = FrameSidecars::new(&[], Some(view.clone()));
        let mut images: BTreeMap<String, Option<Source>> = keys
            .iter()
            .map(|&key| (key.to_owned(), pack.read_image(key)))
            .collect();
        if pack.images.contains_key(super::gui_sheet::KEY)
            && keys.iter().any(|key| {
                assets::HudTextureRole::is_hotbar_texture_key(key)
                    && !pack.images.contains_key(*key)
            })
        {
            images
                .entry(super::gui_sheet::KEY.to_owned())
                .or_insert_with(|| pack.read_image(super::gui_sheet::KEY));
        }
        Self {
            images,
            blank: BTreeSet::new(),
            sidecars: keys
                .iter()
                .map(|&key| (key.to_owned(), pack.sidecar(key)))
                .collect(),
            frames: keys
                .iter()
                .filter_map(|&key| Some((key.to_owned(), frames.get(key, true)?)))
                .collect(),
        }
    }
}

/// Whether the pack image an atlas over `view` draws for `key` has no visible pixel. False when
/// no pack has one or it cannot be decoded, as the atlas then draws the vanilla image, and when
/// the topmost readable file is large enough that the atlas may pass over it for a lower pack's.
pub fn draws_nothing(view: &resource_pack::LayeredPackView, key: &str) -> bool {
    IMAGE_EXTENSIONS
        .iter()
        .map(|extension| format!("{key}{extension}"))
        // Reads ignore case, but the atlas only finds images stored under this exact name.
        .find(|path| view.list(path).contains(&path.as_str()))
        .and_then(|path| {
            view.layers()
                .rev()
                .find_map(|layer| {
                    match layer.read_file_with_limit(&path, resource_pack::MAX_INLINE_TEXTURE_BYTES)
                    {
                        Err(resource_pack::AdmissionError::FileTooLarge) => Some(None),
                        copy => copy.ok().flatten().map(Some),
                    }
                })
                .flatten()
        })
        .and_then(|bytes| super::source(bytes.into()))
        .and_then(|source| super::decode(&source.bytes, source.size))
        .is_some_and(|pixels| pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0))
}

impl ServerAtlas {
    /// Names images a worker found to have no visible pixel. One draws nothing until it is
    /// resident, where another shows the carrier's image.
    pub fn with_blank_images(mut self, keys: impl IntoIterator<Item = String>) -> Self {
        self.blank.extend(keys);
        self
    }

    /// Whether `key` is known to have no visible pixel.
    pub(crate) fn is_blank(&self, key: &str) -> bool {
        self.blank.contains(key)
    }

    /// Starts from the reads a worker already made over this atlas's pack stack.
    pub fn with_preread(mut self, preread: Option<&PrereadTextures>) -> Self {
        let Some(preread) = preread else {
            return self;
        };
        if let Some(pack) = &self.pack {
            pack.loaded.borrow_mut().extend(
                preread
                    .images
                    .iter()
                    .map(|(key, source)| (key.clone(), source.clone())),
            );
            pack.loaded_sidecars.borrow_mut().extend(
                preread
                    .sidecars
                    .iter()
                    .map(|(key, sidecar)| (key.clone(), *sidecar)),
            );
        }
        self.blank.extend(preread.blank.iter().cloned());
        self.frames.seed(&preread.frames);
        self
    }
}

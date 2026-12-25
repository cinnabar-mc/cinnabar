//! Texture lookups kept across paints: a path keeps where it draws from until the texture revision
//! or the carrier it resolved against changes.

use std::{collections::HashMap, sync::MutexGuard};

use super::{TextureRevision, Textures, texture_key};
use crate::sources::is_remote;

/// Paths kept at once; a screen draws far fewer, and a fuller map starts again.
const MAX_PATHS: usize = 2048;

/// What one path resolved to.
#[derive(Clone, Copy)]
pub(super) struct Resolution {
    /// Whether it draws from a native sheet.
    pub(super) native: bool,
    /// The page and pixel rect it draws from; `None` once no source has it.
    pub(super) sprite: Option<(u16, [f32; 4])>,
}

/// Settled resolutions by path, all under one `stamp`.
#[derive(Default)]
pub(super) struct Resolutions {
    /// The texture revision and the carrier's address.
    stamp: Option<(TextureRevision, usize)>,
    paths: HashMap<Box<str>, Resolution>,
    /// Paths looked up in the sources rather than found here.
    #[cfg(test)]
    lookups: usize,
}

impl Resolutions {
    fn insert(&mut self, path: &str, found: Resolution) {
        if self.paths.len() >= MAX_PATHS {
            self.paths.clear();
        }
        self.paths.insert(path.into(), found);
    }
}

impl Textures<'_> {
    /// The resolutions standing for these sources; `None` for a path they do not cover: caller
    /// artwork is not stamped, and a download settles without a new revision.
    fn resolutions(&self, path: &str) -> Option<MutexGuard<'_, Resolutions>> {
        if self.images.is_some() || is_remote(path) {
            return None;
        }
        let stamp = Some((
            self.set.revision(self.atlas),
            std::ptr::from_ref(self.assets).addr(),
        ));
        let mut known = self
            .set
            .resolved
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if known.stamp != stamp {
            known.paths.clear();
            known.stamp = stamp;
        }
        Some(known)
    }

    /// What `path` resolves to, looked up at most once per revision after it settles; `None` for
    /// a path only a full lookup answers.
    pub(super) fn resolved(&self, path: &str) -> Option<Resolution> {
        let mut known = self.resolutions(path)?;
        if let Some(found) = known.paths.get(path) {
            return Some(*found);
        }
        #[cfg(test)]
        {
            known.lookups += 1;
        }
        let native = self.find_native_sheet(path);
        let found = Resolution {
            native,
            sprite: self.find_sprite(path, native),
        };
        // An undrawn path may still be loading, and asking again keeps its read requested.
        if found.sprite.is_some() && (!native || self.atlas.native_sheet_ready(texture_key(path))) {
            known.insert(path, found);
        }
        Some(found)
    }

    /// Whether `path` already settled as held by no source.
    pub(super) fn known_missing(&self, path: &str) -> bool {
        self.resolutions(path).is_some_and(|known| {
            known
                .paths
                .get(path)
                .is_some_and(|found| found.sprite.is_none())
        })
    }

    /// Keeps `path`, which no source has, unless it draws anyway or a source is still being read.
    pub(super) fn remember_missing(&self, path: &str) {
        let Some(mut known) = self.resolutions(path) else {
            return;
        };
        if self.admits(path)
            && self.find_sprite(path, false).is_none()
            && !self.atlas.image_loading(texture_key(path))
        {
            known.insert(
                path,
                Resolution {
                    native: false,
                    sprite: None,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests;

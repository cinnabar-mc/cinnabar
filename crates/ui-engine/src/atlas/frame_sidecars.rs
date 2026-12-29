//! Immutable animation timelines, retained independently from image residency.

use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

use json_ui::{AsepriteSheet, parse_aseprite_sheet};

use {
    super::{MAX_EXTRA, VANILLA_IN_PACKAGE},
    crate::sources::LocalPack,
    resource_pack::MAX_INLINE_TEXTURE_BYTES,
};

pub(super) type Frames = Arc<AsepriteSheet>;

#[derive(Default)]
pub(super) struct FrameSidecars {
    inline: BTreeMap<String, Frames>,
    pack: Option<resource_pack::LayeredPackView>,
    vanilla: Option<Arc<dyn LocalPack>>,
    loaded: RefCell<BTreeMap<String, Option<Frames>>>,
    local_loaded: RefCell<BTreeMap<String, Option<Frames>>>,
}

impl FrameSidecars {
    pub(super) fn new(
        files: &[(String, Vec<u8>)],
        pack: Option<resource_pack::LayeredPackView>,
    ) -> Self {
        Self {
            inline: files
                .iter()
                .filter_map(|(path, bytes)| {
                    let key = super::gui_sheet::canonical_key(path.strip_suffix(".json")?);
                    Some((key.to_owned(), parse(bytes)?))
                })
                .collect(),
            pack,
            ..Self::default()
        }
    }

    pub(super) fn set_vanilla(&mut self, vanilla: Option<Arc<dyn LocalPack>>) {
        let same = match (&self.vanilla, &vanilla) {
            (Some(current), Some(next)) => Arc::ptr_eq(current, next),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.vanilla = vanilla;
            self.loaded.get_mut().clear();
            self.local_loaded.get_mut().clear();
        }
    }

    /// Starts from frames a worker already read from this stack's pack.
    pub(super) fn seed(&mut self, frames: &BTreeMap<String, Frames>) {
        self.loaded.get_mut().extend(
            frames
                .iter()
                .map(|(key, frames)| (key.clone(), Some(Arc::clone(frames)))),
        );
    }

    pub(super) fn clear_loaded(&mut self) {
        self.loaded.get_mut().clear();
    }

    pub(super) fn get(&self, key: &str, allow_pack: bool) -> Option<Frames> {
        if !allow_pack {
            return Self::cache_lookup(&self.local_loaded, key, || self.local(key));
        }
        if let Some(frames) = self.inline.get(key) {
            return Some(Arc::clone(frames));
        }
        Self::cache_lookup(&self.loaded, key, || {
            self.pack
                .as_ref()
                .and_then(|pack| pack.read_capped(&format!("{key}.json"), MAX_INLINE_TEXTURE_BYTES))
                .and_then(|bytes| parse(&bytes))
                .or_else(|| self.local(key))
        })
    }

    fn cache_lookup(
        cache: &RefCell<BTreeMap<String, Option<Frames>>>,
        key: &str,
        load: impl FnOnce() -> Option<Frames>,
    ) -> Option<Frames> {
        if let Some(frames) = cache.borrow().get(key) {
            return frames.clone();
        }
        let found = load();
        let mut entries = cache.borrow_mut();
        if entries.len() >= MAX_EXTRA {
            entries.pop_first();
        }
        entries.insert(key.to_owned(), found.clone());
        found
    }

    fn local(&self, key: &str) -> Option<Frames> {
        let relative = key.strip_prefix(VANILLA_IN_PACKAGE).unwrap_or(key);
        (key.starts_with("textures/") || relative != key).then_some(())?;
        let root = self.vanilla.as_ref()?;
        let path = format!("{relative}.json");
        (root.file_size(&path)? <= MAX_INLINE_TEXTURE_BYTES).then_some(())?;
        parse(&root.read(&path, MAX_INLINE_TEXTURE_BYTES)?)
    }
}

fn parse(bytes: &[u8]) -> Option<Frames> {
    (bytes.len() as u64 <= MAX_INLINE_TEXTURE_BYTES).then_some(())?;
    let text = pack_json::normalize_jsonc(bytes)?;
    let sheet = parse_aseprite_sheet(&serde_json::from_slice(&text).ok()?)?;
    let total = sheet.frames.iter().try_fold(0_i64, |sum, frame| {
        (frame.x >= 0 && frame.y >= 0 && frame.duration_ms > 0).then_some(())?;
        sum.checked_add(frame.duration_ms)
    })?;
    (total > 0).then(|| Arc::new(sheet))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_timeline_reads_share_storage() {
        let frames = FrameSidecars::new(
            &[(
                "textures/ui/noise.json".into(),
                br#"{"frames":[{"frame":{"x":8,"y":0},"duration":50}]}"#.to_vec(),
            )],
            None,
        );
        let first = frames.get("textures/ui/noise", true).unwrap();
        assert!(Arc::ptr_eq(
            &first,
            &frames.get("textures/ui/noise", true).unwrap()
        ));
    }

    #[test]
    fn invalid_timelines_remain_unavailable() {
        for bytes in [
            br#"{"frames":[]}"#.as_slice(),
            br#"{"frames":[{"frame":{"x":0,"y":0},"duration":0}]}"#,
            br#"{"frames":[{"frame":{"x":0,"y":0},"duration":-1}]}"#,
            br#"{"frames":[{"frame":{"x":0,"y":0},"duration":9223372036854775807},{"frame":{"x":0,"y":0},"duration":1}]}"#,
        ] {
            assert!(parse(bytes).is_none());
        }
    }

    #[test]
    fn disabled_pack_lookup_caches_local_hits_and_misses_until_vanilla_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingVanilla {
            reads: AtomicUsize,
            present: bool,
        }

        impl LocalPack for CountingVanilla {
            fn file_size(&self, path: &str) -> Option<u64> {
                (self.present && path == "textures/ui/hotbar_0.json").then_some(64)
            }

            fn read(&self, path: &str, _: u64) -> Option<Vec<u8>> {
                if self.present && path == "textures/ui/hotbar_0.json" {
                    self.reads.fetch_add(1, Ordering::Relaxed);
                    Some(br#"{"frames":[{"frame":{"x":0,"y":0},"duration":40}]}"#.to_vec())
                } else {
                    self.reads.fetch_add(1, Ordering::Relaxed);
                    None
                }
            }
        }

        let mut frames = FrameSidecars::new(
            &[(
                "textures/ui/hotbar_0.json".into(),
                br#"{"frames":[{"frame":{"x":12,"y":0},"duration":90}]}"#.to_vec(),
            )],
            None,
        );
        let v1 = Arc::new(CountingVanilla {
            reads: AtomicUsize::new(0),
            present: true,
        });
        frames.set_vanilla(Some(v1.clone()));

        let hit = frames.get("textures/ui/hotbar_0", false).unwrap();
        assert_eq!(hit.frames[0].x, 0);
        assert!(frames.get("textures/ui/hotbar_0", false).is_some());
        assert_eq!(v1.reads.load(Ordering::Relaxed), 1);

        // Missing vanilla key caches `None` without repeated reads and does not leak into pack cache.
        assert!(frames.get("textures/ui/hotbar_1", false).is_none());
        assert!(frames.get("textures/ui/hotbar_1", false).is_none());
        assert_eq!(v1.reads.load(Ordering::Relaxed), 1);
        assert!(frames.loaded.borrow().is_empty());

        // Pack frames remain untouched and selectable when allow_pack becomes true.
        let pack_hit = frames.get("textures/ui/hotbar_0", true).unwrap();
        assert_eq!(pack_hit.frames[0].x, 12);

        // Changing vanilla source invalidates local cache.
        let v2 = Arc::new(CountingVanilla {
            reads: AtomicUsize::new(0),
            present: false,
        });
        frames.set_vanilla(Some(v2));
        assert!(frames.get("textures/ui/hotbar_0", false).is_none());
    }
}

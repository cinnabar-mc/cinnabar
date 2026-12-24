//! Worker preparation of the initial server UI catalog against its exact carrier.

use client_ui::ui_runtime::presentation::ServerUiPack;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

#[derive(bevy::prelude::Resource, Clone)]
pub struct PackUiCatalog(pub Arc<json_ui::Catalog>);

/// Pairs remembered at once: the stacks a session can return to and the player's own packs, which
/// compile between a transfer's two servers.
const REMEMBERED: usize = 4;

/// Weak, so leaving a server releases its archive stack instead of the cache pinning it.
struct Cached {
    source: Weak<ServerUiPack>,
    base: Weak<json_ui::Catalog>,
    prepared: Weak<ServerUiPack>,
}

/// Remembered pairs, oldest first.
#[derive(Default)]
struct CatalogCache(Mutex<Vec<Cached>>);

impl CatalogCache {
    /// Reuses a live catalog for identical source and base allocations, preparing a changed pair.
    fn prepare(
        &self,
        source: &Arc<ServerUiPack>,
        base: &Arc<json_ui::Catalog>,
    ) -> Arc<ServerUiPack> {
        // A remembered `Weak` keeps its allocation's address from being reused.
        let reused = self
            .lock()
            .iter()
            .filter(|cached| {
                std::ptr::eq(cached.source.as_ptr(), Arc::as_ptr(source))
                    && std::ptr::eq(cached.base.as_ptr(), Arc::as_ptr(base))
            })
            .find_map(|cached| cached.prepared.upgrade());
        if let Some(prepared) = reused {
            return prepared;
        }
        let prepared = source.prepare_catalog(base);
        let mut cached = self.lock();
        cached.retain(|cached| cached.prepared.strong_count() > 0);
        if cached.len() == REMEMBERED {
            cached.remove(0);
        }
        cached.push(Cached {
            source: Arc::downgrade(source),
            base: Arc::downgrade(base),
            prepared: Arc::downgrade(&prepared),
        });
        prepared
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Cached>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// `source` resolved against `base`, shared with recent callers that prepared the same pair while
/// that result is still alive.
pub fn prepare(source: &Arc<ServerUiPack>, base: &Arc<json_ui::Catalog>) -> Arc<ServerUiPack> {
    static CACHE: CatalogCache = CatalogCache(Mutex::new(Vec::new()));
    CACHE.prepare(source, base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(name: &str) -> Arc<json_ui::Catalog> {
        let bytes = format!(r#"{{"namespace":"join","{name}":{{"type":"label"}}}}"#);
        Arc::new(
            json_ui::Catalog::from_files([
                ("ui/_global_variables.json", b"{}".as_slice()),
                (
                    "ui/_ui_defs.json",
                    br#"{"ui_defs":["ui/join.json"]}"#.as_slice(),
                ),
                ("ui/join.json", bytes.as_bytes()),
            ])
            .unwrap(),
        )
    }

    fn pack(name: &str) -> Arc<ServerUiPack> {
        Arc::new(ServerUiPack {
            ui_layers: vec![vec![
                (
                    "ui/_ui_defs.json".into(),
                    br#"{"ui_defs":["ui/server.json"]}"#.to_vec(),
                ),
                (
                    "ui/server.json".into(),
                    format!(r#"{{"namespace":"server","{name}":{{"type":"label"}}}}"#).into_bytes(),
                ),
            ]],
            ..Default::default()
        })
    }

    #[test]
    fn initial_catalog_is_ready_before_publication_and_reused_for_unchanged_inputs() {
        let cache = CatalogCache::default();
        let base = base("carrier");
        let pack = pack("label");
        assert!(pack.catalog.is_none());
        let first = cache.prepare(&pack, &base);
        let catalog = first.catalog.as_ref().expect("worker resolves initial UI");
        assert!(catalog.lookup("join", "carrier").is_some());
        assert!(catalog.lookup("server", "label").is_some());
        assert!(Arc::ptr_eq(&first, &cache.prepare(&pack, &base)));
        assert!(
            pack.catalog.is_none(),
            "preparation does not mutate admission"
        );
    }

    #[test]
    fn either_carrier_or_server_replacement_invalidates_the_prepared_catalog() {
        let cache = CatalogCache::default();
        let carrier = base("old");
        let source = pack("old");
        let first = cache.prepare(&source, &carrier);
        let changed = cache.prepare(&source, &base("new"));
        assert!(!Arc::ptr_eq(&first, &changed));
        let catalog = changed.catalog.as_ref().unwrap();
        assert!(catalog.lookup("join", "new").is_some());
        assert!(catalog.lookup("join", "old").is_none());
        let changed = cache.prepare(&pack("new"), &carrier);
        let catalog = changed.catalog.as_ref().unwrap();
        assert!(catalog.lookup("server", "new").is_some());
        assert!(catalog.lookup("server", "old").is_none());
    }

    /// A transfer recompiles the player's own packs before the next server is prepared.
    #[test]
    fn another_stack_compiled_between_two_joins_keeps_the_first_catalog() {
        let cache = CatalogCache::default();
        let base = base("carrier");
        let (server, own) = (pack("server"), pack("own"));
        let joined = cache.prepare(&server, &base);
        let menu = cache.prepare(&own, &base);
        assert!(Arc::ptr_eq(&joined, &cache.prepare(&server, &base)));
        assert!(Arc::ptr_eq(&menu, &cache.prepare(&own, &base)));

        let kept: Vec<_> = (0..REMEMBERED)
            .map(|index| cache.prepare(&pack(&format!("other{index}")), &base))
            .collect();
        assert_eq!(cache.lock().len(), REMEMBERED);
        assert!(!Arc::ptr_eq(&joined, &cache.prepare(&server, &base)));
        drop(kept);
    }

    #[test]
    fn leaving_a_server_releases_its_pack_and_prepared_catalog() {
        let cache = CatalogCache::default();
        let base = base("carrier");
        let source = pack("label");
        let prepared = Arc::downgrade(&cache.prepare(&source, &base));
        assert_eq!(
            Arc::strong_count(&source),
            1,
            "the cache pins the admitted pack"
        );
        assert!(
            prepared.upgrade().is_none(),
            "the cache pins the prepared catalog"
        );
        let released = Arc::downgrade(&source);
        drop(source);
        assert!(released.upgrade().is_none());
    }
}

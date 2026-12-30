//! Process-local resources shared by concurrent mod hosts.

use crate::{Source, execution};
use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};
use wasmtime::{Engine, component::Component};

pub(crate) struct CompiledComponent {
    pub engine: Engine,
    pub component: Component,
    _ticker: execution::EpochTicker,
    source: Source,
    digest: [u8; 32],
    policy: execution::EnginePolicy,
}

#[derive(Default)]
struct Registry {
    components: BTreeMap<Source, Weak<CompiledComponent>>,
    timer: Weak<execution::EpochTimer>,
    documents: BTreeMap<PathBuf, Weak<Mutex<()>>>,
}

/// The last host's unload releases its code and timer registration.
fn entries() -> &'static Mutex<Registry> {
    static ENTRIES: OnceLock<Mutex<Registry>> = OnceLock::new();
    ENTRIES.get_or_init(Mutex::default)
}

/// A component can have two hosts or change code while a prior worker drains.
/// Key by the companion's path (already under a canonical directory), folding case
/// conservatively for case-insensitive volumes. Never hold the registry across I/O.
pub(crate) fn companion_lane(path: &Path) -> Arc<Mutex<()>> {
    let path = PathBuf::from(path.to_string_lossy().to_lowercase());
    let mut registry = entries().lock().expect("mod host registry");
    let lanes = &mut registry.documents;
    lanes.retain(|_, lane| lane.strong_count() != 0);
    let entry = lanes.entry(path).or_default();
    if let Some(lane) = entry.upgrade() {
        return lane;
    }
    let lane = Arc::new(Mutex::new(()));
    *entry = Arc::downgrade(&lane);
    lane
}

/// Starts the process's timer once, before optional compiler threads claim any slots.
pub(crate) fn epoch_timer() -> Result<Arc<execution::EpochTimer>> {
    let mut registry = entries().lock().expect("compiled mod cache");
    if let Some(timer) = registry.timer.upgrade() {
        return Ok(timer);
    }
    let timer = Arc::new(execution::EpochTimer::start()?);
    registry.timer = Arc::downgrade(&timer);
    Ok(timer)
}

impl CompiledComponent {
    /// Reuses code for identical source bytes and engine configuration, never guest state.
    pub fn get(source: &Source, bytes: &[u8], executable: &[u8]) -> Result<Arc<Self>> {
        Self::with_policy(
            source,
            bytes,
            executable,
            execution::EnginePolicy::current(),
        )
    }

    /// Includes every runtime-varying engine option in the source's compilation identity.
    fn with_policy(
        source: &Source,
        bytes: &[u8],
        executable: &[u8],
        policy: execution::EnginePolicy,
    ) -> Result<Arc<Self>> {
        let digest = Sha256::digest(bytes).into();
        let previous = entries()
            .lock()
            .expect("compiled mod cache")
            .components
            .get(source)
            .cloned();
        if let Some(previous) = previous.and_then(|entry| entry.upgrade())
            && previous.digest == digest
            && previous.policy == policy
        {
            return Ok(previous);
        }
        // Execution mode is determined by the source digest, including for developer WAT.
        let binary = wat::parse_bytes(executable)?;
        let asynchronous = !crate::runtime::exports::has_decision_export(&binary)?;
        let (engine, ticker, workers) = execution::engine_with_policy(policy, asynchronous)?;
        let component = workers.compile(&engine, &binary, |engine, bytes| {
            Component::new(engine, bytes)
        })?;
        let compiled = Arc::new(Self {
            engine,
            component,
            _ticker: ticker,
            source: source.clone(),
            digest,
            policy,
        });
        entries()
            .lock()
            .expect("compiled mod cache")
            .components
            .insert(source.clone(), Arc::downgrade(&compiled));
        Ok(compiled)
    }
}

impl Drop for CompiledComponent {
    fn drop(&mut self) {
        let mut registry = entries().lock().expect("compiled mod cache");
        let entries = &mut registry.components;
        if entries
            .get(&self.source)
            .is_some_and(|entry| std::ptr::eq(entry.as_ptr(), self))
        {
            entries.remove(&self.source);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_reuses_code_but_invalidates_bytes_configuration_and_unload() {
        let directory = tempfile::tempdir().unwrap();
        let source = Source::Component(directory.path().join("component.wat"));
        let bytes = b"(component)";
        let first = CompiledComponent::get(&source, bytes, bytes).unwrap();
        let next = CompiledComponent::get(&source, bytes, bytes).unwrap();
        assert!(Arc::ptr_eq(&first, &next));
        let changed = b"(component (core module))";
        let changed = CompiledComponent::get(&source, changed, changed).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        let policy = execution::EnginePolicy {
            backtrace: !changed.policy.backtrace,
        };
        let configured = CompiledComponent::with_policy(&source, bytes, bytes, policy).unwrap();
        assert!(!Arc::ptr_eq(&changed, &configured));
        drop(first);
        drop(next);
        drop(changed);
        assert!(entries().lock().unwrap().components.contains_key(&source));
        let weak = Arc::downgrade(&configured);
        drop(configured);
        assert!(weak.upgrade().is_none());
        assert!(!entries().lock().unwrap().components.contains_key(&source));
    }
}

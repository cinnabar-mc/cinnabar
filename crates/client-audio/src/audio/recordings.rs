//! Stop signals shared by recordings that can still be pulled after leaving the live mixer.

use assets::audio_category::AudioCategory;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

type Key = (Arc<str>, AudioCategory, Option<[i32; 3]>, bool);
type Index = Mutex<HashMap<Key, Weak<StopSignal>>>;

/// The engine owns no recorded sources. Only the retained mixers keep this index alive.
#[derive(Default)]
pub(super) struct Recordings(Weak<Index>);

#[derive(Debug)]
pub(super) struct StopSignal {
    key: Key,
    index: Arc<Index>,
    cancelled: AtomicBool,
}

impl Recordings {
    /// All recordings matching the same stop requests share one signal until stopped.
    pub(super) fn signal(
        &mut self,
        name: Arc<str>,
        category: AudioCategory,
        jukebox: Option<[i32; 3]>,
        managed: bool,
    ) -> Arc<StopSignal> {
        let index = self.0.upgrade().unwrap_or_else(|| {
            let index = Arc::new(Index::default());
            self.0 = Arc::downgrade(&index);
            index
        });
        let key = (name, category, jukebox, managed);
        let mut groups = index.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(signal) = groups.get(&key).and_then(Weak::upgrade) {
            return signal;
        }
        let signal = Arc::new(StopSignal {
            key: key.clone(),
            index: Arc::clone(&index),
            cancelled: AtomicBool::new(false),
        });
        groups.insert(key, Arc::downgrade(&signal));
        signal
    }

    /// Unlink matching groups before signalling so the last owner can drop outside the lock.
    pub(super) fn stop(
        &self,
        matches: impl Fn(&str, AudioCategory, Option<[i32; 3]>, bool) -> bool,
    ) {
        let Some(index) = self.0.upgrade() else {
            return;
        };
        let stopped: Vec<_> = index
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extract_if(|(name, category, cell, managed), _| {
                matches(name, *category, *cell, *managed)
            })
            .map(|(_, weak)| weak)
            .collect();
        for signal in stopped.into_iter().filter_map(|weak| weak.upgrade()) {
            signal.cancelled.store(true, Ordering::Release);
        }
    }
}

impl StopSignal {
    /// Reads the stop request without locking the recording index on the mixer thread.
    pub(super) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for StopSignal {
    fn drop(&mut self) {
        let mut groups = self.index.lock().unwrap_or_else(|e| e.into_inner());
        if groups
            .get(&self.key)
            .is_some_and(|weak| std::ptr::eq(weak.as_ptr(), self))
        {
            groups.remove(&self.key);
        }
    }
}

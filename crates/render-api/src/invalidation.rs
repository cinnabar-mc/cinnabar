//! Change stamps and single-value memos for work kept across frames.

use std::{
    num::NonZeroU64,
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(test)]
mod tests;

/// Identifies one state of one owner. No other owner or earlier state in this process ever held
/// it, so a replaced owner never matches a key recorded from its predecessor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp(NonZeroU64);

impl Stamp {
    /// Returns a stamp never returned before, for a new owner.
    #[must_use]
    pub fn fresh() -> Self {
        // Relaxed is enough: only the values must differ, and they order no other memory.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NonZeroU64::MIN.saturating_add(NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    /// The value to key by where a stamp itself cannot, unique in this process.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }

    /// Marks the owner changed.
    pub fn bump(&mut self) {
        *self = Self::fresh();
    }
}

impl Default for Stamp {
    /// Returns a fresh stamp, so two defaults never match.
    fn default() -> Self {
        Self::fresh()
    }
}

/// How a [`Memo`] answers a lookup whose key it holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemoMode {
    /// Returns the kept value.
    #[default]
    Enabled,
    /// Rebuilds it, to measure what the memo saves or rule it out of a bug.
    Bypass,
    /// Rebuilds it to check the kept value. Lookups that cannot compare values act as in
    /// [`Self::Bypass`].
    Verify,
}

/// What a [`Memo`]'s lookups found; each one counts as a hit or a miss.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoStats {
    /// Lookups answered by the kept value, or that checked it.
    pub hits: u64,
    /// Lookups that built a value because none was kept for the key or it could not be used.
    pub misses: u64,
    /// Hits whose rebuilt value differed, so the key leaves out something the build reads.
    pub verify_mismatches: u64,
}

/// Keeps the last built value while its key stays equal.
///
/// The key must hold everything that can change the value, and one memo serves one `build`.
/// Builds are function pointers so they cannot capture an input the key leaves out.
#[derive(Debug)]
pub struct Memo<K, V> {
    entry: Option<Entry<K, V>>,
    mode: MemoMode,
    stats: MemoStats,
}

/// A value and the key it was built from.
#[derive(Debug)]
struct Entry<K, V> {
    key: K,
    value: V,
}

impl<K, V> Default for Memo<K, V> {
    /// Returns an empty, enabled memo.
    fn default() -> Self {
        Self::with_mode(MemoMode::default())
    }
}

impl<K, V> Memo<K, V> {
    /// Returns an empty memo that answers lookups as `mode` says.
    #[must_use]
    pub const fn with_mode(mode: MemoMode) -> Self {
        Self {
            entry: None,
            mode,
            stats: MemoStats {
                hits: 0,
                misses: 0,
                verify_mismatches: 0,
            },
        }
    }

    /// Changes how later lookups are answered, keeping the value and counts.
    pub fn set_mode(&mut self, mode: MemoMode) {
        self.mode = mode;
    }

    /// Drops the kept value, so the next lookup builds one.
    pub fn invalidate(&mut self) {
        self.entry = None;
    }

    /// The kept value, whichever key it was built from.
    #[must_use]
    pub fn peek(&self) -> Option<&V> {
        self.entry.as_ref().map(|entry| &entry.value)
    }

    /// Counts since the memo was created or [`Self::reset_stats`] ran.
    #[must_use]
    pub const fn stats(&self) -> MemoStats {
        self.stats
    }

    /// Restarts the counts, keeping the value.
    pub fn reset_stats(&mut self) {
        self.stats = MemoStats::default();
    }
}

impl<K: PartialEq, V> Memo<K, V> {
    /// Returns the value for `key`, running `build` unless the kept one can be used.
    pub fn get(&mut self, key: K, build: fn(&K) -> V) -> &V {
        self.get_with(key, build, |key, build| build(key))
    }

    /// [`Self::get`] for a build that borrows `cx`, such as the store a [`Stamp`] in the key
    /// stands for. The key must change whenever what `build` reads from `cx` does.
    pub fn get_with<C>(&mut self, key: K, cx: C, build: fn(&K, C) -> V) -> &V {
        if self.mode != MemoMode::Enabled || !self.holds(&key) {
            self.entry = None;
        }
        if self.entry.is_some() {
            self.stats.hits += 1;
        } else {
            self.stats.misses += 1;
        }
        let built = || Entry {
            value: build(&key, cx),
            key,
        };
        &self.entry.get_or_insert_with(built).value
    }

    /// [`Self::get`], checking the kept value in [`MemoMode::Verify`] as
    /// [`Self::get_with_verified`] does.
    pub fn get_verified(&mut self, key: K, build: fn(&K) -> V) -> &V
    where
        V: PartialEq,
    {
        self.get_with_verified(key, build, |key, build| build(key))
    }

    /// [`Self::get_with`], except that [`MemoMode::Verify`] rebuilds a kept value to compare
    /// them. A difference is counted and the rebuilt value replaces the kept one.
    pub fn get_with_verified<C>(&mut self, key: K, cx: C, build: fn(&K, C) -> V) -> &V
    where
        V: PartialEq,
    {
        if self.mode != MemoMode::Verify || !self.holds(&key) {
            return self.get_with(key, cx, build);
        }
        let value = build(&key, cx);
        self.stats.hits += 1;
        if self.peek() != Some(&value) {
            self.stats.verify_mismatches += 1;
            self.entry = None;
        }
        &self.entry.get_or_insert(Entry { key, value }).value
    }

    /// Whether the kept value was built from an equal key.
    fn holds(&self, key: &K) -> bool {
        self.entry.as_ref().is_some_and(|entry| entry.key == *key)
    }
}

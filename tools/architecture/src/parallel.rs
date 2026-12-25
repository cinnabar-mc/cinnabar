//! Runs independent work on every core and keeps its results in order.

use std::{
    num::NonZero,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::{ArchitectureError, paths::relative_slash, read};

/// Parsing recurses with expression depth, so workers get the main thread's usual stack.
const STACK_BYTES: usize = 8 * 1024 * 1024;

/// Applies `work` to every item on worker threads, returning the results in item order.
pub(super) fn map<I: Sync, T: Send>(items: &[I], work: impl Fn(&I) -> T + Sync) -> Vec<T> {
    let workers = std::thread::available_parallelism()
        .map_or(1, NonZero::get)
        .min(items.len());
    let next = AtomicUsize::new(0);
    let run = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else {
                return done;
            };
            done.push((index, work(item)));
        }
    };
    let mut results: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..workers)
            .map(|_| {
                std::thread::Builder::new()
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(scope, run)
                    .expect("the architecture check can start threads")
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    results.sort_unstable_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

/// A source file and its syntax tree, which never leaves the thread that parsed it.
pub(super) struct Parsed<'a> {
    pub(super) path: &'a Path,
    pub(super) relative: &'a str,
    pub(super) source: &'a str,
    pub(super) file: &'a syn::Result<syn::File>,
}

/// Parses each of `files` once and returns what `scan` finds in it, in file order.
pub(super) fn scan_sources<T: Send>(
    root: &Path,
    files: &[&PathBuf],
    scan: impl Fn(&Parsed) -> T + Sync,
) -> Result<Vec<T>, ArchitectureError> {
    map(files, |path| {
        let source = read(path)?;
        Ok(scan(&Parsed {
            path,
            relative: &relative_slash(root, path),
            source: &source,
            file: &syn::parse_file(&source),
        }))
    })
    .into_iter()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Diagnostics and scans are matched to their inputs by position.
    #[test]
    fn results_keep_item_order() {
        let items: Vec<usize> = (0..1000).collect();
        assert_eq!(
            map(&items, |item| item * 2),
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
        assert!(map(&[] as &[usize], |item| *item).is_empty());
    }

    /// A lost panic would report an unchecked repository as clean.
    #[test]
    #[should_panic(expected = "check failed")]
    fn a_worker_panic_reaches_the_caller() {
        map(&[1, 2, 3], |item| assert!(*item != 2, "check failed"));
    }
}

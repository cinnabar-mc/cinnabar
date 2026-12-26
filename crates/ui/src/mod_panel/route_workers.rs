//! Checks and prepares a panel bundle's independent routes on a few threads.

use std::sync::{
    LazyLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Helper threads available to every bundle loading at the same time. With one loading thread
/// they make a quarter of the logical processors, which leaves the rest to frame and world work
/// during play. Further loads share these helpers instead of adding their own.
static HELPERS: LazyLock<Helpers> =
    LazyLock::new(|| Helpers::new((cpu_cores::available() / 4).saturating_sub(1)));

/// Counts the helper threads that no load has claimed.
struct Helpers(AtomicUsize);

/// Helper threads reserved by one load until it drops this.
struct Claim<'a> {
    helpers: &'a Helpers,
    count: usize,
}

impl Helpers {
    fn new(count: usize) -> Self {
        Self(AtomicUsize::new(count))
    }

    /// Reserves up to `wanted` helpers without waiting for other loads to return theirs.
    fn claim(&self, wanted: usize) -> Claim<'_> {
        let free = self.0.update(Ordering::Relaxed, Ordering::Relaxed, |free| {
            free.saturating_sub(wanted)
        });
        Claim {
            helpers: self,
            count: free.min(wanted),
        }
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.helpers.0.fetch_add(self.count, Ordering::Relaxed);
    }
}

/// Runs `check` on every route and returns the results in route order, or the error of the
/// first failing route in that order, whichever thread finishes first. The caller also takes
/// routes, so a load that gets no helper thread still completes them all.
pub fn try_map_routes<T: Sync, R: Send>(
    routes: &[T],
    check: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    try_map_with(&HELPERS, routes, check)
}

/// [`try_map_routes`] on the caller and the threads it can claim from `helpers`.
fn try_map_with<T: Sync, R: Send>(
    helpers: &Helpers,
    routes: &[T],
    check: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    let claim = helpers.claim(routes.len().saturating_sub(1));
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    // Routes are taken in order, so every route before a failing one is already being checked.
    let work = || {
        let mut finished = Vec::new();
        while !failed.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(route) = routes.get(index) else {
                break;
            };
            let result = check(route);
            if result.is_err() {
                failed.store(true, Ordering::Relaxed);
            }
            finished.push((index, result));
        }
        finished
    };
    let finished = std::thread::scope(|scope| {
        let helpers: Vec<_> = (1..=claim.count)
            .map_while(|index| {
                std::thread::Builder::new()
                    .name(format!("panel-route-{index}"))
                    .spawn_scoped(scope, work)
                    .ok()
            })
            .collect();
        let mut finished = work();
        for helper in helpers {
            match helper.join() {
                Ok(results) => finished.extend(results),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        finished
    });
    in_route_order(finished)
}

/// Unwraps indexed results that finished in any order into route order, or returns the error of
/// the earliest failing route.
fn in_route_order<R>(mut finished: Vec<(usize, Result<R, String>)>) -> Result<Vec<R>, String> {
    finished.sort_unstable_by_key(|(index, _)| *index);
    finished.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Results keep route order at every helper count, including more helpers than routes.
    #[test]
    fn results_keep_route_order() {
        let routes: Vec<usize> = (0..40).collect();
        for helpers in [0, 1, 3, 63] {
            let doubled =
                try_map_with(&Helpers::new(helpers), &routes, |route| Ok(route * 2)).unwrap();
            assert_eq!(doubled, routes.iter().map(|r| r * 2).collect::<Vec<_>>());
        }
        assert_eq!(
            try_map_with(&Helpers::new(3), &[], |route: &usize| Ok(*route)),
            Ok(Vec::new())
        );
    }

    /// Neither the first route to finish nor the first to fail decides the outcome.
    #[test]
    fn results_that_finish_out_of_order_are_reported_in_route_order() {
        let fail = |route: usize| (route, Err(format!("route {route}")));
        assert_eq!(
            in_route_order(vec![(2, Ok('c')), (0, Ok('a')), (1, Ok('b'))]),
            Ok(vec!['a', 'b', 'c'])
        );
        assert_eq!(
            in_route_order(vec![fail(3), (0, Ok('a')), fail(1), (2, Ok('c'))]),
            Err("route 1".into())
        );
    }

    /// A failure stops the remaining routes from being checked.
    #[test]
    fn a_failure_stops_later_routes() {
        let checked = AtomicUsize::new(0);
        let routes: Vec<usize> = (0..100).collect();
        let result = try_map_with(&Helpers::new(0), &routes, |route| {
            checked.fetch_add(1, Ordering::Relaxed);
            if *route == 3 {
                Err("route 3".to_owned())
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err("route 3".into()));
        assert_eq!(checked.into_inner(), 4);
    }

    /// A load that overlaps another gets only the helpers the first left, and still completes.
    #[test]
    fn overlapping_loads_share_the_helpers() {
        let helpers = Helpers::new(3);
        let overlapping = try_map_with(&helpers, &[0; 8], |_| {
            let caller = std::thread::current().id();
            let threads = try_map_with(&helpers, &[0; 8], |_| Ok(std::thread::current().id()))?;
            Ok(threads.iter().all(|thread| *thread == caller))
        });
        assert_eq!(overlapping, Ok(vec![true; 8]));
        assert_eq!(helpers.claim(8).count, 3, "a finished load returns them");
    }

    /// A load takes no more helpers than its routes need, leaving the rest to other loads.
    #[test]
    fn a_small_load_leaves_helpers_for_others() {
        let helpers = Helpers::new(3);
        let left = try_map_with(&helpers, &[0; 2], |_| Ok(helpers.claim(8).count)).unwrap();
        assert!(left.contains(&2), "{left:?}");
    }

    /// A panicking check returns the helpers its load claimed.
    #[test]
    fn a_panicking_check_returns_the_helpers() {
        let helpers = Helpers::new(2);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            try_map_with(&helpers, &[0; 4], |_| -> Result<(), String> {
                panic!("check failed")
            })
        }));
        assert!(panicked.is_err());
        assert_eq!(helpers.claim(8).count, 2);
    }
}

//! Checks and prepares a panel bundle's independent routes on a few threads.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Threads for `items` routes: a quarter of the logical processors, counting the caller, so a
/// bundle loading during play leaves the rest to frame and world work.
fn workers(items: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    (cores / 4).clamp(1, items.max(1))
}

/// Runs `check` on every route and returns the results in route order, or the error of the
/// first failing route in that order, whichever thread finishes first. The caller also takes
/// routes, so a platform that starts no thread still completes them all.
pub fn try_map_routes<T: Sync, R: Send>(
    routes: &[T],
    check: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
    try_map_with(workers(routes.len()), routes, check)
}

/// [`try_map_routes`] on at most `workers` threads.
fn try_map_with<T: Sync, R: Send>(
    workers: usize,
    routes: &[T],
    check: impl Fn(&T) -> Result<R, String> + Sync,
) -> Result<Vec<R>, String> {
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
    let mut finished = std::thread::scope(|scope| {
        let helpers: Vec<_> = (1..workers)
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
    finished.sort_unstable_by_key(|(index, _)| *index);
    finished.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    /// Results keep route order at every worker count, including more workers than routes.
    #[test]
    fn results_keep_route_order() {
        let routes: Vec<usize> = (0..40).collect();
        for workers in [1, 2, 4, 64] {
            let doubled = try_map_with(workers, &routes, |route| Ok(route * 2)).unwrap();
            assert_eq!(doubled, routes.iter().map(|r| r * 2).collect::<Vec<_>>());
        }
        assert_eq!(
            try_map_with(4, &[], |route: &usize| Ok(*route)),
            Ok(Vec::new())
        );
    }

    /// The earliest failing route is reported even when a later one fails first.
    #[test]
    fn the_first_failing_route_wins() {
        let later_failed = Barrier::new(2);
        let result = try_map_with(2, &[0, 1], |route| -> Result<(), String> {
            if *route == 0 {
                later_failed.wait();
                return Err("route 0".into());
            }
            later_failed.wait();
            Err("route 1".into())
        });
        assert_eq!(result, Err("route 0".into()));
    }

    /// A failure stops the remaining routes from being checked.
    #[test]
    fn a_failure_stops_later_routes() {
        let checked = AtomicUsize::new(0);
        let routes: Vec<usize> = (0..100).collect();
        let result = try_map_with(1, &routes, |route| {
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

    #[test]
    fn workers_never_exceed_the_routes() {
        assert_eq!(workers(0), 1);
        assert_eq!(workers(1), 1);
        assert!(workers(usize::MAX) >= 1);
    }
}

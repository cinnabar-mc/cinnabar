//! Terminal evidence decides when to request an ordinary runtime stop.
use bevy::{log::error, prelude::AppExit};
use diagnostics::metrics::{MetricsCollector, TransparentSortMetricsSnapshot};
use std::time::Instant;

use crate::{AcceptanceExitDecision, AcceptanceRun, TRANSPARENT_PRESENTATION_EXIT_GRACE};

/// Writes final metrics and requests a stop; the caller owns the actual session teardown.
pub fn finish_acceptance_run(
    acceptance: &mut AcceptanceRun,
    fatal_error: Option<&str>,
    metrics: &mut MetricsCollector,
    transparent_snapshot: TransparentSortMetricsSnapshot,
) -> Option<AppExit> {
    if acceptance.finished {
        return None;
    }
    let now = Instant::now();
    let fatal = fatal_error.is_some();
    if let Some(deadline) = acceptance.deadline.filter(|deadline| now >= *deadline) {
        metrics.finish_timed_session(deadline);
    }
    let decision = acceptance.exit_decision(now, fatal, transparent_snapshot);
    if matches!(
        decision,
        AcceptanceExitDecision::Continue | AcceptanceExitDecision::WaitForTransparentPresentation
    ) {
        return None;
    }

    acceptance.finished = true;
    metrics.record_transparent_sort_snapshot(transparent_snapshot);
    let mut output_failed = false;
    if let Some(path) = &acceptance.metrics_out
        && let Err(error) = metrics.report().write_json(path)
    {
        error!(
            "failed to write acceptance metrics to {}: {error}",
            path.display()
        );
        output_failed = true;
    }
    if let Some(error) = fatal_error {
        error!("{error}");
    }
    if decision == AcceptanceExitDecision::TransparentPresentationTimedOut {
        error!(
            "transparent presentation did not settle within {:.3}s after the timed session: committed={} encoded={} presented={} ref_count={}",
            TRANSPARENT_PRESENTATION_EXIT_GRACE.as_secs_f64(),
            transparent_snapshot.committed_generation,
            transparent_snapshot.encoded_generation,
            transparent_snapshot.presented_generation,
            transparent_snapshot.ref_count,
        );
    }
    Some(if decision.is_error() || output_failed {
        AppExit::error()
    } else {
        AppExit::Success
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_is_requested_once_and_never_during_ordinary_play() {
        let mut run = AcceptanceRun::new(None, None, false);
        let mut metrics = MetricsCollector::new();
        let mut finish = |run: &mut AcceptanceRun| {
            finish_acceptance_run(
                run,
                None,
                &mut metrics,
                TransparentSortMetricsSnapshot::default(),
            )
        };
        assert!(finish(&mut run).is_none());
        run.request_shutdown();
        assert_eq!(finish(&mut run), Some(AppExit::Success));
        assert!(finish(&mut run).is_none());
    }
}

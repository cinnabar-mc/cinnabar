//! The one-sided budget policy: increases fail, improvements pass.

use super::{
    NOISE_PERCENT, PERF_PROFILE,
    budget_files::{Budget, Budgets, Counts, Measurement},
    error, percent_change,
};
use crate::DevtoolError;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// Growth over a recorded count that is still allowed, so drift across merges stays bounded.
const CEILING_HEADROOM_PERCENT: f64 = 3.0;
/// Starts the pull request line that accepts increases over the merge base.
const ACCEPTANCE: &str = "perf-accepted:";
/// The metric name of a test's instruction count; other rows name their work counter.
const INSTRUCTIONS: &str = "instructions";
const RECORD_HINT: &str = "To record pending budgets, download this run's `perf-budgets` artifact \
and run `devtool instruction-budgets --record --counts <artifact>/counts.json`.";
const FAILURE_HINT: &str = "`callgrind_annotate` on the artifact's `.callgrind` files attributes a \
change. `docs/benchmarks.md` describes how to accept an intended increase.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Within,
    Improved,
    /// Over the merge base, with a reason in the pull request.
    Accepted,
    /// No recorded count to compare with yet.
    Pending,
    /// Built with a profile the recorded counts do not describe.
    NotCompared,
    OverBase,
    OverCeiling,
    OverCounter,
    Unbudgeted,
    Stale,
}

impl Status {
    /// Whether the status fails the check.
    pub(super) fn fails(self) -> bool {
        matches!(
            self,
            Self::OverBase | Self::OverCeiling | Self::OverCounter | Self::Unbudgeted | Self::Stale
        )
    }
}

/// One compared metric of one test.
#[derive(Debug, PartialEq)]
pub(super) struct Row {
    pub(super) id: String,
    pub(super) metric: String,
    pub(super) base: Option<u64>,
    pub(super) budget: Option<u64>,
    pub(super) measured: Option<u64>,
    pub(super) status: Status,
}

impl Row {
    /// Percent change from the merge base, or from the budget without one.
    fn change(&self) -> Option<f64> {
        self.change_from(self.base.or(self.budget))
    }

    /// Percent change from `reference` to the measurement.
    fn change_from(&self, reference: Option<u64>) -> Option<f64> {
        Some(percent_change(reference?, self.measured?))
    }

    /// The row's counts, with the measurement's change from each limit.
    fn describe(&self) -> String {
        let limit = |name: &str, value: Option<u64>| match (value, self.change_from(value)) {
            (Some(value), Some(change)) => format!("{name} {value} ({change:+.2}%)"),
            (Some(value), None) => format!("{name} {value}"),
            (None, _) => format!("no {name}"),
        };
        format!(
            "{} {}: {}; measured {}, {}, {}",
            self.id,
            self.metric,
            self.label().replace("**", ""),
            count_cell(self.measured),
            limit("budget", self.budget),
            limit("merge base", self.base),
        )
    }

    /// Table wording for the row's status.
    pub(super) fn label(&self) -> String {
        match self.status {
            Status::Within => "ok".into(),
            Status::Improved => format!("IMPROVED ({:+.1}%)", self.change().unwrap_or_default()),
            Status::Accepted => "increase accepted".into(),
            Status::Pending => "pending first CI record".into(),
            Status::NotCompared => "not compared".into(),
            Status::OverBase => "**over merge base**".into(),
            Status::OverCeiling => "**over ceiling**".into(),
            Status::OverCounter => "**over limit (zero tolerance)**".into(),
            Status::Unbudgeted => "**no budget**".into(),
            Status::Stale => "**budget without a measurement**".into(),
        }
    }
}

/// Fails with every row over a limit or incomplete. Pending budgets only report.
pub(super) fn enforce(rows: &[Row]) -> Result<(), DevtoolError> {
    let failures: Vec<_> = rows
        .iter()
        .filter(|row| row.status.fails())
        .map(|row| format!("\n  {}", row.describe()))
        .collect();
    if failures.is_empty() {
        return Ok(());
    }
    Err(error(format!(
        "budgets exceeded or incomplete:{}",
        failures.concat()
    )))
}

/// A count as a table cell.
fn count_cell(value: Option<u64>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}

/// The reason on a pull request's first `perf-accepted: <reason>` line; the unfilled placeholder
/// does not count.
pub(super) fn accepted_reason(description: &str) -> Option<&str> {
    description
        .lines()
        .filter_map(|line| line.trim().strip_prefix(ACCEPTANCE))
        .map(str::trim)
        .find(|reason| !reason.is_empty() && !reason.starts_with('<'))
}

/// Pairs every budget and measurement. `base` holds the merge base's counts from the same
/// toolchain and profile; `accepted` waives increases over it, but never a committed ceiling.
pub(super) fn compare(
    committed: &Budgets,
    measured: &Counts,
    base: Option<&Counts>,
    accepted: bool,
) -> Vec<Row> {
    let budgets: BTreeMap<&String, &Budget> = committed.values().flatten().collect();
    let ids: BTreeSet<&String> = budgets
        .keys()
        .copied()
        .chain(measured.tests.keys())
        .collect();
    let mut rows = Vec::new();
    for id in ids {
        let budget = budgets.get(id).copied();
        let measurement = measured.tests.get(id);
        let base = base.and_then(|base| base.tests.get(id));
        let (Some(budget), Some(measurement)) = (budget, measurement) else {
            rows.push(Row {
                id: id.clone(),
                metric: INSTRUCTIONS.into(),
                base: base.map(|base| base.instructions),
                budget: budget.and_then(|budget| budget.instructions),
                measured: measurement.map(|measurement| measurement.instructions),
                status: if budget.is_none() {
                    Status::Unbudgeted
                } else {
                    Status::Stale
                },
            });
            continue;
        };
        let base_instructions = base.map(|base| base.instructions);
        rows.push(Row {
            id: id.clone(),
            metric: INSTRUCTIONS.into(),
            base: base_instructions,
            budget: budget.instructions,
            measured: Some(measurement.instructions),
            status: if measured.profile == PERF_PROFILE {
                judge_instructions(
                    budget,
                    base_instructions,
                    measurement.instructions,
                    accepted,
                )
            } else {
                Status::NotCompared
            },
        });
        rows.extend(counter_rows(id, budget, base, measurement, accepted));
    }
    rows
}

/// Judges an instruction count against the committed ceiling, then against the merge base. A change
/// that adds nothing to a merge base already past the ceiling is not blamed for it.
fn judge_instructions(budget: &Budget, base: Option<u64>, measured: u64, accepted: bool) -> Status {
    let tolerance = budget.tolerance();
    let headroom = tolerance.max(CEILING_HEADROOM_PERCENT);
    let over_ceiling = budget
        .instructions
        .is_some_and(|recorded| percent_change(recorded, measured) > headroom);
    if over_ceiling && base.is_none_or(|base| measured > base) {
        return Status::OverCeiling;
    }
    if base.is_some_and(|base| percent_change(base, measured) > tolerance) {
        return if accepted {
            Status::Accepted
        } else {
            Status::OverBase
        };
    }
    if base
        .or(budget.instructions)
        .is_some_and(|reference| percent_change(reference, measured) < -NOISE_PERCENT)
    {
        Status::Improved
    } else if budget.instructions.is_none() {
        Status::Pending
    } else {
        Status::Within
    }
}

/// Judges an exact work counter: `accepted` waives growth over the merge base, never over `limit`.
fn judge_counter(limit: u64, base: Option<u64>, measured: u64, accepted: bool) -> Status {
    if measured > limit {
        return Status::OverCounter;
    }
    match measured.cmp(&base.unwrap_or(limit)) {
        Ordering::Greater if accepted => Status::Accepted,
        Ordering::Greater => Status::OverCounter,
        Ordering::Equal => Status::Within,
        Ordering::Less => Status::Improved,
    }
}

/// Compares each work counter the budget or the measurement names.
fn counter_rows(
    id: &str,
    budget: &Budget,
    base: Option<&Measurement>,
    measurement: &Measurement,
    accepted: bool,
) -> Vec<Row> {
    let names: BTreeSet<&String> = budget
        .counters
        .keys()
        .chain(measurement.counters.keys())
        .collect();
    names
        .into_iter()
        .map(|name| {
            let limit = budget.counters.get(name).copied();
            let value = measurement.counters.get(name).copied();
            let base = base.and_then(|base| base.counters.get(name)).copied();
            Row {
                id: id.to_owned(),
                metric: name.clone(),
                base,
                budget: limit,
                measured: value,
                status: match (limit, value) {
                    (None, _) => Status::Unbudgeted,
                    (_, None) => Status::Stale,
                    (Some(limit), Some(value)) => judge_counter(limit, base, value, accepted),
                },
            }
        })
        .collect()
}

/// Renders the comparison as Markdown, with `notes` below the table and hints only when needed.
pub(super) fn report(rows: &[Row], notes: &[String]) -> String {
    let change = |row: &Row, reference| {
        row.change_from(reference)
            .map_or_else(|| "-".to_owned(), |change| format!("{change:+.2}%"))
    };
    let mut text = format!(
        "## Performance budgets\n\nInstructions may grow {NOISE_PERCENT}% over the merge base and \
         {CEILING_HEADROOM_PERCENT}% over the budget, or a test's own larger tolerance. Work \
         counters may not grow over either. Improvements pass.\n\n\
         | Test | Metric | Merge base | Budget | Measured | vs base | vs budget | Status |\n\
         | --- | --- | ---: | ---: | ---: | ---: | ---: | --- |\n"
    );
    for row in rows {
        let _ = writeln!(
            text,
            "| `{}` | {} | {} | {} | {} | {} | {} | {} |",
            row.id,
            row.metric,
            count_cell(row.base),
            count_cell(row.budget),
            count_cell(row.measured),
            change(row, row.base),
            change(row, row.budget),
            row.label()
        );
    }
    let pending = rows
        .iter()
        .any(|row| match row.status {
            Status::Pending | Status::Unbudgeted => true,
            Status::Improved => row.budget.is_none(),
            _ => false,
        })
        .then_some(RECORD_HINT);
    let failed = rows
        .iter()
        .any(|row| row.status.fails())
        .then_some(FAILURE_HINT);
    for note in notes
        .iter()
        .map(String::as_str)
        .chain(pending)
        .chain(failed)
    {
        let _ = writeln!(text, "\n{note}");
    }
    text
}

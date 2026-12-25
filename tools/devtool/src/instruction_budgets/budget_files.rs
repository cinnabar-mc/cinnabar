//! Committed budgets, one JSON file per crate, and the counts one measurement run produces.

use super::{NOISE_PERCENT, error, io_error, percent_change};
use crate::DevtoolError;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, fs, path::Path};

/// Budget files by package name, relative to the workspace root.
pub(super) const BUDGET_DIR: &str = "tools/devtool/instruction-budgets";

/// Budgets by package, then by `<nextest binary id> <test name>`.
pub(super) type Budgets = BTreeMap<String, BTreeMap<String, Budget>>;

/// One test's committed limits.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Budget {
    /// Recorded instruction count; `null` until CI's first count is recorded.
    #[serde(deserialize_with = "Option::deserialize")]
    pub(super) instructions: Option<u64>,
    /// Allowed growth in percent for a test noisier than the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tolerance_percent: Option<f64>,
    /// Exact ceilings of the counters the test records.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) counters: BTreeMap<String, u64>,
}

impl Budget {
    /// Percent change in instructions this test's noise can explain.
    pub(super) fn tolerance(&self) -> f64 {
        self.tolerance_percent
            .unwrap_or_default()
            .max(NOISE_PERCENT)
    }
}

/// Everything one run measured, written as `counts.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Counts {
    /// `rustc -V` of the measuring toolchain.
    pub(super) toolchain: String,
    /// Cargo profile the tests were built with.
    pub(super) profile: String,
    /// Whether GitHub Actions measured them; only those counts may become budgets.
    pub(super) ci: bool,
    pub(super) tests: BTreeMap<String, Measurement>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Measurement {
    pub(super) instructions: u64,
    #[serde(default)]
    pub(super) counters: BTreeMap<String, u64>,
}

/// Which budgets a recording may change; neither ever raises one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Update {
    /// Fills pending and missing budgets and drops those without a test.
    pub(super) record: bool,
    /// Lowers budgets to improved counts.
    pub(super) ratchet: bool,
}

/// The package of a `<nextest binary id> <test name>` id.
pub(super) fn package_of(id: &str) -> &str {
    let binary = id.split(' ').next().unwrap_or(id);
    binary.split("::").next().unwrap_or(binary)
}

/// Reads every `<package>.json` in `directory`, rejecting ids that belong elsewhere.
pub(super) fn load(directory: &Path) -> Result<Budgets, DevtoolError> {
    let label = || format!("read {}", directory.display());
    let mut budgets = Budgets::new();
    for entry in fs::read_dir(directory).map_err(|source| io_error(label(), source))? {
        let path = entry.map_err(|source| io_error(label(), source))?.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        let package = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| error(format!("{} is not UTF-8", path.display())))?;
        let tests: BTreeMap<String, Budget> = read_json(&path)?;
        validate(package, &tests)
            .map_err(|problem| error(format!("{}: {problem}", path.display())))?;
        budgets.insert(package.to_owned(), tests);
    }
    Ok(budgets)
}

/// Checks that a crate's file holds only budgets for that crate's budget tests.
fn validate(package: &str, tests: &BTreeMap<String, Budget>) -> Result<(), String> {
    if tests.is_empty() {
        return Err("has no budgets; delete it".into());
    }
    for (id, budget) in tests {
        if package_of(id) != package {
            return Err(format!("`{id}` belongs in {}.json", package_of(id)));
        }
        let test = id.rsplit([':', ' ']).next().unwrap_or(id);
        if !test.starts_with(test_instructions::TEST_PREFIX) {
            return Err(format!("`{id}` is not a budget test"));
        }
        if budget
            .tolerance_percent
            .is_some_and(|percent| !percent.is_finite() || percent < 0.0)
        {
            return Err(format!("`{id}` has an invalid tolerance_percent"));
        }
    }
    Ok(())
}

/// Writes each crate's budgets and removes the file of a crate left without any.
pub(super) fn write(directory: &Path, budgets: &Budgets) -> Result<(), DevtoolError> {
    for (package, tests) in budgets {
        let path = directory.join(format!("{package}.json"));
        if tests.is_empty() {
            fs::remove_file(&path)
                .map_err(|source| io_error(format!("remove {}", path.display()), source))?;
        } else {
            write_json(&path, tests)?;
        }
    }
    Ok(())
}

/// Parses a JSON file, naming it in any failure.
pub(super) fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, DevtoolError> {
    let text = fs::read_to_string(path)
        .map_err(|source| io_error(format!("read {}", path.display()), source))?;
    serde_json::from_str(&text).map_err(|source| error(format!("{}: {source}", path.display())))
}

/// Writes stable, pretty-printed JSON ending in a newline.
pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), DevtoolError> {
    let mut text = serde_json::to_string_pretty(value)?;
    text.push('\n');
    fs::write(path, text).map_err(|source| io_error(format!("write {}", path.display()), source))
}

/// The budgets after `update`. No recorded limit ever rises: that takes a hand edit a reviewer sees.
pub(super) fn refresh(committed: &Budgets, measured: &Counts, update: Update) -> Budgets {
    let mut refreshed = committed.clone();
    if update.record {
        for tests in refreshed.values_mut() {
            tests.retain(|id, _| measured.tests.contains_key(id));
        }
        for (id, measurement) in &measured.tests {
            let budget = refreshed
                .entry(package_of(id).to_owned())
                .or_default()
                .entry(id.clone())
                .or_default();
            budget.instructions = budget.instructions.or(Some(measurement.instructions));
            budget
                .counters
                .retain(|name, _| measurement.counters.contains_key(name));
            for (name, &value) in &measurement.counters {
                budget.counters.entry(name.clone()).or_insert(value);
            }
        }
    }
    if update.ratchet {
        for (id, budget) in refreshed.values_mut().flatten() {
            let Some(measurement) = measured.tests.get(id) else {
                continue;
            };
            let tolerance = budget.tolerance();
            budget.instructions = budget.instructions.map(|recorded| {
                if percent_change(recorded, measurement.instructions) < -tolerance {
                    measurement.instructions
                } else {
                    recorded
                }
            });
            for (name, limit) in &mut budget.counters {
                if let Some(&value) = measurement.counters.get(name) {
                    *limit = value.min(*limit);
                }
            }
        }
    }
    refreshed
}

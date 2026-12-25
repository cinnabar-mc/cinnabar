use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use serde::Deserialize;

use crate::{ArchitectureError, policy::Policy, read};

const REQUIRED_COMPLETION_IDS: &[&str] = &[
    "P2.5-NATIVE-BIOME",
    "P2-CHUNK-PUBLICATION",
    "P2.7-ATMOSPHERE",
    "P3-MOVEMENT",
    "P3.4-INPUT-CAMERA",
    "P4.3-RIGS",
    "P4.4-LIVE-ACTOR",
    "P4.5-ITEM-ACTIONS",
    "P5.1-UI",
    "P5.2-HUD",
    "P5.3-CHAT",
    "P5.4-SCOREBOARD",
    "P5.5-INTERACTION-COMBAT-INVENTORY",
    "P5.6-FORMS",
    "P5.7-PARITY-PERF",
    "P5.8-SETTINGS",
];

/// Acceptance evidence for every completion ID, and for work that advances none.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    #[serde(rename = "gate")]
    gates: Vec<Gate>,
    #[serde(default, rename = "area")]
    areas: Vec<Area>,
}

/// One phase requirement. An absent evidence field means none is recorded.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Gate {
    id: String,
    phase: u8,
    title: String,
    status: Status,
    #[serde(default)]
    paths: Vec<String>,
    built: Option<String>,
    tests: Option<String>,
    review: Option<String>,
    witness: Option<String>,
    performance: Option<String>,
    #[serde(default)]
    open: Vec<String>,
    #[serde(default, rename = "area")]
    areas: Vec<Area>,
}

/// Evidence for one part of a gate, or for work outside every gate.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Area {
    title: String,
    #[serde(default)]
    paths: Vec<String>,
    built: Option<String>,
    tests: Option<String>,
    witness: Option<String>,
    #[serde(default)]
    open: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Open,
    /// Some acceptance is closed, but open items remain.
    Partial,
    Complete,
}

/// Requires every completion ID exactly once in its roadmap phase and once in a valid ledger.
pub(super) fn check_completion_plan(
    root: &Path,
    policy: &Policy,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let Some(plan) = &policy.completion_plan else {
        return Ok(());
    };
    let roadmap = read(&root.join(&plan.roadmap))?;
    let ledger = read(&root.join(&plan.ledger))?;
    diagnostics.extend(
        roadmap_failures(&roadmap)
            .into_iter()
            .map(|failure| format!("{}: {failure}", plan.roadmap)),
    );
    let failures = match toml::from_str::<Ledger>(&ledger) {
        Ok(ledger) => ledger_failures(root, &ledger),
        Err(error) => vec![error.to_string()],
    };
    diagnostics.extend(
        failures
            .into_iter()
            .map(|failure| format!("{}: {}", plan.ledger, failure.trim_end())),
    );
    Ok(())
}

fn roadmap_failures(roadmap: &str) -> Vec<String> {
    let tags = roadmap_tags(roadmap);
    let mut failures = Vec::new();
    for required_id in REQUIRED_COMPLETION_IDS {
        let phase = owning_phase(required_id);
        let count = tags.iter().filter(|(_, id)| id == required_id).count();
        let owned = tags
            .iter()
            .filter(|tag| **tag == (Some(phase), *required_id))
            .count();
        if count != 1 || owned != 1 {
            failures.push(format!(
                "{required_id}: exact roadmap tags={count}, phase {phase} tags={owned}"
            ));
        }
    }
    for (_, id) in tags {
        if !REQUIRED_COMPLETION_IDS.contains(&id) {
            failures.push(format!("{id}: unknown completion ID"));
        }
    }
    failures
}

fn ledger_failures(root: &Path, ledger: &Ledger) -> Vec<String> {
    let mut failures = Vec::new();
    for required_id in REQUIRED_COMPLETION_IDS {
        let count = ledger
            .gates
            .iter()
            .filter(|gate| gate.id == *required_id)
            .count();
        if count != 1 {
            failures.push(format!("{required_id}: ledger gates={count}, expected 1"));
        }
    }
    for gate in &ledger.gates {
        check_gate(root, gate, &mut failures);
    }
    let mut titles = BTreeSet::new();
    let nested = ledger.gates.iter().flat_map(|gate| &gate.areas);
    for area in nested.chain(&ledger.areas) {
        let title = &area.title;
        if !titles.insert(title) {
            failures.push(format!("area `{title}` is listed more than once"));
        }
        let texts = [
            Some(title),
            area.built.as_ref(),
            area.tests.as_ref(),
            area.witness.as_ref(),
        ]
        .into_iter()
        .flatten()
        .chain(&area.open);
        let entry = format!("area `{title}`");
        check_entry(root, &entry, &area.paths, texts, &mut failures);
    }
    failures
}

/// Checks a gate's phase, and that its status agrees with its evidence and open items.
fn check_gate(root: &Path, gate: &Gate, failures: &mut Vec<String>) {
    let id = gate.id.as_str();
    if !REQUIRED_COMPLETION_IDS.contains(&id) {
        failures.push(format!("{id}: unknown completion ID"));
    } else if gate.phase != owning_phase(id) {
        failures.push(format!(
            "{id}: listed in phase {}, but belongs to phase {}",
            gate.phase,
            owning_phase(id)
        ));
    }
    let evidence = [&gate.tests, &gate.review, &gate.witness, &gate.performance];
    let has_open = !gate.open.is_empty() || gate.areas.iter().any(|area| !area.open.is_empty());
    match gate.status {
        Status::Complete if has_open || evidence.iter().any(|field| field.is_none()) => {
            failures.push(format!(
                "{id}: complete needs tests, review, witness and performance, and no open item"
            ));
        }
        Status::Open | Status::Partial if !has_open => {
            failures.push(format!("{id}: an unfinished gate needs an open item"));
        }
        Status::Open | Status::Partial | Status::Complete => {}
    }
    let texts = [Some(&gate.title), gate.built.as_ref()]
        .into_iter()
        .chain(evidence.map(Option::as_ref))
        .flatten()
        .chain(&gate.open);
    check_entry(root, id, &gate.paths, texts, failures);
}

/// Rejects blank text and paths that name nothing inside the repository.
fn check_entry<'a>(
    root: &Path,
    entry: &str,
    paths: &[String],
    mut texts: impl Iterator<Item = &'a String>,
    failures: &mut Vec<String>,
) {
    if texts.any(|text| text.trim().is_empty()) {
        failures.push(format!("{entry}: has blank text"));
    }
    for path in paths {
        let local = Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if path.is_empty() || !local || !root.join(path).exists() {
            failures.push(format!("{entry}: path `{path}` is not in the repository"));
        }
    }
}

fn owning_phase(required_id: &str) -> u8 {
    match required_id.as_bytes().get(1) {
        Some(phase @ b'2'..=b'5') => phase - b'0',
        _ => unreachable!("required completion IDs must identify Phase 2 through Phase 5"),
    }
}

/// Every completion ID in inline code outside fences, with the phase section holding it.
fn roadmap_tags(roadmap: &str) -> Vec<(Option<u8>, &str)> {
    let mut current_phase = None;
    let mut fenced = false;
    let mut tags = Vec::new();

    for line in roadmap.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        if trimmed.starts_with("## ") {
            current_phase = phase_heading(trimmed);
        }
        tags.extend(
            inline_codes(line)
                .into_iter()
                .filter(|code| is_completion_id(code))
                .map(|id| (current_phase, id)),
        );
    }

    tags
}

fn phase_heading(line: &str) -> Option<u8> {
    let suffix = line.strip_prefix("## Phase ")?;
    let phase = suffix.as_bytes().first().copied()?;
    let boundary = suffix.as_bytes().get(1).copied();
    if matches!(phase, b'2'..=b'5') && boundary.is_none_or(|byte| !byte.is_ascii_digit()) {
        Some(phase - b'0')
    } else {
        None
    }
}

fn inline_codes(line: &str) -> Vec<&str> {
    let parts = line.split('`').collect::<Vec<_>>();
    if parts.len() < 3 {
        return Vec::new();
    }
    (1..parts.len() - 1)
        .step_by(2)
        .map(|index| parts[index])
        .collect()
}

/// Whether code reads as `P<phase>-NAME` or `P<phase>.<section>-NAME` for Phase 2 through 5.
fn is_completion_id(code: &str) -> bool {
    code.strip_prefix('P')
        .and_then(|code| code.split_once('-'))
        .is_some_and(|(phase, name)| {
            phase.starts_with(['2', '3', '4', '5'])
                && phase
                    .chars()
                    .all(|character| character.is_ascii_digit() || character == '.')
                && name.starts_with(|character: char| character.is_ascii_uppercase())
        })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// Runs the check on a valid roadmap and ledger after `edit` changes them.
    fn diagnostics(edit: impl Fn(&mut String, &mut String)) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let (mut roadmap, mut ledger) = (String::new(), String::new());
        for phase in 2..=5 {
            roadmap.push_str(&format!("## Phase {phase}\n"));
            for id in REQUIRED_COMPLETION_IDS {
                if owning_phase(id) == phase {
                    roadmap.push_str(&format!("- [ ] `{id}`\n"));
                    ledger.push_str(&gate(id));
                }
            }
        }
        edit(&mut roadmap, &mut ledger);
        fs::write(root.path().join("plan.md"), roadmap).unwrap();
        fs::write(root.path().join("gates.toml"), ledger).unwrap();
        fs::write(root.path().join("evidence.md"), "").unwrap();
        let policy = toml::from_str::<Policy>(
            "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[completion_plan]\nroadmap = 'plan.md'\nledger = 'gates.toml'",
        )
        .unwrap();
        let mut diagnostics = Vec::new();
        check_completion_plan(root.path(), &policy, &mut diagnostics).unwrap();
        diagnostics
    }

    /// A valid open gate with one area.
    fn gate(id: &str) -> String {
        format!(
            "[[gate]]\nid = \"{id}\"\nphase = {}\ntitle = \"Gate\"\nstatus = \"open\"\npaths = [\"evidence.md\"]\nopen = [\"live run\"]\n[[gate.area]]\ntitle = \"{id} area\"\n",
            owning_phase(id)
        )
    }

    /// Requires `edit` of the ledger to report `problem` against the ledger.
    fn assert_ledger_problem(problem: &str, edit: impl Fn(&mut String)) {
        let found = diagnostics(|_, ledger| {
            let valid = ledger.clone();
            edit(ledger);
            assert_ne!(*ledger, valid, "{problem}: the edit changed nothing");
        });
        assert!(
            found
                .iter()
                .any(|line| line.starts_with("gates.toml: ") && line.contains(problem)),
            "{problem}: {found:?}"
        );
    }

    #[test]
    fn each_required_id_once_is_a_valid_contract() {
        assert_eq!(diagnostics(|_, _| {}), [""; 0]);
    }

    #[test]
    fn a_missing_duplicate_or_unknown_gate_is_reported() {
        let id = "P3-MOVEMENT";
        assert_ledger_problem("P3-MOVEMENT: ledger gates=0", |ledger| {
            *ledger = ledger.replace(&gate(id), "");
        });
        assert_ledger_problem("P3-MOVEMENT: ledger gates=2", |ledger| {
            ledger.push_str(&gate(id));
        });
        assert_ledger_problem("P3-MOVEMENT-OLD: unknown completion ID", |ledger| {
            ledger.push_str(&gate(id).replace(id, "P3-MOVEMENT-OLD"));
        });
    }

    /// Each edit breaks one line of the first gate, `P2.5-NATIVE-BIOME`.
    #[test]
    fn each_broken_field_is_reported() {
        for (from, to, problem) in [
            ("phase = 2", "phase = 3", "belongs to phase 2"),
            ("title = \"Gate\"\n", "", "missing field `title`"),
            ("title = \"Gate\"", "title = \" \"", "has blank text"),
            (
                "title = \"Gate\"",
                "note = \"Gate\"",
                "unknown field `note`",
            ),
            ("status = \"open\"", "status = \"done\"", "unknown variant"),
            (
                "status = \"open\"",
                "status = \"complete\"",
                "complete needs",
            ),
            ("evidence.md", "absent.md", "path `absent.md` is not in"),
            ("evidence.md", ".", "path `.` is not in"),
            ("evidence.md", "/", "path `/` is not in"),
            ("[\"live run\"]", "[]", "needs an open item"),
            ("live run", "", "has blank text"),
            // Keeping both sides of a conflicting edit must not pass.
            ("phase = 2", "phase = 2\nphase = 2", "duplicate key"),
            (
                "P2.5-NATIVE-BIOME area",
                "P3-MOVEMENT area",
                "area `P3-MOVEMENT area` is listed more than once",
            ),
        ] {
            assert_ledger_problem(problem, |ledger| *ledger = ledger.replacen(from, to, 1));
        }
    }

    #[test]
    fn a_complete_gate_needs_every_evidence_field_and_no_open_item() {
        let complete = "status = \"complete\"\ntests = \"t\"\nreview = \"r\"\nwitness = \"w\"\nperformance = \"p\"";
        let close = |ledger: &mut String| {
            *ledger = ledger.replacen("status = \"open\"", complete, 1).replacen(
                "open = [\"live run\"]\n",
                "",
                1,
            );
        };
        assert_eq!(diagnostics(|_, ledger| close(ledger)), [""; 0]);
        assert_ledger_problem("P2.5-NATIVE-BIOME: complete needs", |ledger| {
            close(ledger);
            *ledger = ledger.replacen("witness = \"w\"\n", "", 1);
        });
        assert_ledger_problem("P2.5-NATIVE-BIOME: complete needs", |ledger| {
            close(ledger);
            *ledger = ledger.replacen("area\"\n", "area\"\nopen = [\"live run\"]\n", 1);
        });
    }

    #[test]
    fn suffixed_requirement_id_does_not_satisfy_roadmap_contract() {
        assert_eq!(
            diagnostics(|roadmap, _| {
                *roadmap = roadmap.replace("`P3-MOVEMENT`", "`P3-MOVEMENT-OLD`");
            }),
            [
                "plan.md: P3-MOVEMENT: exact roadmap tags=0, phase 3 tags=0",
                "plan.md: P3-MOVEMENT-OLD: unknown completion ID",
            ]
        );
    }

    #[test]
    fn misplaced_prose_reference_does_not_satisfy_roadmap_contract() {
        assert_eq!(
            diagnostics(|roadmap, _| {
                *roadmap = roadmap.replace("`P3-MOVEMENT`", "").replacen(
                    "## Phase 2",
                    "## Phase 2\nHistorical prose reference: `P3-MOVEMENT`.",
                    1,
                );
            }),
            ["plan.md: P3-MOVEMENT: exact roadmap tags=1, phase 3 tags=0"]
        );
    }
}

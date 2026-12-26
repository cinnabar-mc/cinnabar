use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path},
};

use serde::Deserialize;

use crate::{
    ArchitectureError,
    policy::{CompletionPlan, Policy},
    read, read_policy,
};

mod witnesses;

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

/// One domain's acceptance evidence and live gaps, or every domain's once aggregated.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    #[serde(default, rename = "gate")]
    gates: Vec<Gate>,
    #[serde(default, rename = "area")]
    areas: Vec<Area>,
    #[serde(default, rename = "gap")]
    gaps: Vec<Gap>,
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

/// Missing behavior or evidence, deleted by the change that closes it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Gap {
    /// `<domain>-<slug>`, unique across every domain.
    id: String,
    #[serde(rename = "kind")]
    _kind: GapKind,
    /// The completion ID this gap keeps open.
    gate: Option<String>,
    paths: Vec<String>,
    summary: String,
    closes_when: String,
}

/// Validated by deserialization alone.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum GapKind {
    /// Behavior known to be missing or wrong.
    Defect,
    /// An approximation or bound of our own.
    Provisional,
    /// Implemented without a matching retail comparison or acceptance run.
    Unverified,
    /// A budget without a hardware capture.
    Unmeasured,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Open,
    /// Some acceptance is closed, but open items remain.
    Partial,
    Complete,
}

/// Requires every completion ID exactly once in its roadmap phase and once across valid domain
/// ledgers, which the roadmap's links must match.
pub(super) fn check_completion_plan(
    root: &Path,
    policy: &Policy,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let Some(plan) = &policy.completion_plan else {
        return Ok(());
    };
    let ledger = read_ledger(root, plan, diagnostics)?;
    witnesses::check_directory(
        root,
        &root.join(&plan.ledger).with_file_name("witnesses"),
        policy,
        &ledger,
        diagnostics,
    )
}

/// Checks one witness against the checkout's target, domain ledgers and test sources.
pub fn verify_witness(
    root: &Path,
    path: &Path,
    fixture: Option<&[u8]>,
) -> Result<Vec<String>, ArchitectureError> {
    let policy = read_policy(&root.join("tools/architecture/policy.toml"))?;
    let Some(plan) = &policy.completion_plan else {
        return Ok(vec!["missing completion plan".into()]);
    };
    let mut diagnostics = Vec::new();
    let ledger = read_ledger(root, plan, &mut diagnostics)?;
    if let Some(mut checks) = witnesses::Checks::new(root, &policy, &ledger, &mut diagnostics)? {
        checks.check_file(path, fixture, &mut diagnostics)?;
    }
    Ok(diagnostics)
}

/// Collects gate and gap identities while enforcing the roadmap contract.
fn read_ledger(
    root: &Path,
    plan: &CompletionPlan,
    diagnostics: &mut Vec<String>,
) -> Result<Ledger, ArchitectureError> {
    let roadmap = read(&root.join(&plan.roadmap))?;
    diagnostics.extend(
        roadmap_failures(&roadmap)
            .into_iter()
            .map(|failure| format!("{}: {failure}", plan.roadmap)),
    );
    let domains = domains(&root.join(&plan.ledger))?;
    let linked = linked_domains(&roadmap, &plan.roadmap, &plan.ledger);
    for domain in &linked {
        if !domains.contains(*domain) {
            diagnostics.push(format!(
                "{}: links missing `{}/{domain}.toml`",
                plan.roadmap, plan.ledger
            ));
        }
    }
    let mut ledger = Ledger::default();
    for domain in &domains {
        let path = format!("{}/{domain}.toml", plan.ledger);
        if !linked.contains(domain.as_str()) {
            diagnostics.push(format!("{}: does not link `{path}`", plan.roadmap));
        }
        match toml::from_str::<Ledger>(&read(&root.join(&path))?) {
            Ok(found) => {
                diagnostics.extend(
                    misnamed_gaps(domain, &found.gaps).map(|failure| format!("{path}: {failure}")),
                );
                ledger.gates.extend(found.gates);
                ledger.areas.extend(found.areas);
                ledger.gaps.extend(found.gaps);
            }
            Err(error) => {
                diagnostics.push(format!("{path}: {}", error.to_string().trim_end()));
            }
        }
    }
    diagnostics.extend(
        ledger_failures(root, &ledger)
            .into_iter()
            .map(|failure| format!("{}: {failure}", plan.ledger)),
    );
    Ok(ledger)
}

/// The names of the `<domain>.toml` files in `directory`.
fn domains(directory: &Path) -> Result<BTreeSet<String>, ArchitectureError> {
    let failed = |source| ArchitectureError::Read {
        path: directory.to_path_buf(),
        source,
    };
    let mut domains = BTreeSet::new();
    for entry in fs::read_dir(directory).map_err(failed)? {
        let name = entry.map_err(failed)?.file_name();
        if let Some(domain) = name.to_string_lossy().strip_suffix(".toml") {
            domains.insert(domain.to_owned());
        }
    }
    Ok(domains)
}

/// The domains whose `<domain>.toml` in `ledger` the roadmap links, relative to its own directory.
fn linked_domains<'a>(roadmap: &'a str, roadmap_path: &str, ledger: &str) -> BTreeSet<&'a str> {
    let directory = roadmap_path
        .rsplit_once('/')
        .map_or("", |(directory, _)| directory);
    let relative = ledger
        .strip_prefix(directory)
        .map_or(ledger, |path| path.trim_start_matches('/'));
    let link = format!("]({relative}/");
    roadmap
        .split(link.as_str())
        .skip(1)
        .filter_map(|rest| {
            rest.split([')', '#', ' '])
                .next()
                .and_then(|file| file.strip_suffix(".toml"))
        })
        .collect()
}

/// Gap IDs other than the lowercase name of the domain file holding them, a hyphen and a slug.
fn misnamed_gaps<'a>(domain: &'a str, gaps: &'a [Gap]) -> impl Iterator<Item = String> + 'a {
    gaps.iter()
        .filter(move |gap| {
            let slug = gap
                .id
                .strip_prefix(domain)
                .and_then(|rest| rest.strip_prefix('-'));
            !is_slug(&gap.id) || slug.is_none_or(|slug| !is_slug(slug))
        })
        .map(move |gap| {
            format!(
                "gap `{}` must be named `{domain}-<slug>` in lowercase",
                gap.id
            )
        })
}

/// Whether `slug` holds only lowercase ASCII letters, digits and inner hyphens.
fn is_slug(slug: &str) -> bool {
    !slug.is_empty()
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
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
        check_gate(root, gate, &ledger.gaps, &mut failures);
    }
    check_gaps(root, &ledger.gaps, &mut failures);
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

/// Checks each gap's identity, gate, paths and text.
fn check_gaps(root: &Path, gaps: &[Gap], failures: &mut Vec<String>) {
    let mut ids = BTreeSet::new();
    for gap in gaps {
        let entry = format!("gap `{}`", gap.id);
        if !ids.insert(&gap.id) {
            failures.push(format!("{entry} is listed more than once"));
        }
        if let Some(gate) = &gap.gate
            && !REQUIRED_COMPLETION_IDS.contains(&gate.as_str())
        {
            failures.push(format!("{entry}: unknown completion ID {gate}"));
        }
        if gap.paths.is_empty() {
            failures.push(format!("{entry}: needs a path"));
        }
        let texts = [&gap.summary, &gap.closes_when].into_iter();
        check_entry(root, &entry, &gap.paths, texts, failures);
    }
}

/// Checks a gate's phase, and that its status agrees with its evidence, open items and gaps.
fn check_gate(root: &Path, gate: &Gate, gaps: &[Gap], failures: &mut Vec<String>) {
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
    let gaps = gaps
        .iter()
        .filter(|gap| gap.gate.as_deref() == Some(id))
        .map(|gap| gap.id.as_str())
        .collect::<Vec<_>>();
    let has_open = !gate.open.is_empty() || gate.areas.iter().any(|area| !area.open.is_empty());
    match gate.status {
        Status::Complete if !gaps.is_empty() => {
            failures.push(format!("{id}: complete, but still has {}", gaps.join(", ")));
        }
        Status::Complete if has_open || evidence.iter().any(|field| field.is_none()) => {
            failures.push(format!(
                "{id}: complete needs tests, review, witness and performance, and no open item"
            ));
        }
        Status::Open | Status::Partial if !has_open && gaps.is_empty() => {
            failures.push(format!(
                "{id}: an unfinished gate needs an open item or gap"
            ));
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

    /// Runs the check on a valid roadmap and `gates/world.toml` after `edit` changes them, with a
    /// valid gate-free `gates/ui.toml` beside it.
    fn diagnostics(edit: impl Fn(&mut String, &mut String)) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let mut roadmap = "[World](gates/world.toml)\n[UI](gates/ui.toml)\n".to_owned();
        let mut ledger = String::new();
        for phase in 2..=5 {
            roadmap.push_str(&format!("## Phase {phase}\n"));
            for id in REQUIRED_COMPLETION_IDS {
                if owning_phase(id) == phase {
                    roadmap.push_str(&format!("- [ ] `{id}`\n"));
                    ledger.push_str(&gate(id));
                }
            }
        }
        ledger.push_str(&gap("world-gap", "gate = \"P3-MOVEMENT\"\n"));
        edit(&mut roadmap, &mut ledger);
        fs::create_dir_all(root.path().join("docs/gates")).unwrap();
        for (path, text) in [
            ("docs/roadmap.md", roadmap),
            ("docs/gates/world.toml", ledger),
            ("docs/gates/ui.toml", gap("ui-gap", "")),
            ("evidence.md", String::new()),
        ] {
            fs::write(root.path().join(path), text).unwrap();
        }
        let policy = toml::from_str::<Policy>(
            "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[completion_plan]\nroadmap = 'docs/roadmap.md'\nledger = 'docs/gates'",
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

    /// A valid gap; `gate` is empty or its `gate` line.
    fn gap(id: &str, gate: &str) -> String {
        format!(
            "[[gap]]\nid = \"{id}\"\nkind = \"defect\"\n{gate}paths = [\"evidence.md\"]\nsummary = \"Wrong.\"\ncloses_when = \"Right.\"\n"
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
                .any(|line| line.starts_with("docs/gates") && line.contains(problem)),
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
            ("[\"live run\"]", "[]", "needs an open item or gap"),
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
        assert_ledger_problem(
            "P2.5-NATIVE-BIOME: complete, but still has world-gap",
            |ledger| {
                close(ledger);
                *ledger = ledger.replace("gate = \"P3-MOVEMENT\"", "gate = \"P2.5-NATIVE-BIOME\"");
            },
        );
    }

    /// Each edit breaks one line of `world-gap`.
    #[test]
    fn each_broken_gap_field_is_reported() {
        let valid = gap("world-gap", "gate = \"P3-MOVEMENT\"\n");
        for (from, to, problem) in [
            (
                "world-gap",
                "ui-gap",
                "gap `ui-gap` must be named `world-<slug>`",
            ),
            (
                "world-gap",
                "ui-gap",
                "gap `ui-gap` is listed more than once",
            ),
            ("world-gap", "world-", "gap `world-` must be named"),
            ("\"defect\"", "\"bug\"", "unknown variant `bug`"),
            ("kind = \"defect\"\n", "", "missing field `kind`"),
            ("P3-MOVEMENT", "P3-OLD", "unknown completion ID P3-OLD"),
            ("[\"evidence.md\"]", "[]", "gap `world-gap`: needs a path"),
            ("evidence.md", "absent.md", "path `absent.md` is not in"),
            ("Wrong.", " ", "gap `world-gap`: has blank text"),
            ("Right.", "", "gap `world-gap`: has blank text"),
            (
                "closes_when = \"Right.\"\n",
                "",
                "missing field `closes_when`",
            ),
            ("kind =", "note = \"n\"\nkind =", "unknown field `note`"),
        ] {
            assert_ledger_problem(problem, |ledger| {
                *ledger = ledger.replace(&valid, &valid.replacen(from, to, 1));
            });
        }
    }

    #[test]
    fn a_gap_id_without_a_valid_slug_is_reported() {
        for id in [
            "world- ",
            "world-a b",
            "world-gap ",
            "world--gap",
            "world-gap-",
            "world-Gap",
            "world-g_p",
            "world-gäp",
        ] {
            assert_ledger_problem(&format!("gap `{id}` must be named"), |ledger| {
                *ledger = ledger.replace("world-gap", id);
            });
        }
        assert_eq!(
            diagnostics(|_, ledger| *ledger = ledger.replace("world-gap", "world-1-gap-2")),
            [""; 0]
        );
    }

    /// A ledger with an uppercase file name would otherwise let uppercase IDs through.
    #[test]
    fn a_gap_id_with_an_uppercase_domain_is_reported() {
        let ledger = toml::from_str::<Ledger>(&gap("UI-gap", "")).unwrap();
        assert_eq!(
            misnamed_gaps("UI", &ledger.gaps).collect::<Vec<_>>(),
            ["gap `UI-gap` must be named `UI-<slug>` in lowercase"]
        );
    }

    #[test]
    fn a_gap_alone_keeps_an_unfinished_gate_open() {
        assert_eq!(
            diagnostics(|_, ledger| {
                let gate = gate("P3-MOVEMENT");
                *ledger = ledger.replace(&gate, &gate.replace("[\"live run\"]", "[]"));
            }),
            [""; 0]
        );
    }

    #[test]
    fn a_domain_ledger_the_roadmap_does_not_link_is_reported() {
        assert_eq!(
            diagnostics(|roadmap, _| {
                *roadmap = roadmap.replace("[UI](gates/ui.toml)", "`gates/ui.toml`");
            }),
            ["docs/roadmap.md: does not link `docs/gates/ui.toml`"]
        );
    }

    /// Deleting a ledger would otherwise drop its gaps unnoticed.
    #[test]
    fn a_linked_domain_ledger_that_is_missing_is_reported() {
        for target in ["gates/audio.toml", "gates/audio.toml#playback"] {
            assert_eq!(
                diagnostics(|roadmap, _| roadmap.push_str(&format!("[Audio]({target})\n"))),
                ["docs/roadmap.md: links missing `docs/gates/audio.toml`"]
            );
        }
    }

    #[test]
    fn suffixed_requirement_id_does_not_satisfy_roadmap_contract() {
        assert_eq!(
            diagnostics(|roadmap, _| {
                *roadmap = roadmap.replace("`P3-MOVEMENT`", "`P3-MOVEMENT-OLD`");
            }),
            [
                "docs/roadmap.md: P3-MOVEMENT: exact roadmap tags=0, phase 3 tags=0",
                "docs/roadmap.md: P3-MOVEMENT-OLD: unknown completion ID",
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
            ["docs/roadmap.md: P3-MOVEMENT: exact roadmap tags=1, phase 3 tags=0"]
        );
    }
}

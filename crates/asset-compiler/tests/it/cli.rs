//! What scripts and installers read from the `assetc` executable's stdout.

use std::{path::Path, process::Command};

use assets::carriers::{ENTITY_FACTS, OREUI_ICONS};
use serde_json::Value;

/// Runs `assetc prepare` for one carrier, which must not need the sample pack, and returns its
/// stdout.
fn prepare(carrier: &str, out: &Path, flags: &[&str]) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO_BIN_EXE_assetc"))
        .args(["prepare", "--only", carrier])
        .arg("--root")
        .arg(root)
        .arg("--out")
        .arg(out)
        .args(flags)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_check_says_whether_the_carriers_are_current() {
    let out = tempfile::tempdir().unwrap();
    let run = |flags: &[&str]| prepare(ENTITY_FACTS.name, out.path(), flags);
    let check = || serde_json::from_str::<Value>(&run(&["--check"])).unwrap();
    let stale = check();
    assert_eq!(stale["current"], false);
    assert_eq!(stale["stale"], serde_json::json!([ENTITY_FACTS.name]));
    assert_eq!(stale["needs_pack"], false);
    assert_eq!(stale["needs_java_font"], false);
    run(&[]);
    let current = check();
    assert_eq!(current["current"], true);
    assert_eq!(current["stale"], serde_json::json!([]));
}

/// The icons also report what they compiled, which event readers must be able to parse.
#[test]
fn json_progress_has_only_events_and_plain_progress_ends_with_a_summary() {
    for (carrier, expected) in [
        (ENTITY_FACTS.name, ["plan", "start", "done"].as_slice()),
        (OREUI_ICONS.name, &["plan", "start", "note", "done"]),
    ] {
        let out = tempfile::tempdir().unwrap();
        let run = |flags: &[&str]| prepare(carrier, out.path(), flags);
        let events: Vec<_> = run(&["--json"])
            .lines()
            .map(|line| {
                let event: Value =
                    serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}"));
                event["event"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(events, expected);
        // A current set still plans, and still says nothing in plain text.
        assert_eq!(run(&["--json"]).lines().count(), 1);
        let plain = run(&[]);
        let summary = plain.lines().last().unwrap();
        assert!(
            summary.starts_with("prepare: 0 rebuilt, 1 current"),
            "{plain}"
        );
    }
}

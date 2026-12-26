use super::*;

const WITNESS: &str = r#"
schema = 1
id = "example"
gap_ids = ["world-gap", "P3-MOVEMENT"]
protocol_version = 42
retail_build = "offline"
status = "offline"
test = "check.rs::cases::covers_it"
mutant = "shift"
fixture_sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
expected_packets = []
expected_rects = []
expected_probes = [{ id = "sample", region = [0, 0, 1, 1], rgba = [1, 2, 3, 4] }]
waivers = []
"#;

/// Runs the witness gate with a small local test, target and ledger.
fn diagnostics(witness: &str, extra: Option<&str>) -> Vec<String> {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("witnesses");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("example.toml"), witness).unwrap();
    if let Some(name) = extra {
        fs::write(directory.join(name), witness).unwrap();
    }
    fs::write(
        root.path().join("check.rs"),
        "mod cases { #[test] fn covers_it() {} fn helper() {} /* #[test] fn fake() {} */ }",
    )
    .unwrap();
    fs::write(
        root.path().join("target.json"),
        r#"{"wire_protocol":42,"game_version":"1.2"}"#,
    )
    .unwrap();
    let ledger: Ledger = toml::from_str(
        r#"
        [[gate]]
        id = "P3-MOVEMENT"
        phase = 3
        title = "Gate"
        status = "open"
        [[gap]]
        id = "world-gap"
        kind = "unverified"
        paths = ["check.rs"]
        summary = "Untested."
        closes_when = "Measured."
    "#,
    )
    .unwrap();
    let policy: Policy = toml::from_str(
        r#"
        production_rust_max = 1
        module_root_max = 1
        powershell_max = 1
        test_max = 1
        [versioned_data]
        target = "target.json"
        directories = []
    "#,
    )
    .unwrap();
    let mut found = Vec::new();
    check_directory(root.path(), &directory, &policy, &ledger, &mut found).unwrap();
    found
}

#[test]
fn a_witness_may_reference_a_gap_and_a_gate() {
    assert!(diagnostics(WITNESS, None).is_empty());
}

#[test]
fn only_visible_toml_files_participate_in_duplicate_checks() {
    for file in [".DS_Store", ".backup.toml", "notes.txt"] {
        assert!(diagnostics(WITNESS, Some(file)).is_empty(), "{file}");
    }
    let found = diagnostics(WITNESS, Some("other.toml"));
    assert!(
        found.iter().any(|d| d.contains("duplicate witness id")),
        "{found:?}"
    );
}

#[test]
fn the_repository_artifact_gate_rejects_packs_beside_witnesses() {
    let policy: Policy = toml::from_str(include_str!("../../../policy.toml")).unwrap();
    let root = Path::new(".");
    let mut found = Vec::new();
    crate::sources::check_artifacts(
        root,
        &policy,
        &[root.join("docs/evidence/witnesses/pack.mcpack")],
        &mut found,
    );
    assert!(
        found
            .iter()
            .any(|d| d.contains("forbidden artifact pattern"))
    );
}

#[test]
fn retail_verification_requires_the_target_release_with_an_optional_build_number() {
    let retail = WITNESS.replace("status = \"offline\"", "status = \"retail_verified\"");
    for build in ["1.2", "1.2.7"] {
        assert!(
            diagnostics(&retail.replace("offline", build), None).is_empty(),
            "{build}"
        );
    }
    for build in ["0.0", "1.20", "1.2.7.1"] {
        let found = diagnostics(&retail.replace("offline", build), None);
        assert!(
            found
                .iter()
                .any(|d| d.contains("stale_version: retail build")),
            "{build}: {found:?}"
        );
    }
}

#[test]
fn rejects_stale_unanchored_or_embedded_evidence() {
    for (from, to, problem) in [
        ("schema = 1", "schema = 2", "unsupported witness schema"),
        ("world-gap", "missing", "unknown gap or gate"),
        ("offline", "textures.png", "invalid retail_build"),
        (
            "status = \"offline\"",
            "status = \"retail_verified\"",
            "invalid retail_build",
        ),
        ("42", "43", "stale_version"),
        ("shift", " ", "invalid mutant"),
        ("shift", "pack.png", "invalid mutant"),
        (
            "waivers = []",
            "waivers = ['game.mcpack']",
            "waiver identifiers",
        ),
        (
            "waivers = []",
            "waivers = []\nasset = 'pack.png'",
            "unknown field",
        ),
        ("covers_it", "absent", "no repository test"),
        ("covers_it", "fake", "no repository test"),
        ("covers_it", "helper", "no repository test"),
        ("cases::", "", "no repository test"),
        ("check.rs", "../check.rs", "no repository test"),
        ("check.rs", "missing.rs", "no repository test"),
        ("012345", "xx", "invalid fixture_sha256"),
        (
            "status = \"offline\"",
            "status = \"unknown\"",
            "unknown variant",
        ),
    ] {
        let found = diagnostics(&WITNESS.replacen(from, to, 1), None);
        assert!(
            found.iter().any(|d| d.contains(problem)),
            "{from} -> {to}: {found:?}"
        );
    }
}

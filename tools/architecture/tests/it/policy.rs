use std::{fs, io::Write as _, path::Path};

use architecture::check_repository;

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create fixture parent");
    }
    fs::write(path, contents).expect("write fixture");
}

fn fixture_policy(root: &Path) -> std::path::PathBuf {
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/alpha','crates/beta']\n",
    );
    let policy = root.join("policy.toml");
    write(
        &policy,
        r#"
production_rust_max = 5
module_root_max = 4
powershell_max = 5
test_max = 6
forbidden_artifacts = ["**/*.exe", "**/*.png"]

[[vendored]]
path = "vendor/"
ownership_record = "vendor/UPSTREAM.md"

[[owned_artifacts]]
path = "art/"
ownership_record = "NOTICES.md"

[[crates]]
name = "alpha"
path = "crates/alpha"
allowed_dependencies = []
forbidden_dependencies = ["bevy", "wgpu"]

[[crates]]
name = "beta"
path = "crates/beta"
allowed_dependencies = []

[[markers]]
literal = "CINNABAR_READY"
kind = "parsed"
producer = "app/src/acceptance/markers.rs"
consumer = "scripts/acceptance/Markers.ps1"
"#,
    );
    policy
}

#[test]
fn rejects_each_structural_policy_violation_with_sorted_diagnostics() {
    let temp = tempfile::tempdir().expect("fixture root");
    let root = temp.path();
    let policy = fixture_policy(root);
    write(
        &root.join("crates/alpha/Cargo.toml"),
        "[package]\nname='alpha'\nversion='0.1.0'\n[build-dependencies]\nbevy='1'\n[target.'cfg(windows)'.dependencies]\nrenamed={package='beta',path='../beta'}\n[dev-dependencies]\nwgpu='1'\n",
    );
    write(
        &root.join("crates/beta/Cargo.toml"),
        "[package]\nname='beta'\nversion='0.1.0'\n",
    );
    write(
        &root.join("crates/alpha/src/lib.rs"),
        "pub use hidden::*;\npub fn exposed_for_test() {}\npub fn for_test() {}\nuse crate::*;\ninclude!(\"fragment.rs\");\ninclude!(concat!(env!(\"OUT_DIR\"), \"/generated.rs\"));\n",
    );
    write(
        &root.join("app/src/acceptance/markers.rs"),
        "const A: &str = \"CINNABAR_READY\";\nconst B: &str = \"CINNABAR_READY\";\n",
    );
    write(
        &root.join("scripts/acceptance/Markers.ps1"),
        "$marker = 'CINNABAR_READY'\n",
    );
    write(&root.join("app/captured.png"), "not really an image");
    write(&root.join("art/sky.png"), "original art");
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/alpha','crates/beta','crates/gamma']\n",
    );

    let diagnostics = check_repository(root, &policy).expect("run checker");
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("forbidden dependency `bevy`"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("local dependency `beta` is absent from the allowlist"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("matches forbidden artifact pattern"))
    );
    assert!(
        !diagnostics
            .iter()
            .any(|line| line.starts_with("art/sky.png"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("owned artifact path `art/` is not named"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("workspace member `crates/gamma` has no crate rule"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("missing ownership record"))
    );
    // The engine is denied by default, so a development dependency counts too.
    assert!(
        diagnostics
            .iter()
            .any(|line| line == "alpha: forbidden dependency path `alpha -> wgpu`")
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("glob re-export"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("test-only public API"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("crate-wide private preludes"))
    );
    // Only the first-party fragment: build-script output in `OUT_DIR` is generated code.
    let fragments: Vec<_> = diagnostics
        .iter()
        .filter(|line| line.contains("source fragments"))
        .collect();
    assert_eq!(
        fragments,
        ["crates/alpha/src/lib.rs:5: first-party Rust source fragments are forbidden"]
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("exceeds module-root limit"))
    );
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("producer count 2"))
    );
    assert!(diagnostics.windows(2).all(|pair| pair[0] <= pair[1]));
}

#[test]
fn resolves_inherited_workspace_dependencies_before_enforcing_edges() {
    let temp = tempfile::tempdir().expect("fixture root");
    let root = temp.path();
    let policy = fixture_policy(root);
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers=['crates/alpha','crates/beta']\n[workspace.dependencies]\nrenamed={package='beta',path='crates/beta'}\n",
    );
    write(
        &root.join("crates/alpha/Cargo.toml"),
        "[package]\nname='alpha'\nversion='0.1.0'\n[target.'cfg(windows)'.build-dependencies]\nrenamed.workspace=true\n",
    );
    write(
        &root.join("crates/beta/Cargo.toml"),
        "[package]\nname='beta'\nversion='0.1.0'\n",
    );
    write(&root.join("crates/alpha/src/lib.rs"), "pub fn api() {}\n");
    write(
        &root.join("app/src/acceptance/markers.rs"),
        "const A: &str = \"CINNABAR_READY\";\n",
    );
    write(
        &root.join("scripts/acceptance/Markers.ps1"),
        "$marker = 'CINNABAR_READY'\n",
    );
    write(
        &root.join("vendor/UPSTREAM.md"),
        "owned upstream snapshot\n",
    );
    write(&root.join("NOTICES.md"), "art/: original\n");

    let diagnostics = check_repository(root, &policy).expect("run checker");
    assert!(
        diagnostics
            .iter()
            .any(|line| line.contains("local dependency `beta` is absent from the allowlist"))
    );
}

#[test]
fn permits_declared_vendor_and_log_only_markers() {
    let temp = tempfile::tempdir().expect("fixture root");
    let root = temp.path();
    let policy = fixture_policy(root);
    write(
        &root.join("vendor/UPSTREAM.md"),
        "owned upstream snapshot\n",
    );
    write(&root.join("NOTICES.md"), "art/: original\n");
    write(&root.join("vendor/generated.rs"), &"line\n".repeat(50));
    write(&root.join(".local/captured.png"), "ignored local artifact");
    write(&root.join("art/sky.png"), "original art");
    write(
        &root.join("crates/alpha/Cargo.toml"),
        "[package]\nname='alpha'\nversion='0.1.0'\n",
    );
    write(
        &root.join("crates/beta/Cargo.toml"),
        "[package]\nname='beta'\nversion='0.1.0'\n",
    );
    write(&root.join("crates/alpha/src/lib.rs"), "pub fn api() {}\n");
    write(
        &root.join("app/src/acceptance/markers.rs"),
        "const A: &str = \"CINNABAR_READY\";\n",
    );
    write(
        &root.join("scripts/acceptance/Markers.ps1"),
        "$marker = 'CINNABAR_READY'\n",
    );

    assert_eq!(
        check_repository(root, &policy).expect("run checker"),
        Vec::<String>::new()
    );
}

#[test]
fn grandfathered_line_baseline_allows_only_the_recorded_size() {
    let temp = tempfile::tempdir().expect("fixture root");
    let root = temp.path();
    let policy = fixture_policy(root);
    fs::OpenOptions::new()
        .append(true)
        .open(&policy)
        .expect("open fixture policy")
        .write_all(b"\n[[line_baselines]]\npath = 'crates/alpha/tests/large.rs'\nmax = 8\n")
        .expect("append line baseline");
    write(
        &root.join("crates/alpha/Cargo.toml"),
        "[package]\nname='alpha'\nversion='0.1.0'\n",
    );
    write(
        &root.join("crates/beta/Cargo.toml"),
        "[package]\nname='beta'\nversion='0.1.0'\n",
    );
    write(
        &root.join("crates/alpha/tests/large.rs"),
        &"// line\n".repeat(8),
    );
    write(
        &root.join("app/src/acceptance/markers.rs"),
        "const A: &str = \"CINNABAR_READY\";\n",
    );
    write(
        &root.join("scripts/acceptance/Markers.ps1"),
        "$marker = 'CINNABAR_READY'\n",
    );
    write(
        &root.join("vendor/UPSTREAM.md"),
        "owned upstream snapshot\n",
    );
    write(&root.join("NOTICES.md"), "art/: original\n");

    assert_eq!(
        check_repository(root, &policy).expect("run checker at baseline"),
        Vec::<String>::new()
    );
    write(
        &root.join("crates/alpha/tests/large.rs"),
        &"// line\n".repeat(9),
    );
    let diagnostics = check_repository(root, &policy).expect("run checker above baseline");
    assert!(diagnostics.iter().any(|line| {
        line.contains("crates/alpha/tests/large.rs: 9 lines exceeds grandfathered baseline 8")
    }));
}

/// Runs the gate on `alpha -> beta -> bevy_ecs` under the given engine allowlist.
fn engine_diagnostics(engine_crates: &str) -> Vec<String> {
    let temp = tempfile::tempdir().expect("fixture root");
    let root = temp.path();
    write(
        &root.join("Cargo.toml"),
        "[workspace]\nmembers=['alpha','beta','gamma']\n",
    );
    for (name, dependencies) in [
        ("alpha", "beta={path='../beta'}"),
        ("beta", "engine={package='bevy_ecs',version='1'}"),
        ("gamma", "serde='1'"),
    ] {
        write(
            &root.join(name).join("Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\n[dependencies]\n{dependencies}\n"),
        );
    }
    let policy = root.join("policy.toml");
    write(
        &policy,
        &format!(
            "production_rust_max=5\nmodule_root_max=5\npowershell_max=5\ntest_max=5\nengine_crates={engine_crates}\n[[crates]]\nname='alpha'\npath='alpha'\nallowed_dependencies=['beta']\n[[crates]]\nname='beta'\npath='beta'\n[[crates]]\nname='gamma'\npath='gamma'\n"
        ),
    );
    check_repository(root, &policy).expect("run checker")
}

#[test]
fn the_engine_is_denied_to_every_crate_outside_the_allowlist() {
    assert_eq!(engine_diagnostics("['alpha','beta']"), [""; 0]);
    assert_eq!(
        engine_diagnostics("['beta']"),
        [
            "alpha: forbidden dependency path `alpha -> beta -> bevy_ecs`",
            "alpha: only crates listed in `engine_crates` may reach Bevy or wgpu",
        ]
    );
}

#[test]
fn engine_allowlist_entries_must_still_reach_the_engine() {
    assert_eq!(
        engine_diagnostics("['alpha','beta','gamma','delta']"),
        [
            "engine_crates: `delta` has no crate rule",
            "engine_crates: `gamma` no longer reaches Bevy or wgpu; remove it",
        ]
    );
}

use architecture::check_repository;

use crate::dependency_fixture::write;

/// Checks `guide.md`, absent when `None`, against a budget with optional `extra` settings.
fn findings(document: Option<&str>, max_bytes: usize, extra: &str) -> Vec<String> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write(
        &root.join("policy.toml"),
        &format!(
            "production_rust_max=100\nmodule_root_max=100\npowershell_max=100\ntest_max=100\n\
             [[doc_budgets]]\npath='guide.md'\nmax_bytes={max_bytes}\n{extra}"
        ),
    );
    write(&root.join("Cargo.toml"), "[workspace]\nmembers=[]\n");
    if let Some(document) = document {
        write(&root.join("guide.md"), document);
    }
    check_repository(root, &root.join("policy.toml")).unwrap()
}

#[test]
fn a_document_at_or_under_its_budget_passes() {
    for bytes in [0, 19, 20] {
        assert_eq!(findings(Some(&"x".repeat(bytes)), 20, ""), [""; 0]);
    }
}

#[test]
fn a_document_over_its_budget_names_the_path_size_and_budget() {
    assert_eq!(
        findings(Some(&"x".repeat(21)), 20, ""),
        [
            "guide.md: 21 bytes exceeds its 20-byte budget; shorten the document instead of raising the budget"
        ]
    );
}

#[test]
fn a_missing_budgeted_document_fails() {
    assert_eq!(
        findings(None, 20, ""),
        ["guide.md: budgeted document is missing"]
    );
}

/// A Windows checkout must not fail a document that fits as committed.
#[test]
fn carriage_returns_are_not_counted() {
    assert_eq!(findings(Some(&"xxx\r\n".repeat(5)), 20, ""), [""; 0]);
}

/// An automatic sync may grow its block, but text around it and broken markers still count.
#[test]
fn only_a_complete_synced_block_is_exempt() {
    let exempt = "synced_block='b'\n";
    let (start, block, end) = ("<!-- b:start -->", "y".repeat(100), "<!-- b:end -->");
    let markers = start.len() + end.len();
    let synced = format!("{start}{block}{end}");
    assert_eq!(findings(Some(&synced), markers, exempt), [""; 0]);
    assert_eq!(findings(Some(&synced), markers, "").len(), 1);
    for counted in [
        format!("{synced}z"),
        format!("{start}{block}"),
        format!("{block}{end}"),
    ] {
        assert_eq!(
            findings(Some(&counted), markers, exempt).len(),
            1,
            "{counted}"
        );
    }
}

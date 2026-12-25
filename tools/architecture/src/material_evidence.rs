//! Checks the material evidence matrix, its fixtures and its token inventory.

use std::{collections::BTreeSet, fs, path::Path};

use crate::{
    ArchitectureError,
    policy::{MaterialEvidence, Policy},
    read,
};

const COLUMNS: [&str; 17] = [
    "id",
    "area",
    "surface",
    "types",
    "default",
    "inheritance",
    "mutation",
    "version",
    "wire",
    "invalid",
    "slots",
    "conditions",
    "target_status",
    "disposition",
    "evidence",
    "fixture",
    "test",
];
const REQUIRED_AREAS: &[&str] = &[
    "material-loading",
    "states-defines",
    "program-selection",
    "runtime-pipeline",
    "texture-arity",
    "block-instances",
    "texture-sets",
    "runtime-selection",
];

const INVENTORY_COLUMNS: [&str; 2] = ["area", "token"];

/// Requires complete, anchored matrix rows that dispose of every inventoried token.
pub(super) fn check_material_evidence(
    root: &Path,
    policy: &Policy,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let Some(MaterialEvidence { matrix, inventory }) = &policy.material_evidence else {
        return Ok(());
    };
    let matrix_text = read(&root.join(matrix))?;
    let rows = rows(&matrix_text, &COLUMNS, matrix, diagnostics);
    check_matrix(root, matrix, &rows, diagnostics);
    let inventory_text = read(&root.join(inventory))?;
    let tokens = self::rows(&inventory_text, &INVENTORY_COLUMNS, inventory, diagnostics);
    check_inventory(inventory, &rows, &tokens, diagnostics);
    Ok(())
}

/// Tab-separated rows after the header, reporting a wrong header and dropping incomplete rows.
fn rows<'a>(
    text: &'a str,
    columns: &[&str],
    table: &str,
    diagnostics: &mut Vec<String>,
) -> Vec<Vec<&'a str>> {
    let mut lines = text.lines().filter(|line| !line.starts_with('#'));
    if !lines
        .next()
        .is_some_and(|header| header.split('\t').eq(columns.iter().copied()))
    {
        diagnostics.push(format!(
            "{table}: header must be the columns {}",
            columns.join(", ")
        ));
        return Vec::new();
    }
    lines
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|row| {
            let complete =
                row.len() == columns.len() && row.iter().all(|value| !value.trim().is_empty());
            if !complete {
                diagnostics.push(format!(
                    "{table}: row `{}` has a missing or empty field",
                    row[0]
                ));
            }
            complete
        })
        .collect()
}

/// Checks each row's identity, status, fixture anchor and named test, and that every area is covered.
fn check_matrix(root: &Path, matrix: &str, rows: &[Vec<&str>], diagnostics: &mut Vec<String>) {
    let mut ids = BTreeSet::new();
    let mut areas = BTreeSet::new();
    for row in rows {
        let id = row[0];
        let mut report = |problem: String| diagnostics.push(format!("{matrix}: `{id}` {problem}"));
        if !ids.insert(id) {
            report("is a duplicate evidence id".into());
        }
        areas.insert(row[1]);
        if !matches!(row[12], "matched" | "unresolved" | "older-only") {
            report(format!("has invalid target status `{}`", row[12]));
        }
        if !matches!(row[13], "implemented" | "partial" | "unsupported") {
            report(format!("has invalid disposition `{}`", row[13]));
        }
        match row[15].split_once('#') {
            None => report(format!("names no anchor in fixture `{}`", row[15])),
            Some((fixture, anchor)) => {
                if let Err(problem) = find_anchor(&root.join(fixture), anchor) {
                    report(format!("fixture `{fixture}` {problem}"));
                }
            }
        }
        if row[13] == "implemented" && !test_exists(root, row[16]) {
            report(format!(
                "is implemented but names no existing test, found `{}`",
                row[16]
            ));
        }
    }
    for area in REQUIRED_AREAS {
        if !areas.contains(area) {
            diagnostics.push(format!("{matrix}: missing area `{area}`"));
        }
    }
}

/// Requires a matrix row naming each inventoried token.
fn check_inventory(
    inventory: &str,
    rows: &[Vec<&str>],
    entries: &[Vec<&str>],
    diagnostics: &mut Vec<String>,
) {
    let covered = rows
        .iter()
        .flat_map(|row| [row[2], row[8], row[11]])
        .flat_map(tokens)
        .collect::<BTreeSet<_>>();
    for entry in entries {
        if !covered.contains(entry[1]) {
            diagnostics.push(format!(
                "{inventory}: token `{}` ({}) has no matrix row",
                entry[1], entry[0]
            ));
        }
    }
}

/// Whole identifier-like tokens of one cell, so a short key cannot match inside a longer one.
fn tokens(cell: &str) -> impl Iterator<Item = &str> {
    cell.split(|character: char| {
        !(character.is_ascii_alphanumeric() || matches!(character, '_' | '+' | '-' | ':'))
    })
    .filter(|token| !token.is_empty())
}

/// Resolves a fixture anchor: an RFC 6901 pointer for JSON, or a byte string for hex NBT.
fn find_anchor(path: &Path, anchor: &str) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|error| format!("is unreadable: {error}"))?;
    let found = if path.extension().is_some_and(|extension| extension == "hex") {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace)
            .map(|byte| u8::from_str_radix(byte, 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("does not hold hex bytes: {error}"))?
            .windows(anchor.len().max(1))
            .any(|window| window == anchor.as_bytes())
    } else {
        let value = serde_json::from_str::<serde_json::Value>(&text)
            .map_err(|error| format!("is not JSON: {error}"))?;
        // An empty pointer names the whole document, which anchors nothing.
        !anchor.is_empty() && value.pointer(anchor).is_some()
    };
    found
        .then_some(())
        .ok_or_else(|| format!("lacks anchor `{anchor}`"))
}

/// Whether `path::name` names an existing Rust function.
fn test_exists(root: &Path, reference: &str) -> bool {
    reference.rsplit_once("::").is_some_and(|(path, name)| {
        fs::read_to_string(root.join(path))
            .is_ok_and(|source| source.contains(&format!("fn {name}(")))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the check on a matrix with one row per required area, after `edit` changes its text.
    fn diagnostics(edit: impl Fn(String) -> String, inventory: &str) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| fs::write(root.path().join(name), text).unwrap();
        write("fixture.json", r#"{"materials":{"entity":1}}"#);
        write("bytes.hex", "# NBT\n6e 61 6d 65\n");
        write("check.rs", "fn covers_it() {}");
        let mut matrix = COLUMNS.join("\t");
        for area in REQUIRED_AREAS {
            let mut row = vec!["x"; COLUMNS.len()];
            row[0] = area;
            row[1] = area;
            row[2] = "+defines";
            row[12] = "matched";
            row[13] = "implemented";
            row[15] = "fixture.json#/materials/entity";
            row[16] = "check.rs::covers_it";
            matrix.push_str(&format!("\n{}", row.join("\t")));
        }
        write("matrix.tsv", &edit(matrix));
        write("inventory.tsv", inventory);
        let policy = toml::from_str::<Policy>(
            "production_rust_max = 1\nmodule_root_max = 1\npowershell_max = 1\ntest_max = 1\n[material_evidence]\nmatrix = 'matrix.tsv'\ninventory = 'inventory.tsv'",
        )
        .unwrap();
        let mut diagnostics = Vec::new();
        check_material_evidence(root.path(), &policy, &mut diagnostics).unwrap();
        diagnostics
    }

    #[test]
    fn complete_anchored_rows_pass() {
        let inventory = "area\ttoken\nstates-defines\t+defines";
        assert_eq!(diagnostics(|matrix| matrix, inventory), [""; 0]);
        let hex =
            |matrix: String| matrix.replacen("fixture.json#/materials/entity", "bytes.hex#name", 1);
        assert_eq!(diagnostics(hex, inventory), [""; 0]);
    }

    #[test]
    fn each_broken_field_is_reported() {
        for (from, to, problem) in [
            ("id\tarea", "name\tarea", "header must be"),
            ("+defines", "", "missing or empty field"),
            ("matched", "guessed", "invalid target status"),
            ("implemented", "done", "invalid disposition"),
            ("#/materials/entity", "", "names no anchor"),
            ("/materials/entity", "/materials/absent", "lacks anchor"),
            ("fixture.json#", "absent.json#", "is unreadable"),
            ("covers_it", "absent", "names no existing test"),
            ("material-loading\tmaterial-loading", "a\tb", "missing area"),
        ] {
            let found = diagnostics(|matrix| matrix.replacen(from, to, 1), "area\ttoken");
            assert!(
                found.iter().any(|line| line.contains(problem)),
                "{problem}: {found:?}"
            );
        }
    }

    #[test]
    fn a_token_without_a_row_is_reported() {
        assert_eq!(
            diagnostics(|matrix| matrix, "area\ttoken\nstates-defines\tdefines"),
            ["inventory.tsv: token `defines` (states-defines) has no matrix row"]
        );
    }
}

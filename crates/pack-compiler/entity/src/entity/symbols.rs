//! Catalog symbols collected from sources before their indices are assigned.

use std::{collections::BTreeMap, path::Path};

use assets::{AssetError, EntityAssetKind, EntityDependency, MAX_ENTITY_ASSET_SYMBOLS};
use pack_compile_input::json::validate_root_fields;
use serde_json::Value;

use super::invalid;

#[derive(Clone)]
pub(super) struct PendingSymbol {
    pub(super) kind: EntityAssetKind,
    pub(super) identifier: Box<str>,
    pub(super) source_path: Box<str>,
    pub(super) dependencies: Box<[EntityDependency]>,
}

/// Adds a dependency-free symbol for every key of the document's `field` map.
pub(super) fn parse_named_map(
    relative_path: &str,
    path: &Path,
    value: &Value,
    field: &'static str,
    kind: EntityAssetKind,
    symbols: &mut BTreeMap<(EntityAssetKind, Box<str>, Box<str>), PendingSymbol>,
) -> Result<(), AssetError> {
    validate_root_fields(
        value,
        path,
        &["format_version", field],
        &["format_version", field],
    )?;
    let entries = value
        .get(field)
        .and_then(Value::as_object)
        .ok_or_else(|| invalid(format!("invalid {field} map in {}", path.display())))?;
    for identifier in entries.keys() {
        insert_symbol(symbols, kind, identifier, relative_path, Box::new([]))?;
    }
    Ok(())
}

/// Adds one symbol, rejecting a repeat within its source and a catalog past its bound.
pub(super) fn insert_symbol(
    symbols: &mut BTreeMap<(EntityAssetKind, Box<str>, Box<str>), PendingSymbol>,
    kind: EntityAssetKind,
    identifier: &str,
    source_path: &str,
    dependencies: Box<[EntityDependency]>,
) -> Result<(), AssetError> {
    let identifier: Box<str> = identifier.into();
    let source_path: Box<str> = source_path.into();
    let symbol = PendingSymbol {
        kind,
        identifier: identifier.clone(),
        source_path: source_path.clone(),
        dependencies,
    };
    if symbols
        .insert((kind, identifier.clone(), source_path), symbol)
        .is_some()
    {
        return Err(invalid(format!(
            "duplicate {kind:?} entity asset symbol `{identifier}` within one source"
        )));
    }
    check_symbol_count(symbols.len())
}

/// Rejects a catalog of `count` symbols past `MAX_ENTITY_ASSET_SYMBOLS`.
pub(super) fn check_symbol_count(count: usize) -> Result<(), AssetError> {
    if count > MAX_ENTITY_ASSET_SYMBOLS {
        return Err(invalid(format!(
            "entity asset symbol count exceeds bound: {count} of {MAX_ENTITY_ASSET_SYMBOLS}"
        )));
    }
    Ok(())
}

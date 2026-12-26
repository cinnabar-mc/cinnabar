use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use syn::{Item, ext::IdentExt};

use super::{Name, normalized_path};
use crate::conditions::{Condition, path_attributes};

/// A source file, the module it holds and the condition that compiles it.
type ModuleFile = (PathBuf, Name, Condition);

/// Finds the library Cargo exposes implicitly to other targets in the same package.
pub(super) fn library_target(
    directory: &Path,
    manifest: &toml::Value,
    files: &BTreeMap<PathBuf, syn::File>,
) -> Option<(PathBuf, String)> {
    let library = manifest.get("lib");
    let package = manifest.get("package")?;
    if library.is_none() && package.get("autolib").and_then(toml::Value::as_bool) == Some(false) {
        return None;
    }
    let path = library
        .and_then(|lib| lib.get("path"))
        .and_then(toml::Value::as_str)
        .unwrap_or("src/lib.rs");
    let path = normalized_path(&directory.join(path));
    if !files.contains_key(&path) {
        return None;
    }
    let name = library
        .and_then(|lib| lib.get("name"))
        .or_else(|| package.get("name"))?
        .as_str()?
        .replace('-', "_");
    Some((path, name))
}

/// Keeps separate target roots isolated while following ordinary and explicit module paths.
pub(super) fn module_trees(
    directory: &Path,
    manifest: &toml::Value,
    files: &BTreeMap<PathBuf, syn::File>,
) -> Vec<Vec<ModuleFile>> {
    let targets = target_roots(directory, manifest, files);
    let mut edges = BTreeMap::new();
    let mut children = BTreeSet::new();
    for (path, file) in files {
        let parent = path.parent().unwrap_or(directory);
        let base = if targets.contains(path)
            || matches!(
                path.file_stem().and_then(|name| name.to_str()),
                Some("lib" | "main" | "mod")
            ) {
            parent.to_path_buf()
        } else {
            path.with_extension("")
        };
        let mut declared = Vec::new();
        module_edges(
            &file.items,
            &base,
            parent,
            &[],
            &Condition::default(),
            &mut declared,
        );
        declared.retain(|(path, _, _)| files.contains_key(path));
        children.extend(declared.iter().map(|(path, _, _)| path.clone()));
        edges.insert(path.clone(), declared);
    }
    let mut trees = Vec::new();
    for root in files
        .keys()
        .filter(|path| targets.contains(*path) || !children.contains(*path))
    {
        let mut pending = vec![(
            root.clone(),
            vec!["crate".into()],
            Condition::default(),
            BTreeSet::new(),
        )];
        let mut tree = Vec::new();
        while let Some((path, module, condition, mut ancestors)) = pending.pop() {
            if !ancestors.insert(path.clone()) {
                continue;
            }
            for (child, suffix, child_condition) in &edges[&path] {
                let mut name = module.clone();
                name.extend(suffix.iter().cloned());
                pending.push((
                    child.clone(),
                    name,
                    Condition::All(vec![
                        condition.clone(),
                        Condition::default().with_attrs(&files[&path].attrs),
                        child_condition.clone(),
                    ]),
                    ancestors.clone(),
                ));
            }
            tree.push((path, module, condition));
        }
        trees.push(tree);
    }
    trees
}

/// Identifies conventional and explicitly configured Cargo entry files, even when also imported.
fn target_roots(
    directory: &Path,
    manifest: &toml::Value,
    files: &BTreeMap<PathBuf, syn::File>,
) -> BTreeSet<PathBuf> {
    let mut roots = BTreeSet::from([directory.join("src/lib.rs"), directory.join("src/main.rs")]);
    for kind in ["lib", "bin", "test", "bench", "example"] {
        let Some(value) = manifest.get(kind) else {
            continue;
        };
        let targets = value
            .as_array()
            .map_or_else(|| vec![value], |values| values.iter().collect());
        for target in targets {
            if let Some(path) = target.get("path").and_then(toml::Value::as_str) {
                roots.insert(normalized_path(&directory.join(path)));
            }
        }
    }
    for path in files.keys() {
        for folder in ["src/bin", "tests", "benches", "examples"] {
            let Ok(relative) = path.strip_prefix(directory.join(folder)) else {
                continue;
            };
            let parts = relative.components().count();
            if parts == 1
                || (parts == 2 && relative.file_name().is_some_and(|name| name == "main.rs"))
            {
                roots.insert(path.clone());
            }
        }
    }
    roots
}

/// Resolves ordinary and explicit external module files beneath inline modules.
fn module_edges(
    items: &[Item],
    directory: &Path,
    explicit_base: &Path,
    prefix: &[String],
    condition: &Condition,
    output: &mut Vec<ModuleFile>,
) {
    for item in items {
        let Item::Mod(item) = item else { continue };
        let condition = condition.with_attrs(&item.attrs);
        let mut name = prefix.to_vec();
        name.push(item.ident.unraw().to_string());
        let nested = directory.join(item.ident.unraw().to_string());
        let paths = path_attributes(&item.attrs);
        let mut variants = paths
            .iter()
            .map(|(path, selected)| {
                (
                    explicit_base.join(path),
                    Condition::All(vec![condition.clone(), selected.clone()]),
                    true,
                )
            })
            .collect::<Vec<_>>();
        if !paths
            .iter()
            .any(|(_, selected)| matches!(selected, Condition::Always))
        {
            let fallback = if paths.is_empty() {
                condition.clone()
            } else {
                Condition::All(vec![
                    condition.clone(),
                    Condition::Not(Box::new(Condition::Any(
                        paths.into_iter().map(|(_, selected)| selected).collect(),
                    ))),
                ])
            };
            variants.push((nested, fallback, false));
        }
        for (path, selected, explicit) in variants {
            if let Some((_, items)) = &item.content {
                module_edges(items, &path, &path, &name, &selected, output);
            } else {
                let candidates = if explicit {
                    vec![path]
                } else {
                    vec![path.with_extension("rs"), path.join("mod.rs")]
                };
                for path in candidates {
                    output.push((normalized_path(&path), name.clone(), selected.clone()));
                }
            }
        }
    }
}

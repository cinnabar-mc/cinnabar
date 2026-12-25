use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use proc_macro2::{TokenStream, TokenTree};
use syn::{
    Expr, ExprMethodCall, ImplItemFn, ItemFn, Lit, LitStr, Local, Macro, Pat, Token,
    punctuated::Punctuated,
    visit::{self, Visit},
};
use workspace_declarations::{READS, read_names, within};

use crate::{
    ArchitectureError,
    parallel::Parsed,
    paths::{cinnabar_list, crate_roots, owning_crate, relative_slash},
    policy::Policy,
    read,
};

/// The path literals of one source; none when it does not parse, which the module checks report.
#[derive(Default)]
pub(super) struct ReadScan {
    paths: Literals,
    joined: Vec<String>,
}

impl ReadScan {
    pub(super) fn of(source: &Parsed, roots: &[(&str, &str)]) -> Self {
        let (Ok(file), Some((crate_root, _))) = (source.file, owning_crate(roots, source.relative))
        else {
            return Self::default();
        };
        let mut paths = Literals::default();
        paths.visit_file(file);
        let mut joins = Joins {
            crate_root,
            bindings: BTreeMap::new(),
            targets: Vec::new(),
        };
        joins.visit_file(file);
        Self {
            paths,
            joined: joins.targets,
        }
    }
}

/// Requires `[package.metadata.cinnabar] reads` to list every repository path outside a crate
/// that it reads, in another crate or in no crate, so CI selects the reader when it changes.
///
/// A read is an `include_str!`/`include_bytes!` path, resolved from the source file, or a
/// literal starting with `../` or `/../`, resolved from the crate root as
/// `env!("CARGO_MANIFEST_DIR")` paths are. Paths in no crate count only if they exist. A bare
/// repository-relative literal such as `"plan.md"` only keeps a declaration current: tests name
/// such paths as data. The architecture crate also reads the documents and tables configured
/// by policy, even when no Rust literal names them.
pub(super) fn check_reads<'a>(
    root: &Path,
    policy: &Policy,
    files: &[PathBuf],
    scans: impl Iterator<Item = (&'a str, &'a ReadScan)>,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let roots = crate_roots(policy);
    let mut existing = BTreeSet::new();
    for path in files {
        let mut relative = relative_slash(root, path);
        while !relative.is_empty() && existing.insert(relative.clone()) {
            relative.truncate(relative.rfind('/').unwrap_or(0));
        }
    }
    let mut required = BTreeMap::<&str, BTreeMap<String, String>>::new();
    let mut mentioned = BTreeMap::<&str, BTreeSet<String>>::new();
    for (relative, scan) in scans {
        let Some((crate_root, name)) = owning_crate(&roots, relative) else {
            continue;
        };
        let directory = relative
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        let foreign = |target: Option<String>| {
            target.filter(|target| match owning_crate(&roots, target) {
                Some((owner, _)) => owner != crate_root,
                None => existing.contains(target),
            })
        };
        for target in &scan.joined {
            if let Some(target) = foreign(Some(target.clone())) {
                required
                    .entry(name)
                    .or_default()
                    .entry(target)
                    .or_insert_with(|| relative.to_owned());
            }
        }
        for literal in &scan.paths.included {
            if let Some(target) = foreign(resolve(directory, literal)) {
                required
                    .entry(name)
                    .or_default()
                    .entry(target)
                    .or_insert_with(|| relative.to_owned());
            }
        }
        for literal in &scan.paths.literals {
            let relative_to_crate = literal
                .strip_prefix('/')
                .unwrap_or(literal)
                .starts_with("../")
                && names_path(literal);
            if relative_to_crate {
                if let Some(target) = foreign(resolve(crate_root, literal.trim_start_matches('/')))
                    // Rejected input strings in nested packages are not reads of absent parent files.
                    && (existing.contains(&target)
                        || owning_crate(&roots, &target)
                            .is_none_or(|(owner, _)| !within(crate_root, owner)))
                {
                    required
                        .entry(name)
                        .or_default()
                        .entry(target)
                        .or_insert_with(|| relative.to_owned());
                }
            } else if let Some(target) = foreign(resolve("", literal)) {
                mentioned.entry(name).or_default().insert(target);
            }
        }
    }
    for (crate_root, name) in &roots {
        let manifest_path = root.join(crate_root).join("Cargo.toml");
        let manifest = toml::from_str::<toml::Value>(&read(&manifest_path)?).map_err(|source| {
            ArchitectureError::Policy {
                path: manifest_path.clone(),
                source,
            }
        })?;
        let declared = cinnabar_list(&manifest, READS)
            .filter_map(toml::Value::as_str)
            .collect::<Vec<_>>();
        let mut reads = required.remove(name).unwrap_or_default();
        if manifest
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
            == Some(env!("CARGO_PKG_NAME"))
            && let Some(document) = policy
                .workspace_document
                .as_deref()
                .and_then(|document| resolve("", document))
                .filter(|document| {
                    owning_crate(&roots, document).is_none_or(|(owner, _)| owner != *crate_root)
                })
        {
            reads
                .entry(document)
                .or_insert_with(|| "policy.workspace_document".to_owned());
        }
        if *name == env!("CARGO_PKG_NAME") {
            let identifiers = policy
                .identifier_literals
                .vocabularies
                .iter()
                .map(|source| &source.path)
                .chain(&policy.identifier_literals.block_registries)
                .map(|path| (path, "policy.identifier_literals"));
            let plan = policy
                .completion_plan
                .iter()
                .flat_map(|plan| [&plan.roadmap, &plan.ledger])
                .map(|path| (path, "policy.completion_plan"));
            let evidence = policy
                .material_evidence
                .iter()
                .flat_map(|evidence| [&evidence.matrix, &evidence.inventory])
                .map(|path| (path, "policy.material_evidence"));
            let versions = policy
                .versioned_data
                .iter()
                .map(|rules| (&rules.target, "policy.versioned_data"));
            let budgets = policy
                .doc_budgets
                .iter()
                .map(|budget| (&budget.path, "policy.doc_budgets"));
            for (target, setting) in identifiers
                .chain(plan)
                .chain(evidence)
                .chain(versions)
                .chain(budgets)
            {
                if let Some(target) = resolve("", target).filter(|target| {
                    owning_crate(&roots, target).is_none_or(|(owner, _)| owner != *crate_root)
                }) {
                    reads.entry(target).or_insert_with(|| setting.to_owned());
                }
            }
        }
        for (target, source) in &reads {
            if !declared.iter().any(|pattern| declares(pattern, target)) {
                diagnostics.push(format!(
                    "{name}: {source} reads `{target}` outside the crate; list it in `reads` under [package.metadata.cinnabar]"
                ));
            }
        }
        let mentions = mentioned.remove(name).unwrap_or_default();
        for pattern in declared {
            if !reads
                .keys()
                .chain(&mentions)
                .any(|target| declares(pattern, target) || within(pattern, target))
            {
                diagnostics.push(format!(
                    "{name}: declared read `{pattern}` matches nothing its sources read"
                ));
            }
        }
    }
    Ok(())
}

/// Whether a declaration names everything a read reaches: the read itself, or a directory or
/// `dir/*` glob holding it. A declaration inside a read directory only keeps itself current.
fn declares(pattern: &str, target: &str) -> bool {
    read_names(pattern, target) || pattern.strip_suffix("/*") == Some(target)
}

/// Whether a relative path names something beyond its `.` and `..` steps.
fn names_path(path: &str) -> bool {
    path.split('/').any(|part| !matches!(part, "" | "." | ".."))
}

/// Joins `path` to a repository-relative `base`, returning `""` for the repository root and
/// `None` when it leaves the repository.
fn resolve(base: &str, path: &str) -> Option<String> {
    let mut parts = base
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Collects string literals, keeping `include_str!`/`include_bytes!` paths apart.
#[derive(Default)]
struct Literals {
    included: Vec<String>,
    literals: Vec<String>,
}

impl Literals {
    /// Macro bodies are not parsed, so their string literals and nested `include_str!`/
    /// `include_bytes!` paths are read from the tokens.
    fn tokens(&mut self, tokens: TokenStream) {
        let trees = tokens.into_iter().collect::<Vec<_>>();
        for (index, tree) in trees.iter().enumerate() {
            match tree {
                TokenTree::Group(group) => {
                    if index >= 2
                        && opens_include(&trees[index - 2], &trees[index - 1])
                        && let Ok(path) = syn::parse2::<LitStr>(group.stream())
                    {
                        self.included.push(path.value());
                    }
                    self.tokens(group.stream());
                }
                TokenTree::Literal(literal) => {
                    if let Ok(literal) = syn::parse_str::<LitStr>(&literal.to_string()) {
                        self.literals.push(literal.value());
                    }
                }
                TokenTree::Ident(_) | TokenTree::Punct(_) => {}
            }
        }
    }
}

/// Whether `name` and `bang` begin an `include_str!` or `include_bytes!` call.
fn opens_include(name: &TokenTree, bang: &TokenTree) -> bool {
    matches!(name, TokenTree::Ident(ident) if ident == "include_str" || ident == "include_bytes")
        && matches!(bang, TokenTree::Punct(punct) if punct.as_char() == '!')
}

impl<'ast> Visit<'ast> for Literals {
    fn visit_lit_str(&mut self, literal: &'ast LitStr) {
        self.literals.push(literal.value());
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        let include = mac.path.is_ident("include_str") || mac.path.is_ident("include_bytes");
        match mac.parse_body::<LitStr>() {
            Ok(path) if include => self.included.push(path.value()),
            _ => self.tokens(mac.tokens.clone()),
        }
        visit::visit_macro(self, mac);
    }
}

/// Follows paths built from `env!("CARGO_MANIFEST_DIR")` through `Path::new`, `PathBuf::from`,
/// `concat!` and `.join("literal")`, including `let` bindings within one function, and records
/// each joined path. Joins of computed values and paths passed between functions stay unknown.
struct Joins<'a> {
    crate_root: &'a str,
    bindings: BTreeMap<String, String>,
    targets: Vec<String>,
}

impl Joins<'_> {
    /// Returns the repository path an expression builds, `""` for the repository root.
    fn path(&self, expression: &Expr) -> Option<String> {
        match expression {
            Expr::Macro(expression) => self.macro_path(&expression.mac),
            Expr::Path(path) => self
                .bindings
                .get(&path.path.get_ident()?.to_string())
                .cloned(),
            Expr::Reference(reference) => self.path(&reference.expr),
            Expr::Paren(inner) => self.path(&inner.expr),
            Expr::Call(call) => {
                let Expr::Path(function) = &*call.func else {
                    return None;
                };
                let mut names = function
                    .path
                    .segments
                    .iter()
                    .rev()
                    .map(|segment| segment.ident.to_string());
                let constructor = matches!(
                    (names.next().as_deref(), names.next().as_deref()),
                    (Some("new"), Some("Path")) | (Some("from"), Some("PathBuf"))
                );
                match call.args.first() {
                    Some(argument) if constructor && call.args.len() == 1 => self.path(argument),
                    _ => None,
                }
            }
            Expr::MethodCall(call) => {
                let base = self.path(&call.receiver)?;
                match call.method.to_string().as_str() {
                    "join" => joined(&base, call),
                    "canonicalize" | "unwrap" | "expect" | "to_path_buf" | "as_path" | "clone"
                    | "to_owned" => Some(base),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Resolves `env!("CARGO_MANIFEST_DIR")` and `concat!` of it with string literals.
    fn macro_path(&self, mac: &Macro) -> Option<String> {
        if mac.path.is_ident("env") {
            let name = mac.parse_body::<LitStr>().ok()?;
            return (name.value() == "CARGO_MANIFEST_DIR").then(|| self.crate_root.to_owned());
        }
        if !mac.path.is_ident("concat") {
            return None;
        }
        let parts = mac
            .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
            .ok()?;
        let mut parts = parts.iter();
        let base = self.path(parts.next()?)?;
        let mut suffix = String::new();
        for part in parts {
            let Expr::Lit(literal) = part else {
                return None;
            };
            let Lit::Str(literal) = &literal.lit else {
                return None;
            };
            suffix.push_str(&literal.value());
        }
        resolve(&base, &suffix)
    }
}

/// Resolves `.join("literal")` against an already resolved base.
fn joined(base: &str, call: &ExprMethodCall) -> Option<String> {
    let Some(Expr::Lit(literal)) = call.args.first() else {
        return None;
    };
    let Lit::Str(literal) = &literal.lit else {
        return None;
    };
    if call.args.len() != 1 {
        return None;
    }
    resolve(base, &literal.value())
}

impl<'ast> Visit<'ast> for Joins<'_> {
    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        let outer = std::mem::take(&mut self.bindings);
        visit::visit_item_fn(self, item);
        self.bindings = outer;
    }

    fn visit_impl_item_fn(&mut self, item: &'ast ImplItemFn) {
        let outer = std::mem::take(&mut self.bindings);
        visit::visit_impl_item_fn(self, item);
        self.bindings = outer;
    }

    fn visit_local(&mut self, local: &'ast Local) {
        visit::visit_local(self, local);
        let pattern = match &local.pat {
            Pat::Type(typed) => &*typed.pat,
            pattern => pattern,
        };
        let Pat::Ident(binding) = pattern else {
            return;
        };
        let name = binding.ident.to_string();
        match local.init.as_ref().and_then(|init| self.path(&init.expr)) {
            Some(path) => {
                self.bindings.insert(name, path);
            }
            None => {
                self.bindings.remove(&name);
            }
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        // Joining only `..` moves to a parent without reading it.
        let named = matches!(
            call.args.first(),
            Some(Expr::Lit(literal)) if matches!(&literal.lit, Lit::Str(path) if names_path(&path.value()))
        );
        if call.method == "join"
            && named
            && let Some(target) = self
                .path(&call.receiver)
                .and_then(|base| joined(&base, call))
        {
            self.targets.push(target);
        }
        visit::visit_expr_method_call(self, call);
    }
}

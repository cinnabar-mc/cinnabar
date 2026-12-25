//! Extracts one file's struct sizes, mutation sites, discarded events, ignored tests and globals.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use proc_macro2::{Punct, Spacing, TokenStream, TokenTree};
use syn::{punctuated::Punctuated, spanned::Spanned, visit::Visit};

use super::lifetimes::scan::LifetimeScan;
use crate::rust_scope::{ModulePaths, is_rust_test, item_attributes, marks_test_scope};

/// Containers that make a `static` shared mutable state. Atomics stay out: they are counters and IDs.
const GLOBAL_CONTAINERS: [&str; 4] = ["Mutex", "RwLock", "RefCell", "OnceLock"];

/// A struct's size where it is defined.
pub(super) struct StructSize {
    pub(super) name: String,
    pub(super) line: usize,
    pub(super) fields: usize,
}

/// One finding, keyed by names so that moving its file is not new debt.
pub(super) struct Site {
    pub(super) key: (String, String),
    pub(super) line: usize,
}

/// Facts of one file; items in test scope are left out, except ignored tests.
#[derive(Default)]
pub(super) struct FileScan {
    pub(super) test: bool,
    pub(super) modules: Vec<(PathBuf, bool)>,
    pub(super) structs: Vec<StructSize>,
    pub(super) enums: BTreeSet<String>,
    /// Types with an `impl` block or a function taking `&mut T` in this file.
    pub(super) mutated: BTreeSet<String>,
    /// Types with a `&mut self` method in this file.
    pub(super) self_mutating: BTreeSet<String>,
    /// Catch-all arms that drop an event, by enum and function.
    pub(super) discards: Vec<Site>,
    /// `#[ignore]` attributes by test and reason, which is empty when none is given.
    pub(super) ignores: Vec<Site>,
    /// Statics holding mutable state, by enclosing function and name.
    pub(super) globals: Vec<Site>,
    /// Resource facts, empty unless `resources` was set.
    pub(super) lifetimes: LifetimeScan,
}

impl FileScan {
    /// Scans a source, or returns `None` when it does not parse. `resources` also scans the
    /// resources it declares and uses.
    pub(super) fn parse(
        path: &str,
        source: &str,
        test_features: &BTreeSet<String>,
        events: &[String],
        resources: bool,
    ) -> Option<Self> {
        let file = syn::parse_file(source).ok()?;
        Some(Self::of(path, &file, test_features, events, resources))
    }

    /// Like [`Self::parse`] for a source that is already parsed.
    pub(super) fn of(
        path: &str,
        file: &syn::File,
        test_features: &BTreeSet<String>,
        events: &[String],
        resources: bool,
    ) -> Self {
        let test = is_rust_test(path)
            || path.split('/').any(|part| part == "benches")
            || marks_test_scope(&file.attrs, test_features);
        let mut visitor = Visitor {
            test_features,
            events: local_names(events.iter().map(String::as_str), file),
            containers: local_names(GLOBAL_CONTAINERS, file),
            in_test: test,
            module_paths: ModulePaths::new(Path::new(path)),
            owner: None,
            function: String::new(),
            scan: Self {
                test,
                lifetimes: if resources {
                    LifetimeScan::of(file, test_features, test)
                } else {
                    LifetimeScan::default()
                },
                ..Self::default()
            },
        };
        visitor.visit_file(file);
        visitor.scan
    }
}

/// Maps each name a file uses for one of `types`, through import renames and type aliases, to it.
fn local_names<'a>(
    types: impl IntoIterator<Item = &'a str>,
    file: &syn::File,
) -> BTreeMap<String, String> {
    let mut aliases = Aliases(
        types
            .into_iter()
            .map(|name| (name.to_owned(), name.to_owned()))
            .collect(),
    );
    aliases.visit_file(file);
    aliases.0
}

struct Aliases(BTreeMap<String, String>);

impl Visit<'_> for Aliases {
    fn visit_use_rename(&mut self, rename: &syn::UseRename) {
        if let Some(name) = self.0.get(&rename.ident.to_string()).cloned() {
            self.0.insert(rename.rename.to_string(), name);
        }
    }

    fn visit_item_type(&mut self, item: &syn::ItemType) {
        if let Some(name) = type_name(&item.ty).and_then(|name| self.0.get(&name).cloned()) {
            self.0.insert(item.ident.to_string(), name);
        }
    }
}

struct Visitor<'a> {
    test_features: &'a BTreeSet<String>,
    events: BTreeMap<String, String>,
    containers: BTreeMap<String, String>,
    in_test: bool,
    module_paths: ModulePaths,
    /// The enclosing `impl` or trait's type.
    owner: Option<String>,
    function: String,
    scan: FileScan,
}

impl Visitor<'_> {
    /// Visits a function under its qualified name.
    fn enter_function(&mut self, name: &syn::Ident, visit: impl FnOnce(&mut Self)) {
        let name = match &self.owner {
            Some(owner) => format!("{owner}::{name}"),
            None => name.to_string(),
        };
        let previous = std::mem::replace(&mut self.function, name);
        visit(self);
        self.function = previous;
    }

    /// Visits a nested scope that is test code when its attributes say so.
    fn enter_scope(&mut self, attributes: &[syn::Attribute], visit: impl FnOnce(&mut Self)) {
        let previous = self.in_test;
        self.in_test |= marks_test_scope(attributes, self.test_features);
        visit(self);
        self.in_test = previous;
    }

    /// Visits an `impl` or trait body with its type as the owner of its functions.
    fn enter_owner(&mut self, owner: Option<String>, visit: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.owner, owner);
        visit(self);
        self.owner = previous;
    }

    /// The listed enum a pattern path such as `WorldEvent::Chat` belongs to.
    fn event_of(&self, path: &syn::Path) -> Option<String> {
        let name = path.segments.iter().rev().nth(1)?.ident.to_string();
        let name = match (&self.owner, name.as_str()) {
            (Some(owner), "Self") => owner.clone(),
            _ => name,
        };
        self.events.get(&name).cloned()
    }
}

impl<'ast> Visit<'ast> for Visitor<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        self.enter_scope(item_attributes(item), |this| {
            syn::visit::visit_item(this, item);
        });
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.content.is_some() {
            let previous = self.module_paths.clone();
            self.module_paths.push_inline(&module.ident.to_string());
            syn::visit::visit_item_mod(self, module);
            self.module_paths = previous;
        } else {
            let test = self.in_test;
            self.scan.modules.extend(
                self.module_paths
                    .candidates(module)
                    .into_iter()
                    .map(|path| (path, test)),
            );
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if !self.in_test {
            self.scan.structs.push(StructSize {
                name: item.ident.to_string(),
                line: item.ident.span().start().line,
                fields: item
                    .fields
                    .iter()
                    .filter(|field| !marks_test_scope(&field.attrs, self.test_features))
                    .count(),
            });
        }
    }

    fn visit_item_static(&mut self, item: &'ast syn::ItemStatic) {
        let mut containers = Containers {
            names: &self.containers,
            found: matches!(item.mutability, syn::StaticMutability::Mut(_)),
        };
        containers.visit_type(&item.ty);
        if containers.found && !self.in_test {
            self.scan.globals.push(Site {
                key: (self.function.clone(), item.ident.to_string()),
                line: item.ident.span().start().line,
            });
        }
        syn::visit::visit_item_static(self, item);
    }

    /// Reads the statics inside `thread_local!`; other macro bodies stay opaque.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let name = mac.path.segments.last();
        if name.is_some_and(|name| name.ident == "thread_local")
            && let Some(statics) = thread_locals(&mac.tokens)
        {
            self.visit_file(&statics);
        }
        syn::visit::visit_macro(self, mac);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        self.scan.enums.insert(item.ident.to_string());
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let owner = type_name(&item.self_ty);
        if let Some(owner) = &owner
            && !self.in_test
        {
            self.scan.mutated.insert(owner.clone());
        }
        self.enter_owner(owner, |this| syn::visit::visit_item_impl(this, item));
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        self.enter_owner(Some(item.ident.to_string()), |this| {
            syn::visit::visit_item_trait(this, item);
        });
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.enter_owner(None, |this| {
            this.enter_function(&item.sig.ident, |this| {
                for attribute in &item.attrs {
                    for reason in ignore_reasons(&attribute.meta) {
                        this.scan.ignores.push(Site {
                            key: (this.function.clone(), reason),
                            line: attribute.span().start().line,
                        });
                    }
                }
                syn::visit::visit_item_fn(this, item);
            });
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.enter_scope(&item.attrs, |this| {
            if !this.in_test
                && let Some(owner) = &this.owner
                && let Some(receiver) = item.sig.receiver()
                && is_mutable_reference(&receiver.ty)
            {
                this.scan.self_mutating.insert(owner.clone());
            }
            this.enter_function(&item.sig.ident, |this| {
                syn::visit::visit_impl_item_fn(this, item);
            });
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.enter_scope(&item.attrs, |this| {
            this.enter_function(&item.sig.ident, |this| {
                syn::visit::visit_trait_item_fn(this, item);
            });
        });
    }

    fn visit_signature(&mut self, signature: &'ast syn::Signature) {
        if !self.in_test {
            for input in &signature.inputs {
                if let syn::FnArg::Typed(input) = input {
                    MutableTypes(&mut self.scan.mutated).visit_type(&input.ty);
                }
            }
        }
        syn::visit::visit_signature(self, signature);
    }

    fn visit_expr_match(&mut self, expression: &'ast syn::ExprMatch) {
        if !self.in_test {
            let mut paths = PatternPaths::default();
            for arm in &expression.arms {
                paths.visit_pat(&arm.pat);
            }
            let events: BTreeSet<_> = paths
                .0
                .into_iter()
                .filter_map(|path| self.event_of(path))
                .collect();
            for arm in &expression.arms {
                if is_catch_all(&arm.pat) && discards(&arm.body) {
                    self.scan.discards.extend(events.iter().map(|event| Site {
                        key: (event.clone(), self.function.clone()),
                        line: arm.span().start().line,
                    }));
                }
            }
        }
        syn::visit::visit_expr_match(self, expression);
    }
}

/// Finds a mutable container anywhere in a type, such as the `Mutex` in `LazyLock<Mutex<T>>`.
struct Containers<'a> {
    names: &'a BTreeMap<String, String>,
    found: bool,
}

impl<'ast> Visit<'ast> for Containers<'_> {
    fn visit_path_segment(&mut self, segment: &'ast syn::PathSegment) {
        self.found |= self.names.contains_key(&segment.ident.to_string());
        syn::visit::visit_path_segment(self, segment);
    }
}

/// Collects the names behind `&mut` anywhere in a parameter type.
struct MutableTypes<'a>(&'a mut BTreeSet<String>);

impl<'ast> Visit<'ast> for MutableTypes<'_> {
    fn visit_type_reference(&mut self, reference: &'ast syn::TypeReference) {
        if reference.mutability.is_some()
            && let Some(name) = type_name(&reference.elem)
        {
            self.0.insert(name);
        }
        syn::visit::visit_type_reference(self, reference);
    }
}

#[derive(Default)]
struct PatternPaths<'ast>(Vec<&'ast syn::Path>);

impl<'ast> Visit<'ast> for PatternPaths<'ast> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.0.push(path);
    }
}

/// Parses `thread_local!` declarations as statics; the last one may omit its semicolon.
fn thread_locals(tokens: &TokenStream) -> Option<syn::File> {
    let mut ended = tokens.clone();
    ended.extend([TokenTree::from(Punct::new(';', Spacing::Alone))]);
    syn::parse2(tokens.clone())
        .or_else(|_| syn::parse2(ended))
        .ok()
}

/// The reason of each `ignore` in an attribute, directly or through `cfg_attr`; empty when missing.
fn ignore_reasons(meta: &syn::Meta) -> Vec<String> {
    match meta {
        syn::Meta::Path(path) if path.is_ident("ignore") => vec![String::new()],
        syn::Meta::NameValue(pair) if pair.path.is_ident("ignore") => match &pair.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(reason),
                ..
            }) => vec![reason.value()],
            _ => vec![String::new()],
        },
        syn::Meta::List(list) if list.path.is_ident("cfg_attr") => list
            .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
            .map(|metas| metas.iter().skip(1).flat_map(ignore_reasons).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The last segment of a named type, without its generics.
pub(super) fn type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(path) => Some(path.path.segments.last()?.ident.to_string()),
        syn::Type::Paren(inner) => type_name(&inner.elem),
        syn::Type::Group(inner) => type_name(&inner.elem),
        _ => None,
    }
}

fn is_mutable_reference(ty: &syn::Type) -> bool {
    matches!(ty, syn::Type::Reference(reference) if reference.mutability.is_some())
}

/// Whether a pattern matches everything: `_` or a plain lowercase binding.
fn is_catch_all(pattern: &syn::Pat) -> bool {
    match pattern {
        syn::Pat::Wild(_) => true,
        syn::Pat::Ident(binding) => {
            binding.subpat.is_none()
                && !binding
                    .ident
                    .to_string()
                    .starts_with(|first: char| first.is_uppercase())
        }
        syn::Pat::Paren(inner) => is_catch_all(&inner.pat),
        syn::Pat::Reference(inner) => is_catch_all(&inner.pat),
        syn::Pat::Or(pattern) => pattern.cases.iter().any(is_catch_all),
        _ => false,
    }
}

/// Whether an arm body only drops its value: `{}`, `()`, `continue` or a bare `return`. A body
/// that returns or passes the value on is not a discard.
fn discards(body: &syn::Expr) -> bool {
    match body {
        syn::Expr::Block(block) => match block.block.stmts.as_slice() {
            [] => true,
            [syn::Stmt::Expr(only, _)] => discards(only),
            _ => false,
        },
        syn::Expr::Paren(inner) => discards(&inner.expr),
        syn::Expr::Tuple(tuple) => tuple.elems.is_empty(),
        syn::Expr::Continue(_) => true,
        syn::Expr::Return(exit) => exit.expr.as_deref().is_none_or(discards),
        _ => false,
    }
}

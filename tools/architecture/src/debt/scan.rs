//! Extracts one file's struct sizes, mutation sites and discarded events.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use syn::{spanned::Spanned, visit::Visit};

use crate::rust_scope::{ModulePaths, is_rust_test, item_attributes, marks_test_scope};

/// A struct's size where it is defined.
pub(super) struct StructSize {
    pub(super) name: String,
    pub(super) line: usize,
    pub(super) fields: usize,
}

/// A catch-all arm that drops an event.
pub(super) struct Discard {
    pub(super) event: String,
    pub(super) function: String,
    pub(super) line: usize,
}

/// Production facts of one file; items in test scope are left out.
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
    pub(super) discards: Vec<Discard>,
}

impl FileScan {
    /// Scans a source, or returns `None` when it does not parse.
    pub(super) fn parse(
        path: &str,
        source: &str,
        test_features: &BTreeSet<String>,
        events: &[String],
    ) -> Option<Self> {
        let file = syn::parse_file(source).ok()?;
        let mut aliases = Aliases {
            events,
            names: events
                .iter()
                .map(|event| (event.clone(), event.clone()))
                .collect(),
        };
        aliases.visit_file(&file);
        let test = is_rust_test(path)
            || path.split('/').any(|part| part == "benches")
            || marks_test_scope(&file.attrs, test_features);
        let mut visitor = Visitor {
            test_features,
            events: aliases.names,
            in_test: test,
            module_paths: ModulePaths::new(Path::new(path)),
            owner: None,
            function: String::new(),
            scan: Self {
                test,
                ..Self::default()
            },
        };
        visitor.visit_file(&file);
        Some(visitor.scan)
    }
}

/// Local names of the listed enums, including import renames and type aliases.
struct Aliases<'a> {
    events: &'a [String],
    names: BTreeMap<String, String>,
}

impl Visit<'_> for Aliases<'_> {
    fn visit_use_rename(&mut self, rename: &syn::UseRename) {
        if self.events.iter().any(|event| rename.ident == event) {
            self.names
                .insert(rename.rename.to_string(), rename.ident.to_string());
        }
    }

    fn visit_item_type(&mut self, item: &syn::ItemType) {
        if let Some(name) = type_name(&item.ty)
            && self.events.contains(&name)
        {
            self.names.insert(item.ident.to_string(), name);
        }
    }
}

struct Visitor<'a> {
    test_features: &'a BTreeSet<String>,
    events: BTreeMap<String, String>,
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
                    self.scan
                        .discards
                        .extend(events.iter().map(|event| Discard {
                            event: event.clone(),
                            function: self.function.clone(),
                            line: arm.span().start().line,
                        }));
                }
            }
        }
        syn::visit::visit_expr_match(self, expression);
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

/// The last segment of a named type, without its generics.
fn type_name(ty: &syn::Type) -> Option<String> {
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

//! Extracts one file's resources, their lifetimes, installations and mutable borrows.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{TokenStream, TokenTree};
use syn::{punctuated::Punctuated, spanned::Spanned, visit::Visit};

use crate::{
    debt::scan::type_name,
    rust_scope::{item_attributes, marks_test_scope, requires_test},
};

/// What an `impl` says about its type; each also proves that the type is a resource.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Claim {
    Resource,
    Session,
    Process,
}

/// A struct or enum where it is defined.
pub(super) struct TypeSite {
    pub(super) name: String,
    pub(super) line: usize,
    /// Direct fields, counted over every variant of an enum.
    pub(super) fields: usize,
    pub(super) derives_resource: bool,
}

pub(super) struct ClaimSite {
    pub(super) claim: Claim,
    pub(super) name: String,
    pub(super) line: usize,
}

/// The types a `SystemParam` or a function's parameters name.
#[derive(Default)]
pub(super) struct Borrows {
    /// Every named type, any of which may be another `SystemParam`.
    pub(super) named: BTreeSet<String>,
    /// The types behind `ResMut`.
    pub(super) written: BTreeSet<String>,
}

/// A `SystemParam`, or a function or closure, by its own or its enclosing function's name.
pub(super) struct Borrower {
    pub(super) name: String,
    pub(super) line: usize,
    pub(super) borrows: Borrows,
}

/// A call that installs a resource whose type is visible in it.
pub(super) struct Install {
    pub(super) session: bool,
    pub(super) name: String,
    pub(super) line: usize,
}

/// Resource facts of one file, leaving out test scope.
#[derive(Default)]
pub(in crate::debt) struct LifetimeScan {
    pub(super) types: Vec<TypeSite>,
    pub(super) claims: Vec<ClaimSite>,
    pub(super) params: Vec<Borrower>,
    pub(super) functions: Vec<Borrower>,
    pub(super) installs: Vec<Install>,
    /// Lines of macros whose body declares a resource.
    pub(super) macros: Vec<usize>,
}

impl LifetimeScan {
    /// Scans a parsed file; `in_test` marks one that is test code as a whole.
    pub(in crate::debt) fn of(
        file: &syn::File,
        test_features: &BTreeSet<String>,
        in_test: bool,
    ) -> Self {
        let mut renames = Renames::default();
        renames.visit_file(file);
        let mut visitor = Visitor {
            test_features,
            renames,
            in_test,
            owner: None,
            function: String::new(),
            scan: Self::default(),
        };
        visitor.visit_file(file);
        visitor.scan
    }
}

/// Import renames and type aliases of one file, by the name it uses.
#[derive(Default)]
struct Renames(BTreeMap<String, String>);

impl Renames {
    /// The declared name behind a name used in this file.
    fn resolve(&self, mut name: String) -> String {
        // Bounded, since names of different modules may form a cycle.
        for _ in 0..self.0.len() {
            match self.0.get(&name) {
                Some(declared) => name.clone_from(declared),
                None => break,
            }
        }
        name
    }

    fn last_segment(&self, path: &syn::Path) -> Option<String> {
        let segment = path.segments.last()?;
        Some(self.resolve(segment.ident.to_string()))
    }
}

impl Visit<'_> for Renames {
    fn visit_use_rename(&mut self, rename: &syn::UseRename) {
        self.0
            .insert(rename.rename.to_string(), rename.ident.to_string());
    }

    fn visit_item_type(&mut self, item: &syn::ItemType) {
        if let Some(name) = type_name(&item.ty) {
            self.0.insert(item.ident.to_string(), name);
        }
    }
}

struct Visitor<'a> {
    test_features: &'a BTreeSet<String>,
    renames: Renames,
    in_test: bool,
    /// The enclosing `impl`'s type, which `Self` names.
    owner: Option<String>,
    function: String,
    scan: LifetimeScan,
}

impl Visitor<'_> {
    /// Visits a nested scope that is test code when its attributes say so.
    fn enter_scope(&mut self, attributes: &[syn::Attribute], visit: impl FnOnce(&mut Self)) {
        let previous = self.in_test;
        self.in_test |= marks_test_scope(attributes, self.test_features);
        visit(self);
        self.in_test = previous;
    }

    /// Records what a function borrows, then visits it under its name.
    fn enter_function(&mut self, signature: &syn::Signature, visit: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.function, signature.ident.to_string());
        let parameters = signature.inputs.iter().filter_map(|input| match input {
            syn::FnArg::Typed(input) => Some(input),
            syn::FnArg::Receiver(_) => None,
        });
        self.record_function(parameters, signature.ident.span().start().line);
        visit(self);
        self.function = previous;
    }

    fn record_function<'p>(
        &mut self,
        parameters: impl Iterator<Item = &'p syn::PatType>,
        line: usize,
    ) {
        if self.in_test {
            return;
        }
        let types = parameters
            .filter(|parameter| !marks_test_scope(&parameter.attrs, self.test_features))
            .map(|parameter| &*parameter.ty);
        let borrows = self.borrows(types);
        if !borrows.named.is_empty() {
            self.scan.functions.push(Borrower {
                name: self.function.clone(),
                line,
                borrows,
            });
        }
    }

    fn borrows<'t>(&self, types: impl Iterator<Item = &'t syn::Type>) -> Borrows {
        let mut borrows = BorrowedTypes {
            renames: &self.renames,
            found: Borrows::default(),
        };
        for ty in types {
            borrows.visit_type(ty);
        }
        borrows.found
    }

    /// Fields that exist outside tests.
    fn production_fields<'f>(
        &self,
        fields: &'f syn::Fields,
    ) -> impl Iterator<Item = &'f syn::Field> {
        fields
            .iter()
            .filter(move |field| !marks_test_scope(&field.attrs, self.test_features))
    }

    fn record_type(&mut self, name: &syn::Ident, attributes: &[syn::Attribute], fields: usize) {
        self.scan.types.push(TypeSite {
            name: name.to_string(),
            line: name.span().start().line,
            fields,
            derives_resource: self.derives(attributes, "Resource"),
        });
    }

    fn derives(&self, attributes: &[syn::Attribute], name: &str) -> bool {
        attributes
            .iter()
            .any(|attribute| self.meta_derives(&attribute.meta, name))
    }

    /// Whether an attribute derives `name` in production, directly or through `cfg_attr`.
    fn meta_derives(&self, meta: &syn::Meta, name: &str) -> bool {
        let syn::Meta::List(list) = meta else {
            return false;
        };
        if list.path.is_ident("derive") {
            return list
                .parse_args_with(Punctuated::<syn::Path, syn::Token![,]>::parse_terminated)
                .is_ok_and(|traits| {
                    traits
                        .iter()
                        .any(|path| self.renames.last_segment(path).as_deref() == Some(name))
                });
        }
        list.path.is_ident("cfg_attr")
            && list
                .parse_args_with(Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated)
                .is_ok_and(|metas| {
                    let mut metas = metas.iter();
                    metas
                        .next()
                        .is_some_and(|condition| !requires_test(condition, self.test_features))
                        && metas.any(|meta| self.meta_derives(meta, name))
                })
    }

    /// Records a call to a resource installer, given its generic and value arguments.
    fn record_install(
        &mut self,
        function: &syn::Ident,
        generics: Option<&syn::AngleBracketedGenericArguments>,
        arguments: &Punctuated<syn::Expr, syn::Token![,]>,
    ) {
        let (session, takes_value) = match function.to_string().as_str() {
            "init_resource" | "get_resource_or_init" => (false, false),
            "insert_resource" => (false, true),
            "init_session_resource" => (true, false),
            "insert_session_resource" => (true, true),
            _ => return,
        };
        let name = generics.and_then(last_type_argument).or_else(|| {
            let value = arguments.last().filter(|_| takes_value)?;
            value_type(value)
        });
        let name = match name {
            Some(name) if name == "Self" => self.owner.clone(),
            name => name.map(|name| self.renames.resolve(name)),
        };
        if let Some(name) = name
            && !self.in_test
        {
            self.scan.installs.push(Install {
                session,
                name,
                line: function.span().start().line,
            });
        }
    }

    /// Whether a macro body derives or implements `Resource`, which no scan can follow.
    fn declares_resource(&self, tokens: TokenStream) -> bool {
        let is_resource =
            |ident: &syn::Ident| self.renames.resolve(ident.to_string()) == "Resource";
        let tokens: Vec<_> = tokens.into_iter().collect();
        tokens.windows(2).any(|pair| match pair {
            [TokenTree::Ident(derive), TokenTree::Group(traits)] if derive == "derive" => traits
                .stream()
                .into_iter()
                .any(|token| matches!(&token, TokenTree::Ident(ident) if is_resource(ident))),
            [TokenTree::Ident(name), TokenTree::Ident(next)] => next == "for" && is_resource(name),
            _ => false,
        }) || tokens.into_iter().any(|token| match token {
            TokenTree::Group(group) => self.declares_resource(group.stream()),
            _ => false,
        })
    }
}

impl<'ast> Visit<'ast> for Visitor<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        self.enter_scope(item_attributes(item), |this| {
            syn::visit::visit_item(this, item);
        });
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if self.in_test {
            return;
        }
        let fields = self.production_fields(&item.fields).count();
        self.record_type(&item.ident, &item.attrs, fields);
        if self.derives(&item.attrs, "SystemParam") {
            let types = self.production_fields(&item.fields).map(|field| &field.ty);
            let borrows = self.borrows(types);
            self.scan.params.push(Borrower {
                name: item.ident.to_string(),
                line: item.ident.span().start().line,
                borrows,
            });
        }
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if self.in_test {
            return;
        }
        let fields: usize = item
            .variants
            .iter()
            .filter(|variant| !marks_test_scope(&variant.attrs, self.test_features))
            .map(|variant| self.production_fields(&variant.fields).count())
            .sum();
        self.record_type(&item.ident, &item.attrs, fields);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let owner = type_name(&item.self_ty).map(|name| self.renames.resolve(name));
        let implemented = match &item.trait_ {
            Some((None, path, _)) => self.renames.last_segment(path),
            _ => None,
        };
        let claim = match implemented.as_deref() {
            Some("Resource") => Some(Claim::Resource),
            Some("SessionScoped") => Some(Claim::Session),
            Some("ProcessScoped") => Some(Claim::Process),
            _ => None,
        };
        if let (Some(claim), Some(name), false) = (claim, &owner, self.in_test) {
            self.scan.claims.push(ClaimSite {
                claim,
                name: name.clone(),
                line: item.impl_token.span().start().line,
            });
        }
        let previous = std::mem::replace(&mut self.owner, owner);
        syn::visit::visit_item_impl(self, item);
        self.owner = previous;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.enter_function(&item.sig, |this| {
            syn::visit::visit_item_fn(this, item);
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.enter_scope(&item.attrs, |this| {
            this.enter_function(&item.sig, |this| {
                syn::visit::visit_impl_item_fn(this, item);
            });
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.enter_scope(&item.attrs, |this| {
            this.enter_function(&item.sig, |this| {
                syn::visit::visit_trait_item_fn(this, item);
            });
        });
    }

    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        let parameters = closure.inputs.iter().filter_map(|input| match input {
            syn::Pat::Type(input) => Some(input),
            _ => None,
        });
        self.record_function(parameters, closure.or1_token.span().start().line);
        syn::visit::visit_expr_closure(self, closure);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.enter_scope(&call.attrs, |this| {
            this.record_install(&call.method, call.turbofish.as_ref(), &call.args);
            syn::visit::visit_expr_method_call(this, call);
        });
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        self.enter_scope(&call.attrs, |this| {
            if let syn::Expr::Path(function) = &*call.func
                && let Some(segment) = function.path.segments.last()
            {
                let generics = match &segment.arguments {
                    syn::PathArguments::AngleBracketed(generics) => Some(generics),
                    _ => None,
                };
                this.record_install(&segment.ident, generics, &call.args);
            }
            syn::visit::visit_expr_call(this, call);
        });
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if !self.in_test && self.declares_resource(mac.tokens.clone()) {
            self.scan.macros.push(mac.path.span().start().line);
        }
    }
}

/// Collects the types named anywhere in a type, and those behind its `ResMut`s.
struct BorrowedTypes<'a> {
    renames: &'a Renames,
    found: Borrows,
}

impl<'ast> Visit<'ast> for BorrowedTypes<'_> {
    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        if let Some(segment) = ty.path.segments.last() {
            let name = self.renames.resolve(segment.ident.to_string());
            if name == "ResMut"
                && let syn::PathArguments::AngleBracketed(generics) = &segment.arguments
                && let Some(written) = last_type_argument(generics)
            {
                self.found.written.insert(self.renames.resolve(written));
            }
            self.found.named.insert(name);
        }
        syn::visit::visit_type_path(self, ty);
    }
}

/// The name of the last type argument, such as `T` in `<'w, T>`.
fn last_type_argument(generics: &syn::AngleBracketedGenericArguments) -> Option<String> {
    generics
        .args
        .iter()
        .rev()
        .find_map(|argument| match argument {
            syn::GenericArgument::Type(ty) => Some(type_name(ty)),
            _ => None,
        })
        .flatten()
}

/// The type an expression visibly builds: `T { .. }`, `T(..)`, `T::f(..)`, `T` or `T::Variant`.
fn value_type(value: &syn::Expr) -> Option<String> {
    let (qualified, path) = match value {
        syn::Expr::Struct(value) => (&value.qself, &value.path),
        syn::Expr::Path(value) => (&value.qself, &value.path),
        syn::Expr::Call(call) => match &*call.func {
            syn::Expr::Path(function) => (&function.qself, &function.path),
            _ => return None,
        },
        syn::Expr::Paren(inner) => return value_type(&inner.expr),
        syn::Expr::Group(inner) => return value_type(&inner.expr),
        _ => return None,
    };
    if let Some(qualified) = qualified {
        return type_name(&qualified.ty);
    }
    // Types are capitalised and functions and modules are not, so `T` wins in `T::Variant`.
    let is_type = |name: &String| name.starts_with(char::is_uppercase);
    let mut names = path
        .segments
        .iter()
        .rev()
        .map(|name| name.ident.to_string());
    let last = names.next().filter(is_type);
    names.next().filter(is_type).or(last)
}

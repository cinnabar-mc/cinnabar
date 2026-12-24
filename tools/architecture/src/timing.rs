use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use syn::{spanned::Spanned, visit::Visit};

use crate::{
    ArchitectureError,
    parallel::Parsed,
    paths::relative_slash,
    policy::Policy,
    read,
    rust_scope::{
        ModulePaths, inherited_test_files, is_rust_test, item_attributes, marks_test_scope,
    },
};

const SLEEP_HELP: &str = "tests wait with `test_time::eventually` (Rust) or `testwait` or `testing/synctest` (Go), never sleep";
const CLOCK_HELP: &str = "domain code takes `now` from its caller; only edge code reads the clock";

/// The timing calls of one source, or why it does not parse.
pub(super) struct TimingScan(Result<RustScan, String>);

impl TimingScan {
    pub(super) fn of(source: &Parsed, test_features: &BTreeSet<String>) -> Self {
        let relative = source.relative;
        Self(match source.file {
            Ok(file) => {
                let mut scan = RustScan::new(source.path, is_rust_test(relative), test_features);
                scan.visit_file(file);
                Ok(scan)
            }
            Err(error) => Err(format!(
                "{relative}:{}: cannot parse Rust for timing check: {error}",
                error.span().start().line
            )),
        })
    }
}

/// Rejects sleeps in tests and clock reads in clock-free crates' `src/`, except listed exceptions.
pub(super) fn check_timing<'a>(
    root: &Path,
    policy: &Policy,
    files: &[PathBuf],
    sources: impl Iterator<Item = (&'a PathBuf, String, TimingScan)>,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    let rules = &policy.timing;
    for exception in &rules.sleep_exceptions {
        if exception.reason.trim().is_empty() {
            diagnostics.push(format!(
                "{}: sleep exception needs a reason",
                exception.path
            ));
        }
    }
    let mut used = vec![false; rules.sleep_exceptions.len()];
    let mut scans = BTreeMap::new();
    for path in files {
        let relative = relative_slash(root, path);
        if relative.ends_with("_test.go") {
            for (index, line) in read(path)?.lines().enumerate() {
                if line
                    .split("//")
                    .next()
                    .unwrap_or("")
                    .contains("time.Sleep(")
                {
                    report_sleep(&relative, index + 1, policy, &mut used, diagnostics);
                }
            }
        }
    }
    for (path, relative, scan) in sources {
        match scan.0 {
            Ok(scan) => {
                scans.insert(
                    path.canonicalize().unwrap_or_else(|_| path.clone()),
                    (relative, scan),
                );
            }
            Err(error) => diagnostics.push(error),
        }
    }
    let test_files = inherited_test_files(
        scans
            .iter()
            .map(|(path, (_, scan))| (path, scan.file_test, scan.modules.as_slice())),
    );
    for (path, (relative, scan)) in scans {
        let file_test = scan.file_test || test_files.contains(&path);
        let clock_free = rules
            .clock_free_crates
            .iter()
            .any(|krate| relative.starts_with(&format!("{krate}/src/")));
        for (line, test, sleep) in scan.calls {
            if sleep && (file_test || test) {
                report_sleep(&relative, line, policy, &mut used, diagnostics);
            } else if !sleep && clock_free && !file_test && !test {
                diagnostics.push(format!("{relative}:{line}: {CLOCK_HELP}"));
            }
        }
    }
    for (exception, used) in rules.sleep_exceptions.iter().zip(used) {
        if !used {
            diagnostics.push(format!(
                "{}: stale sleep exception; the file no longer sleeps",
                exception.path
            ));
        }
    }
    Ok(())
}

/// Records a test sleep or marks its file's explicit exception as used.
fn report_sleep(
    relative: &str,
    line: usize,
    policy: &Policy,
    used: &mut [bool],
    diagnostics: &mut Vec<String>,
) {
    match policy
        .timing
        .sleep_exceptions
        .iter()
        .position(|entry| entry.path == relative)
    {
        Some(index) => used[index] = true,
        None => diagnostics.push(format!("{relative}:{line}: {SLEEP_HELP}")),
    }
}

/// Collects imported paths, expanding groups, aliases, and the two supported sleep globs.
fn import_paths(
    tree: &syn::UseTree,
    prefix: Vec<String>,
    imports: &mut BTreeMap<String, Vec<String>>,
) {
    match tree {
        syn::UseTree::Path(path) => {
            let mut prefix = prefix;
            prefix.push(path.ident.to_string());
            import_paths(&path.tree, prefix, imports);
        }
        syn::UseTree::Name(name) => {
            let mut path = prefix;
            if name.ident != "self" {
                path.push(name.ident.to_string());
            }
            if let Some(name) = path.last() {
                imports.insert(name.clone(), path);
            }
        }
        syn::UseTree::Rename(rename) => {
            let mut path = prefix;
            if rename.ident != "self" {
                path.push(rename.ident.to_string());
            }
            imports.insert(rename.rename.to_string(), path);
        }
        syn::UseTree::Group(group) => {
            for tree in &group.items {
                import_paths(tree, prefix.clone(), imports);
            }
        }
        syn::UseTree::Glob(_) => {
            if prefix == ["std", "thread"] || prefix == ["tokio", "time"] {
                let mut path = prefix;
                path.push("sleep".into());
                imports.insert("sleep".into(), path);
            }
        }
    }
}

/// Parsed calls retain their item scope so module inheritance can be applied after all files are read.
struct RustScan {
    test_features: BTreeSet<String>,
    file_test: bool,
    in_test: bool,
    module_paths: ModulePaths,
    imports: BTreeMap<String, Vec<String>>,
    calls: Vec<(usize, bool, bool)>,
    modules: Vec<(PathBuf, bool)>,
}

impl RustScan {
    /// Starts a file scan using Rust's module directory rules.
    fn new(path: &Path, file_test: bool, test_features: &BTreeSet<String>) -> Self {
        Self {
            test_features: test_features.clone(),
            file_test,
            in_test: file_test,
            module_paths: ModulePaths::new(path),
            imports: BTreeMap::new(),
            calls: Vec::new(),
            modules: Vec::new(),
        }
    }

    /// Loads item imports before visiting calls, since Rust imports are independent of item order.
    fn collect_imports<'a>(&mut self, items: impl Iterator<Item = &'a syn::Item>) {
        for item in items {
            if let syn::Item::Use(item) = item {
                import_paths(&item.tree, Vec::new(), &mut self.imports);
            }
        }
    }

    /// Resolves imports and records supported calls with their enclosing scope and token line.
    fn record_call(&mut self, mut path: Vec<String>, span: Span) {
        if let Some(import) = path.first().and_then(|name| self.imports.get(name)) {
            path = import
                .iter()
                .cloned()
                .chain(path.into_iter().skip(1))
                .collect();
        }
        let sleep = path == ["std", "thread", "sleep"]
            || path == ["thread", "sleep"]
            || path == ["tokio", "time", "sleep"];
        let clock = path.len() >= 2
            && path.last().is_some_and(|name| name == "now")
            && matches!(path[path.len() - 2].as_str(), "Instant" | "SystemTime");
        if sleep || clock {
            self.calls.push((span.start().line, self.in_test, sleep));
        }
    }

    /// Finds call paths followed by parentheses in macro tokens, descending into every group.
    fn scan_macro_tokens(&mut self, tokens: TokenStream) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        let mut remaining = tokens.as_slice();
        while let Some((token, tail)) = remaining.split_first() {
            remaining = tail;
            match token {
                TokenTree::Group(group) => self.scan_macro_tokens(group.stream()),
                TokenTree::Ident(first) => {
                    let mut path = vec![first.to_string()];
                    while let [
                        TokenTree::Punct(left),
                        TokenTree::Punct(right),
                        TokenTree::Ident(next),
                        rest @ ..,
                    ] = remaining
                    {
                        if left.as_char() != ':' || right.as_char() != ':' {
                            break;
                        }
                        path.push(next.to_string());
                        remaining = rest;
                    }
                    if matches!(remaining.first(), Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis)
                    {
                        self.record_call(path, first.span());
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for RustScan {
    /// Applies file-level test attributes before visiting its imports and items.
    fn visit_file(&mut self, file: &'ast syn::File) {
        self.file_test |= marks_test_scope(&file.attrs, &self.test_features);
        self.in_test = self.file_test;
        self.collect_imports(file.items.iter());
        syn::visit::visit_file(self, file);
    }

    /// Keeps cfg-based test scope inside the attributed item.
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let previous = self.in_test;
        self.in_test |= marks_test_scope(item_attributes(item), &self.test_features);
        syn::visit::visit_item(self, item);
        self.in_test = previous;
    }

    /// Applies test scope to individual impl members without affecting their siblings.
    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs[..],
            syn::ImplItem::Fn(item) => &item.attrs[..],
            syn::ImplItem::Type(item) => &item.attrs[..],
            syn::ImplItem::Macro(item) => &item.attrs[..],
            _ => &[],
        };
        let previous = self.in_test;
        self.in_test |= marks_test_scope(attrs, &self.test_features);
        syn::visit::visit_impl_item(self, item);
        self.in_test = previous;
    }

    /// Applies test scope to individual trait members without affecting their siblings.
    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs[..],
            syn::TraitItem::Fn(item) => &item.attrs[..],
            syn::TraitItem::Type(item) => &item.attrs[..],
            syn::TraitItem::Macro(item) => &item.attrs[..],
            _ => &[],
        };
        let previous = self.in_test;
        self.in_test |= marks_test_scope(attrs, &self.test_features);
        syn::visit::visit_trait_item(self, item);
        self.in_test = previous;
    }

    /// Scans inline modules and records resolved files for out-of-line declarations.
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if let Some((_, items)) = &module.content {
            let old_paths = self.module_paths.clone();
            let old_imports = self.imports.clone();
            self.module_paths.push_inline(&module.ident.to_string());
            self.collect_imports(items.iter());
            syn::visit::visit_item_mod(self, module);
            self.module_paths = old_paths;
            self.imports = old_imports;
        } else if let Some(path) = self.module_paths.resolve(module) {
            self.modules.push((path, self.in_test));
        }
    }

    /// Makes block-local imports visible only within that block.
    fn visit_block(&mut self, block: &'ast syn::Block) {
        let previous = self.imports.clone();
        self.collect_imports(block.stmts.iter().filter_map(|statement| match statement {
            syn::Stmt::Item(item) => Some(item),
            _ => None,
        }));
        syn::visit::visit_block(self, block);
        self.imports = previous;
    }

    /// Scans macro arguments using the same scope and import rules as parsed expressions.
    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.scan_macro_tokens(mac.tokens.clone());
    }

    /// Records sleeps and clock reads whether called or passed on, as in `.then(Instant::now)`.
    fn visit_expr_path(&mut self, function: &'ast syn::ExprPath) {
        let path = function
            .path
            .segments
            .iter()
            .map(|part| part.ident.to_string())
            .collect();
        self.record_call(path, function.span());
        syn::visit::visit_expr_path(self, function);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parallel::scan_sources, paths::is_rust, rust_scope::test_support_features};

    /// Runs the timing gate on a temporary repository with a clock-free fixture crate.
    fn diagnostics(sources: &[(&str, &str)]) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        let files: Vec<_> = sources
            .iter()
            .map(|(name, source)| {
                let path = root.path().join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, source).unwrap();
                path
            })
            .collect();
        let policy = toml::from_str::<Policy>(
            "production_rust_max = 1000\nmodule_root_max = 1000\npowershell_max = 1000\ntest_max = 1000\n[[crates]]\nname = 'a'\npath = 'crates/a'\ntest_support_features = ['test-support']\n[timing]\nclock_free_crates = ['crates/a']"
        ).unwrap();
        let rust: Vec<_> = files.iter().filter(|path| is_rust(path)).collect();
        let scans = scan_sources(root.path(), &rust, |source| {
            let scan = TimingScan::of(source, &test_support_features(&policy));
            (source.relative.to_owned(), scan)
        })
        .unwrap();
        let sources = rust.into_iter().zip(scans);
        let sources = sources.map(|(path, (relative, scan))| (path, relative, scan));
        let mut diagnostics = Vec::new();
        check_timing(root.path(), &policy, &files, sources, &mut diagnostics).unwrap();
        diagnostics.sort();
        diagnostics
    }

    // Fixtures behind a registered test-support feature are test code; unregistered features are not.
    #[test]
    fn registered_test_support_features_are_test_scope() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            r#"
#[cfg(any(test, feature = "test-support"))]
fn fixture() { std::thread::sleep(Duration::ZERO); Instant::now(); }
#[cfg(any(test, feature = "other"))]
fn shipped() { Instant::now(); }
"#,
        )]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].contains("lib.rs:3") && found[0].contains("never sleep"),
            "{found:?}"
        );
        assert!(
            found[1].contains("lib.rs:5") && found[1].contains("only edge code reads the clock"),
            "{found:?}"
        );
    }

    #[test]
    fn test_files_and_helper_directories_count_as_tests() {
        for path in [
            "crates/a/src/tests.rs",
            "crates/a/src/foo_tests.rs",
            "crates/a/tests/it/main.rs",
            "crates/a/src/foo_tests/carrier.rs",
        ] {
            assert!(is_rust_test(path), "{path}");
        }
        assert!(!is_rust_test("crates/a/src/contests.rs"));
        assert!(!is_rust_test("crates/a/src/latest/mod.rs"));
    }

    #[test]
    fn braces_strings_and_comments_do_not_change_scope_or_count_as_calls() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            r#"
#[cfg(test)] fn helper() { let text = "{"; }
fn live() {
    let text = "std::thread::sleep(Instant::now())";
    // std::thread::sleep(Instant::now());
    Instant::now();
}
"#,
        )]);
        assert_eq!(found, [format!("crates/a/src/lib.rs:6: {CLOCK_HELP}")]);
    }

    #[test]
    fn multiline_test_function_allows_clocks_and_rejects_sleep() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            "#[cfg(test)]\nfn helper(\n    a: u32,\n    b: u32,\n) {\n    Instant::now();\n    std::thread::sleep(Duration::ZERO);\n}\nfn live() { SystemTime::now(); }",
        )]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/lib.rs:7: {SLEEP_HELP}"),
                format!("crates/a/src/lib.rs:9: {CLOCK_HELP}")
            ]
        );
    }

    #[test]
    fn cfg_predicates_must_require_test_in_every_alternative() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            "#[cfg(all(test, unix))] fn a() { Instant::now(); }\n#[cfg(any(test, unix))] fn b() { Instant::now(); }\n#[cfg(not(test))] fn c() { SystemTime::now(); }\n#[cfg(any(test, all(test, unix)))] fn d() { Instant::now(); }",
        )]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/lib.rs:2: {CLOCK_HELP}"),
                format!("crates/a/src/lib.rs:3: {CLOCK_HELP}")
            ]
        );
    }

    #[test]
    fn out_of_line_test_scope_follows_nested_modules_and_explicit_paths() {
        let found = diagnostics(&[
            ("crates/a/src/lib.rs", "mod forms;\nmod ordinary;"),
            (
                "crates/a/src/forms.rs",
                "#[cfg(test)] mod snapshots;\n#[cfg(test)] #[path = \"support.rs\"] mod helpers;\n#[cfg(test)] mod inline { mod child; }",
            ),
            (
                "crates/a/src/forms/snapshots.rs",
                "mod nested;\nfn helper() { std::thread::sleep(Duration::ZERO); Instant::now(); }",
            ),
            (
                "crates/a/src/forms/snapshots/nested/mod.rs",
                "fn helper() { thread::sleep(Duration::ZERO); SystemTime::now(); }",
            ),
            (
                "crates/a/src/support.rs",
                "fn helper() { thread::sleep(Duration::ZERO); Instant::now(); }",
            ),
            (
                "crates/a/src/forms/inline/child.rs",
                "fn helper() { thread::sleep(Duration::ZERO); Instant::now(); }",
            ),
            ("crates/a/src/ordinary.rs", "fn live() { Instant::now(); }"),
        ]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/forms/inline/child.rs:1: {SLEEP_HELP}"),
                format!("crates/a/src/forms/snapshots.rs:2: {SLEEP_HELP}"),
                format!("crates/a/src/forms/snapshots/nested/mod.rs:1: {SLEEP_HELP}"),
                format!("crates/a/src/ordinary.rs:1: {CLOCK_HELP}"),
                format!("crates/a/src/support.rs:1: {SLEEP_HELP}"),
            ]
        );
    }

    #[test]
    fn tokio_and_imported_sleeps_are_calls_even_when_awaited() {
        let found = diagnostics(&[(
            "crates/a/tests/async.rs",
            "use std::thread::{self, sleep};\nuse tokio::time;\nasync fn helper() {\n    tokio::time::sleep(Duration::ZERO).await;\n    time::sleep(Duration::ZERO).await;\n    sleep(Duration::ZERO);\n    thread::sleep(Duration::ZERO);\n    { use tokio::time::sleep as pause; pause(Duration::ZERO).await; }\n    pause(Duration::ZERO);\n}",
        )]);
        assert_eq!(
            found,
            (4..=8)
                .map(|line| format!("crates/a/tests/async.rs:{line}: {SLEEP_HELP}"))
                .collect::<Vec<_>>()
        );
        assert!(
            diagnostics(&[(
                "crates/a/tests/other.rs",
                "use other::time; fn helper() { time::sleep(); sleep(); }"
            )])
            .is_empty()
        );
    }

    #[test]
    fn test_impl_and_trait_members_have_their_own_scope() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            "impl A { #[cfg(test)] fn helper() { Instant::now(); thread::sleep(Duration::ZERO); } fn live() { Instant::now(); } }\ntrait B { #[cfg(test)] fn helper() { SystemTime::now(); } }",
        )]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/lib.rs:1: {SLEEP_HELP}"),
                format!("crates/a/src/lib.rs:1: {CLOCK_HELP}")
            ]
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_attributes_set_scope_without_cfg() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            "#[test] fn sync() { Instant::now(); thread::sleep(Duration::ZERO); }\n#[tokio::test] async fn asynchronous() { SystemTime::now(); tokio::time::sleep(Duration::ZERO).await; }\n#[custom::test(option)] fn custom() { Instant::now(); std::thread::sleep(Duration::ZERO); }\n#[custom::testing] fn other_attribute() { Instant::now(); }\nfn live() { SystemTime::now(); }",
        )]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/lib.rs:1: {SLEEP_HELP}"),
                format!("crates/a/src/lib.rs:2: {SLEEP_HELP}"),
                format!("crates/a/src/lib.rs:3: {SLEEP_HELP}"),
                format!("crates/a/src/lib.rs:4: {CLOCK_HELP}"),
                format!("crates/a/src/lib.rs:5: {CLOCK_HELP}"),
            ]
        );
    }

    #[test]
    fn functions_passed_by_path_count_as_calls() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            r#"use std::time::Instant as Clock;
fn live(enabled: bool) {
    enabled.then(Instant::now);
    let read = std::time::SystemTime::now;
    enabled.then(Clock::now);
    enabled.then(Instant::elapsed);
    enabled.then(|| now);
}
#[cfg(test)] fn helper() { Some(Duration::ZERO).map(std::thread::sleep); true.then(Instant::now); }
"#,
        )]);
        assert_eq!(
            found,
            [
                format!("crates/a/src/lib.rs:3: {CLOCK_HELP}"),
                format!("crates/a/src/lib.rs:4: {CLOCK_HELP}"),
                format!("crates/a/src/lib.rs:5: {CLOCK_HELP}"),
                format!("crates/a/src/lib.rs:9: {SLEEP_HELP}"),
            ]
        );
    }

    #[test]
    fn macro_arguments_reject_production_clocks() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            r#"use std::time::Instant as Clock;
fn live() {
    format!("{:?}", Instant::now());
    outer!({ [nested!(SystemTime::now())] });
    format!("{:?}", Clock::now());
    outer!("Instant::now() thread::sleep()", Instant::now);
    format!("{:?}", thread::sleep(Duration::ZERO));
}
#[cfg(test)] fn helper() { format!("{:?}", Instant::now()); }
"#,
        )]);
        assert_eq!(
            found,
            (3..=5)
                .map(|line| format!("crates/a/src/lib.rs:{line}: {CLOCK_HELP}"))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn macro_arguments_reject_test_sleeps() {
        let found = diagnostics(&[(
            "crates/a/src/lib.rs",
            r#"#[cfg(test)] mod checks {
    use std::thread::sleep;
    use tokio::time;
    use tokio::time::sleep as pause;
    async fn helper() {
        assert_eq!(sleep(Duration::ZERO), ());
        outer!({ [thread::sleep(Duration::ZERO)] });
        assert!(tokio::time::sleep(Duration::ZERO).await);
        assert!(time::sleep(Duration::ZERO).await);
        assert!(pause(Duration::ZERO).await);
        outer!("thread::sleep()", thread::sleep);
        // assert!(thread::sleep(Duration::ZERO));
        { use other::sleep; assert_eq!(sleep(), ()); }
    }
}
"#,
        )]);
        let mut expected: Vec<_> = (6..=10)
            .map(|line| format!("crates/a/src/lib.rs:{line}: {SLEEP_HELP}"))
            .collect();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[test]
    fn parse_errors_are_file_diagnostics() {
        let found = diagnostics(&[("crates/a/src/broken.rs", "fn broken( {")]);
        assert_eq!(found.len(), 1);
        assert!(
            found[0].starts_with("crates/a/src/broken.rs:1: cannot parse Rust for timing check:")
        );
    }
}

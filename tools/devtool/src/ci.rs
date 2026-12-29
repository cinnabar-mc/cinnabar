use std::collections::BTreeSet;

use workspace_declarations::within;

use crate::{
    Package, Selection,
    selection::{normalize, select_packages},
};

/// Workflow definitions; a change to them can change what any job runs.
const CI_INPUTS: &[&str] = &[".github/workflows", ".github/actions"];

/// The workspace-wide architecture gate, which reads every crate's sources.
const ARCHITECTURE_GATE: &str = "tools/architecture";

/// Rust work a pull request needs. It runs on Linux; full runs cover the other platforms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiPlan {
    pub selection: Selection,
}

/// Plans pull-request checks: affected packages, or the whole workspace when a workflow or the
/// architecture gate changes.
#[must_use]
pub fn plan_ci(changed_paths: &[&str], packages: &[Package]) -> CiPlan {
    let touches = |root: &str| {
        changed_paths
            .iter()
            .any(|path| within(&normalize(path), root))
    };
    let selection = if CI_INPUTS.iter().any(|&root| touches(root)) || touches(ARCHITECTURE_GATE) {
        Selection::Workspace
    } else {
        select_packages(changed_paths, packages)
    };
    CiPlan { selection }
}

impl CiPlan {
    /// Renders `key=value` lines for `$GITHUB_OUTPUT`. Tests are nextest filtersets, which
    /// `.github/scripts/test_packages.py` turns into packages that reuse the workspace's cache.
    #[must_use]
    pub fn outputs(&self, packages: &[Package]) -> String {
        let (scope, affected): (_, Vec<&Package>) = match &self.selection {
            Selection::Workspace => ("workspace", packages.iter().collect()),
            Selection::Packages(names) => (
                "packages",
                packages
                    .iter()
                    .filter(|package| names.contains(&package.name))
                    .collect(),
            ),
            Selection::NoPackages => ("none", Vec::new()),
        };
        let tests = if self.selection == Selection::Workspace {
            "all()".into()
        } else {
            filterset(affected.iter().map(|package| package.name.as_str()))
        };
        format!(
            "scope={scope}\nnames={}\ntests={tests}\n",
            affected
                .iter()
                .map(|package| package.name.as_str())
                .collect::<Vec<_>>()
                .join(" "),
        )
    }

    /// Whether the change can move a performance budget: it affects a budgeted crate, or this
    /// crate, which owns the runner and the budget files.
    pub(crate) fn affects_budgets(&self, budgeted: &BTreeSet<String>) -> bool {
        match &self.selection {
            Selection::Workspace => true,
            Selection::Packages(names) => names
                .iter()
                .any(|name| name == env!("CARGO_PKG_NAME") || budgeted.contains(name)),
            Selection::NoPackages => false,
        }
    }
}

/// Joins nextest `package(=name)` matchers. Returns `none()` for no names, which workflow
/// expressions would otherwise treat as unset.
fn filterset<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let matchers = names
        .map(|name| format!("package(={name})"))
        .collect::<Vec<_>>();
    if matchers.is_empty() {
        "none()".into()
    } else {
        matchers.join(" | ")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::plan_ci;
    use crate::{Package, Selection};

    fn workspace() -> Vec<Package> {
        vec![
            Package::new("world", "crates/world", &[]),
            Package::new("render", "crates/render", &["world"]),
            Package::new("launcher", "crates/launcher", &[]),
            Package::new("cinnabar", "app", &["render", "launcher"]),
            Package::new("devtool", "tools/devtool", &[]),
            Package::new("architecture", "tools/architecture", &[]),
        ]
    }

    #[test]
    fn workflow_gate_and_unclassified_changes_check_everything() {
        for path in [
            ".github/workflows/ci.yml",
            ".github/actions/build-cache/cache.py",
            "tools/architecture/policy.toml",
            "Cargo.lock",
            "unexpected/input.txt",
        ] {
            let plan = plan_ci(&[path], &workspace());
            assert_eq!(plan.selection, Selection::Workspace, "{path}");
        }
    }

    #[test]
    fn rust_free_changes_need_no_rust_jobs() {
        let plan = plan_ci(
            &["docs/guide.md", "packaging/macos/Info.plist.in"],
            &workspace(),
        );
        assert_eq!(plan.selection, Selection::NoPackages);
        assert_eq!(
            plan.outputs(&workspace()),
            "scope=none\nnames=\ntests=none()\n"
        );
    }

    #[test]
    fn outputs_select_affected_tests_by_package() {
        let packages = workspace();
        let outputs = |path| plan_ci(&[path], &packages).outputs(&packages);
        assert_eq!(
            outputs("crates/render/src/lib.rs"),
            "scope=packages\nnames=render cinnabar\n\
             tests=package(=render) | package(=cinnabar)\n"
        );
        assert_eq!(
            outputs("Cargo.toml"),
            "scope=workspace\nnames=world render launcher cinnabar devtool architecture\n\
             tests=all()\n"
        );
    }

    #[test]
    fn performance_budgets_run_for_budgeted_crates_and_the_runner() {
        let packages = workspace();
        let budgeted = BTreeSet::from(["render".to_owned()]);
        for (path, affected) in [
            ("crates/world/src/lib.rs", true),
            ("tools/devtool/instruction-budgets/render.json", true),
            ("Cargo.toml", true),
            ("crates/launcher/src/lib.rs", false),
            ("docs/guide.md", false),
        ] {
            let plan = plan_ci(&[path], &packages);
            assert_eq!(plan.affects_budgets(&budgeted), affected, "{path}");
        }
    }
}

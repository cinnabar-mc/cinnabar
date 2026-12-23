use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Policy {
    pub(super) production_rust_max: usize,
    pub(super) module_root_max: usize,
    pub(super) powershell_max: usize,
    pub(super) test_max: usize,
    /// Ownership table that must describe every crate registered by this policy.
    #[serde(default)]
    pub(super) workspace_document: Option<String>,
    #[serde(default)]
    pub(super) vendored: Vec<VendoredRule>,
    #[serde(default)]
    pub(super) forbidden_artifacts: Vec<String>,
    #[serde(default)]
    pub(super) owned_artifacts: Vec<OwnedArtifact>,
    #[serde(default)]
    pub(super) line_baselines: Vec<LineBaseline>,
    #[serde(default, rename = "crates")]
    pub(super) crate_rules: Vec<CrateRule>,
    #[serde(default)]
    pub(super) markers: Vec<MarkerRule>,
    #[serde(default)]
    pub(super) module_boundaries: Vec<ModuleBoundary>,
    #[serde(default)]
    pub(super) reexport_allowances: Vec<ReexportAllowance>,
    #[serde(default)]
    pub(super) timing: TimingRules,
    #[serde(default)]
    pub(super) input_owner: InputOwnerRules,
    #[serde(default)]
    pub(super) identifier_literals: IdentifierRules,
    #[serde(default)]
    pub(super) identifier_literal_exceptions: Vec<IdentifierException>,
    /// The only crates that may reach Bevy or wgpu, directly or through other local crates.
    #[serde(default)]
    pub(super) engine_crates: Vec<String>,
    #[serde(default)]
    pub(super) completion_plan: Option<CompletionPlan>,
    #[serde(default)]
    pub(super) doc_budgets: Vec<DocBudget>,
    #[serde(default)]
    pub(super) material_evidence: Option<MaterialEvidence>,
    #[serde(default)]
    pub(super) god_types: Option<GodTypeLimits>,
    #[serde(default)]
    pub(super) event_discards: EventDiscardRules,
    #[serde(default)]
    pub(super) ignored_tests: IgnoredTestRules,
    #[serde(default)]
    pub(super) global_state: Option<GlobalStateRules>,
    #[serde(default)]
    pub(super) resource_lifetimes: Option<ResourceLifetimeRules>,
    #[serde(default)]
    pub(super) versioned_data: Option<VersionedDataRules>,
}

/// Documents that must each track the required completion IDs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CompletionPlan {
    pub(super) roadmap: String,
    pub(super) ledger: String,
}

/// The most bytes a document may hold.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DocBudget {
    pub(super) path: String,
    pub(super) max_bytes: usize,
    /// Text between `<!-- name:start -->` and `<!-- name:end -->` is synced from another
    /// repository and not counted.
    #[serde(default)]
    pub(super) synced_block: Option<String>,
}

/// The material evidence matrix and the tokens it must cover.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MaterialEvidence {
    pub(super) matrix: String,
    pub(super) inventory: String,
}

/// A self-mutating type reaching both limits is a God type; only new or growing ones fail.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GodTypeLimits {
    pub(super) fields: usize,
    /// Production files with an `impl` block or a function taking `&mut T`.
    pub(super) files: usize,
}

/// Enums whose variants a catch-all arm must not newly drop.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EventDiscardRules {
    pub(super) enums: Vec<String>,
}

/// Prefixes a new `#[ignore]` reason must start with; none turns the rule off.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IgnoredTestRules {
    pub(super) reasons: Vec<String>,
}

/// Crates at the process or platform edge, the only ones that may add mutable statics.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GlobalStateRules {
    pub(super) edge_crates: Vec<String>,
}

/// Crates whose ECS resources must say how long their data lives.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResourceLifetimeRules {
    /// Crate names; a trailing `*` matches every name with that prefix.
    pub(super) crates: Vec<String>,
    /// The `SystemParam` a system takes to end a session.
    pub(super) ending_param: String,
}

/// Data files named after a version must name the one `target` pins.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VersionedDataRules {
    /// The JSON manifest holding `wire_protocol` and `game_version`.
    pub(super) target: String,
    pub(super) directories: Vec<String>,
    #[serde(default)]
    pub(super) exceptions: Vec<VersionedDataException>,
}

/// A file that keeps another version in its name; the reason says why.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VersionedDataException {
    pub(super) path: String,
    pub(super) reason: String,
}

/// Identifier sources, their owners, and the remaining per-file migration budgets.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IdentifierRules {
    #[serde(default)]
    pub(super) owners: Vec<String>,
    #[serde(default)]
    pub(super) vocabularies: Vec<IdentifierVocabulary>,
    #[serde(default)]
    pub(super) block_registries: Vec<String>,
    #[serde(default)]
    pub(super) baselines: Vec<LineBaseline>,
}

/// A pinned text vocabulary and its zero-based identifier column.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IdentifierVocabulary {
    pub(super) path: String,
    pub(super) column: usize,
}

/// A literal allowed in one file for a documented reason.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct IdentifierException {
    pub(super) path: String,
    pub(super) literal: String,
    pub(super) reason: String,
}

/// Systems under `root` take input only as the frame's owner.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InputOwnerRules {
    #[serde(default)]
    pub(super) root: Option<String>,
    #[serde(default)]
    pub(super) exceptions: Vec<InputOwnerException>,
}

/// A system that takes input without being a screen, as `path::name`; the reason says why.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InputOwnerException {
    pub(super) item: String,
    pub(super) reason: String,
}

/// Tests never sleep, and listed crates never read the clock outside tests.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TimingRules {
    #[serde(default)]
    pub(super) clock_free_crates: Vec<String>,
    #[serde(default)]
    pub(super) sleep_exceptions: Vec<SleepException>,
}

/// A test file that may sleep until it is converted; the reason says why.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SleepException {
    pub(super) path: String,
    pub(super) reason: String,
}

/// Temporary, individually named forwarding APIs retained during an ownership migration.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReexportAllowance {
    pub(super) path: String,
    pub(super) exports: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LineBaseline {
    pub(super) path: String,
    pub(super) max: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VendoredRule {
    pub(super) path: String,
    pub(super) ownership_record: String,
    /// The only crate that may depend on packages in this tree, by any dependency kind.
    #[serde(default)]
    pub(super) owner: Option<String>,
}

/// Original art exempt from `forbidden_artifacts`; its record must name the path.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnedArtifact {
    pub(super) path: String,
    pub(super) ownership_record: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CrateRule {
    pub(super) name: String,
    pub(super) path: String,
    #[serde(default)]
    pub(super) allowed_dependencies: Vec<String>,
    #[serde(default)]
    pub(super) forbidden_dependencies: Vec<String>,
    /// Reject every dependency, including external and development dependencies.
    #[serde(default)]
    pub(super) dependency_free: bool,
    /// Limits all Rust source lines in a shared hub.
    #[serde(default)]
    pub(super) max_rust_lines: Option<usize>,
    /// Allows only data declarations, `ProcessScoped` markers and module wiring, with no executable items.
    #[serde(default)]
    pub(super) contract_only: bool,
    /// Reject these packages through local dependency paths, including this crate's tests.
    #[serde(default)]
    pub(super) forbidden_transitive_dependencies: Vec<String>,
    /// Reject these packages through production and build edges, while allowing test fixtures.
    #[serde(default)]
    pub(super) forbidden_production_transitive_dependencies: Vec<String>,
    /// Fixture features must stay off defaults and production dependency declarations.
    #[serde(default)]
    pub(super) test_support_features: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MarkerRule {
    pub(super) literal: String,
    pub(super) kind: MarkerKind,
    pub(super) producer: String,
    pub(super) consumer: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum MarkerKind {
    Parsed,
    LogOnly,
    HarnessOnly,
    EnvironmentVariable,
}

/// Production module paths and authoritative owned types forbidden at one boundary.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModuleBoundary {
    pub(super) path: String,
    #[serde(default)]
    pub(super) forbidden_modules: Vec<String>,
    /// Root module names forbidden through crate-relative paths, including super paths.
    #[serde(default)]
    pub(super) forbidden_crate_modules: Vec<String>,
    #[serde(default)]
    pub(super) forbidden_owned_types: Vec<String>,
    #[serde(default)]
    pub(super) ownership_exceptions: Vec<OwnershipException>,
}

/// A named immutable presentation snapshot may own a copy of one specific type.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnershipException {
    pub(super) path: String,
    pub(super) owner: String,
    pub(super) owned_type: String,
}

#[cfg(test)]
mod tests;

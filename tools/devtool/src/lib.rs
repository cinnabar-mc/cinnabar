#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "devtool commands report selections, summaries and replayed command output on the terminal"
)]

mod baseline;
#[cfg(feature = "client-tools")]
mod capture;
mod cargo_failures;
mod ci;
mod cli;
mod commands;
#[cfg(feature = "client-tools")]
mod diagnostic_bundle;
mod instruction_budgets;
mod metadata;
mod selection;
#[cfg(feature = "client-tools")]
mod startup;
#[cfg(feature = "client-tools")]
mod symbolicate;
mod web;
mod worktrees;

use std::{io, path::PathBuf};

use thiserror::Error;

pub use ci::{CiPlan, plan_ci};
pub use cli::{Options, Subcommand, parse_args, run};
pub use commands::{CommandSpec, TestRunner, extra_commands, verification_commands};
pub use metadata::{go_modules, packages_from_metadata};
pub use selection::{
    ExtraChecks, GoModule, Package, Selection, select_extra_checks, select_packages,
};

#[derive(Debug, Error)]
pub enum DevtoolError {
    #[error("failed to parse Cargo metadata: {0}")]
    Metadata(#[from] serde_json::Error),
    #[error("workspace package manifest `{manifest}` is outside workspace root `{root}`")]
    ManifestOutsideWorkspace { manifest: PathBuf, root: PathBuf },
    #[error("workspace package manifest `{0}` has no parent directory")]
    ManifestWithoutParent(PathBuf),
    #[error(
        "{0}\nusage: devtool verify-affected --base <git-ref> [--dry-run] | ci-plan --base <git-ref> | startup [--client <release-client>] [--runs <N>] | instruction-budgets [--out <dir>] [--base-counts <file>] [--accepted-in <file>] [--fail-on increase|never] [--cargo-profile <name>] | instruction-budgets --packages-with-budgets | instruction-budgets [--record] [--ratchet] --counts <file> | capture | trace-summary --trace <file> | wt-gc | diag [--data-root <path>] | symbolicate <crash folder|minidump> [--symbols <dir|zip>] | check-web | build-web --assets <dir> --out <new-dir> [--release] | mod new <name> | mod build [--project <directory>] [--release] | mod install <file.cmod> --server <world> | mod run [--project <directory>] [--release]\n\
         The mod, diag, startup, capture, trace-summary and symbolicate commands require the default `client-tools` feature."
    )]
    Usage(String),
    #[error("failed to run `{command}`: {source}")]
    Spawn { command: String, source: io::Error },
    #[error("`{command}` failed with status {status}: {stderr}")]
    Command {
        command: String,
        status: String,
        stderr: String,
    },
    #[error("`{command}` produced non-UTF-8 output")]
    NonUtf8 { command: String },
    /// A crash input or symbol source that `symbolicate` cannot read.
    #[error("{0}")]
    Symbolicate(String),
    #[error("web bundle: {0}")]
    Web(String),
}

/// Dispatches repository commands without requiring a Git base for utility commands.
pub fn dispatch(args: Vec<String>) -> Result<(), DevtoolError> {
    match args.first().map(String::as_str) {
        #[cfg(feature = "client-tools")]
        Some("mod") => cinnabar_cxb::project::run(&args[1..])
            .map_err(|error| DevtoolError::Usage(format!("{error:#}"))),
        #[cfg(feature = "client-tools")]
        Some("diag") => diagnostic_bundle::run(&args[1..]),
        #[cfg(feature = "client-tools")]
        Some("startup") => startup::run(&args[1..]),
        Some("instruction-budgets") => instruction_budgets::run(&args[1..]),
        #[cfg(feature = "client-tools")]
        Some("capture") => capture::run(&args[1..], false),
        #[cfg(feature = "client-tools")]
        Some("trace-summary") => capture::run(&args[1..], true),
        Some("wt-gc") => worktrees::run(&args[1..]),
        #[cfg(feature = "client-tools")]
        Some("symbolicate") => symbolicate::run(&args[1..]),
        Some("build-web") => web::run(&args[1..]),
        Some("check-web") => web::check(&args[1..]),
        _ => parse_args(args).and_then(|options| run(&options)),
    }
}

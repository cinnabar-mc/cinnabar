//! Deterministic performance budgets: Callgrind counts each budget test's counted region, and the
//! counts and work counters are checked against the committed per-crate budgets.

mod budget_files;
mod policy;
#[cfg(test)]
mod tests;

use crate::DevtoolError;
use budget_files::{BUDGET_DIR, Budgets, Counts, Measurement, Update};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// The release-like Cargo profile budgets are recorded with.
const PERF_PROFILE: &str = "perf";
/// Smallest change, in percent, that counts as a regression or an improvement.
const NOISE_PERCENT: f64 = 1.0;
/// Pins glibc's CPU-dependent copy strategies so runners with different CPUs count the same
/// instructions: `rep movsb`/`stosb` retire as one instruction and non-temporal copies switch
/// on cache sizes.
const GLIBC_TUNABLES: &str = "glibc.cpu.x86_rep_movsb_threshold=268435456:\
glibc.cpu.x86_rep_stosb_threshold=268435456:\
glibc.cpu.x86_non_temporal_threshold=268435456";
/// Longest a budget test may run under Callgrind, which is roughly fifty times slower than
/// native; nextest stops a native test after fifteen minutes.
const CALLGRIND_DEADLINE: Duration = Duration::from_secs(15 * 60);

/// One discovered budget test and where nextest would run it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct BudgetTest {
    id: String,
    name: String,
    binary: PathBuf,
    cwd: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FailOn {
    /// Fail on increases, missing budgets and budgets without a test.
    Increase,
    /// Only measure and report.
    Never,
}

#[derive(Debug, PartialEq, Eq)]
struct CheckOptions {
    out: Option<PathBuf>,
    /// `counts.json` measured on the merge base.
    base_counts: Option<PathBuf>,
    /// Text, such as the pull request description, that may hold a `perf-accepted:` line.
    accepted_in: Option<PathBuf>,
    fail_on: FailOn,
    profile: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Prints the budgeted packages as Cargo arguments.
    ListPackages,
    /// Applies CI's counts to the committed budgets without measuring.
    Update {
        counts: PathBuf,
        update: Update,
    },
    Check(CheckOptions),
}

/// Runs the `instruction-budgets` command.
pub(crate) fn run(args: &[String]) -> Result<(), DevtoolError> {
    let action = parse(args)?;
    let root = workspace_root()?;
    let directory = root.join(BUDGET_DIR);
    let committed = budget_files::load(&directory)?;
    match action {
        Action::ListPackages => {
            println!("{}", package_args(&committed).join(" "));
            Ok(())
        }
        Action::Update { counts, update } => {
            let measured: Counts = budget_files::read_json(&counts)?;
            require_recordable(&measured)?;
            budget_files::write(
                &directory,
                &budget_files::refresh(&committed, &measured, update),
            )
        }
        Action::Check(options) => check(&root, &committed, &options),
    }
}

/// The packages that own a budget file, sorted.
pub(crate) fn budgeted_packages(root: &Path) -> Result<BTreeSet<String>, DevtoolError> {
    Ok(budget_files::load(&root.join(BUDGET_DIR))?
        .into_keys()
        .collect())
}

/// Reads the command line; see the usage text in `DevtoolError::Usage`.
fn parse(args: &[String]) -> Result<Action, DevtoolError> {
    let mut check = CheckOptions {
        out: None,
        base_counts: None,
        accepted_in: None,
        fail_on: FailOn::Increase,
        profile: PERF_PROFILE.into(),
    };
    let mut update = Update::default();
    let mut counts = None;
    let mut list = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .ok_or_else(|| error(format!("{arg} requires a value")))
        };
        match arg.as_str() {
            "--packages-with-budgets" => list = true,
            "--record" => update.record = true,
            "--ratchet" => update.ratchet = true,
            "--counts" => counts = Some(value()?.into()),
            "--out" => check.out = Some(value()?.into()),
            "--base-counts" => check.base_counts = Some(value()?.into()),
            "--accepted-in" => check.accepted_in = Some(value()?.into()),
            "--cargo-profile" => check.profile = value()?.clone(),
            "--fail-on" => {
                check.fail_on = match value()?.as_str() {
                    "increase" => FailOn::Increase,
                    "never" => FailOn::Never,
                    other => {
                        return Err(error(format!(
                            "--fail-on takes `increase` or `never`, not `{other}`"
                        )));
                    }
                };
            }
            unknown => return Err(error(format!("unknown option {unknown}"))),
        }
    }
    if list {
        return Ok(Action::ListPackages);
    }
    match (counts, update == Update::default()) {
        (Some(counts), false) => Ok(Action::Update { counts, update }),
        (None, true) => Ok(Action::Check(check)),
        (Some(_), true) => Err(error("--counts needs --record or --ratchet")),
        (None, false) => Err(error(
            "--record and --ratchet apply CI's measurements: pass its artifact with \
             --counts <counts.json>",
        )),
    }
}

/// Accepts only counts from CI's own build: local Cargo settings can change the measured code.
fn require_recordable(measured: &Counts) -> Result<(), DevtoolError> {
    if !measured.ci {
        return Err(error(
            "budgets are recorded from CI's counts, not a local run's",
        ));
    }
    if measured.profile != PERF_PROFILE {
        return Err(error(format!(
            "budgets are recorded with the `{PERF_PROFILE}` profile, not `{}`",
            measured.profile
        )));
    }
    Ok(())
}

/// Measures every budget test, writes the counts and profiles, and applies the policy.
fn check(root: &Path, committed: &Budgets, options: &CheckOptions) -> Result<(), DevtoolError> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return Err(error(
            "budgets are measured on x86-64 Linux; run this through offload or CI",
        ));
    }
    let metadata = output(
        Command::new("cargo")
            .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
            .current_dir(root),
        "cargo metadata",
    )?;
    require_budget_files(&metadata, committed)?;
    let scratch = tempfile::tempdir().map_err(|source| io_error("create scratch", source))?;
    let out = options.out.as_deref().unwrap_or(scratch.path());
    fs::create_dir_all(out).map_err(|source| io_error("create output directory", source))?;
    // Callgrind runs from each test's package directory, so its profile paths must be absolute.
    let out = out
        .canonicalize()
        .map_err(|source| io_error("resolve output directory", source))?;
    let tests = discover(root, &options.profile, committed)?;
    let mut measured = Counts {
        toolchain: toolchain(root)?,
        profile: options.profile.clone(),
        ci: std::env::var_os("GITHUB_ACTIONS").is_some_and(|value| value == "true"),
        tests: BTreeMap::new(),
    };
    for (index, test) in tests.iter().enumerate() {
        println!("measuring {} ({}/{})", test.id, index + 1, tests.len());
        let profile = out.join(format!("{}.callgrind", file_stem(&test.id)));
        measured
            .tests
            .insert(test.id.clone(), measure(test, &profile)?);
    }
    budget_files::write_json(&out.join("counts.json"), &measured)?;

    let mut notes = Vec::new();
    let base = match &options.base_counts {
        Some(path) => comparable_base(budget_files::read_json(path)?, &measured, &mut notes),
        None => None,
    };
    let description = match &options.accepted_in {
        Some(path) => {
            fs::read_to_string(path).map_err(|source| io_error("read --accepted-in", source))?
        }
        None => String::new(),
    };
    let accepted = policy::accepted_reason(&description);
    if let Some(reason) = accepted {
        notes.push(format!(
            "Increases over the merge base are accepted: {reason}"
        ));
    }
    let rows = policy::compare(committed, &measured, base.as_ref(), accepted.is_some());
    let report = policy::report(&rows, &notes);
    println!("{report}");
    if let Some(summary) = std::env::var_os("GITHUB_STEP_SUMMARY") {
        let mut text = fs::read_to_string(&summary).unwrap_or_default();
        text.push_str(&report);
        fs::write(&summary, text).map_err(|source| io_error("write step summary", source))?;
    }
    match options.fail_on {
        FailOn::Increase => policy::enforce(&rows),
        FailOn::Never => Ok(()),
    }
}

/// Returns `base` when it was measured like `measured`, or notes why it is ignored.
fn comparable_base(base: Counts, measured: &Counts, notes: &mut Vec<String>) -> Option<Counts> {
    if (&base.toolchain, &base.profile) == (&measured.toolchain, &measured.profile) {
        return Some(base);
    }
    notes.push(format!(
        "Ignored the merge base's counts: they used `{}` and profile `{}`, this run `{}` and `{}`.",
        base.toolchain, base.profile, measured.toolchain, measured.profile
    ));
    None
}

/// Requires a budget file for exactly the crates that depend on `test-instructions` for their
/// tests. Discovery builds only budgeted crates, so it cannot see a budget test anywhere else.
fn require_budget_files(metadata: &str, committed: &Budgets) -> Result<(), DevtoolError> {
    let metadata: serde_json::Value = serde_json::from_str(metadata)?;
    let packages = metadata["packages"]
        .as_array()
        .ok_or_else(|| error("cargo metadata has no packages"))?;
    let users: BTreeSet<&str> = packages
        .iter()
        .filter(|package| {
            package["dependencies"].as_array().is_some_and(|all| {
                all.iter().any(|dependency| {
                    dependency["name"] == "test-instructions" && dependency["kind"] == "dev"
                })
            })
        })
        .filter_map(|package| package["name"].as_str())
        .collect();
    let budgeted: BTreeSet<&str> = committed.keys().map(String::as_str).collect();
    if let Some(package) = users.difference(&budgeted).next() {
        return Err(error(format!(
            "{package} depends on test-instructions but has no {BUDGET_DIR}/{package}.json"
        )));
    }
    if let Some(package) = budgeted.difference(&users).next() {
        return Err(error(format!(
            "{BUDGET_DIR}/{package}.json has no crate with a test-instructions dev-dependency"
        )));
    }
    Ok(())
}

/// Gives this command's failures their own searchable prefix.
fn error(message: impl std::fmt::Display) -> DevtoolError {
    DevtoolError::Usage(format!("instruction-budgets: {message}"))
}

/// Wraps an I/O failure with the step that hit it.
fn io_error(step: impl Into<String>, source: std::io::Error) -> DevtoolError {
    DevtoolError::Spawn {
        command: step.into(),
        source,
    }
}

/// Runs `command` and returns its stdout, failing with its stderr.
fn output(command: &mut Command, label: &str) -> Result<String, DevtoolError> {
    let result = command.output().map_err(|source| io_error(label, source))?;
    if !result.status.success() {
        return Err(DevtoolError::Command {
            command: label.into(),
            status: result.status.to_string(),
            stderr: String::from_utf8_lossy(&result.stderr).into(),
        });
    }
    String::from_utf8(result.stdout).map_err(|_| DevtoolError::NonUtf8 {
        command: label.into(),
    })
}

/// The directory of the workspace manifest Cargo resolves from the current directory.
fn workspace_root() -> Result<PathBuf, DevtoolError> {
    let path = output(
        Command::new("cargo").args(["locate-project", "--workspace", "--message-format", "plain"]),
        "cargo locate-project",
    )?;
    Path::new(path.trim())
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| error("workspace manifest has no directory"))
}

/// `rustc -V` of the toolchain the workspace pins.
fn toolchain(root: &Path) -> Result<String, DevtoolError> {
    Ok(output(
        Command::new("rustc").arg("-V").current_dir(root),
        "rustc -V",
    )?
    .trim()
    .to_owned())
}

/// `-p <package>` for every budgeted package, in a stable order.
fn package_args(budgets: &Budgets) -> Vec<&str> {
    budgets
        .keys()
        .flat_map(|package| ["-p", package.as_str()])
        .collect()
}

/// Lists the budgeted crates' budget tests through nextest, building only those crates.
fn discover(
    root: &Path,
    profile: &str,
    budgets: &Budgets,
) -> Result<Vec<BudgetTest>, DevtoolError> {
    let filter = format!("test(/(^|::){}/)", test_instructions::TEST_PREFIX);
    let mut command = Command::new("cargo");
    command
        .args(["nextest", "list", "--locked", "--cargo-profile", profile])
        .args(package_args(budgets))
        .args(["--message-format", "json", "-E", &filter])
        .current_dir(root)
        // Shows Cargo's progress through the build.
        .stderr(Stdio::inherit());
    let Some(messages_path) = std::env::var_os("CINNABAR_PERF_CARGO_MESSAGES") else {
        return parse_listing(&output(&mut command, "cargo nextest list")?);
    };
    command.args(["--cargo-message-format", "json-render-diagnostics"]);
    let stdout = output(&mut command, "cargo nextest list")?;
    let (cargo_messages, listing) = split_listing(&stdout);
    let tests = parse_listing(listing)?;
    if let Some(messages) = cargo_messages
        && let Err(error) = save_cargo_messages(Path::new(&messages_path), messages)
    {
        eprintln!("warning: could not save performance cache Cargo messages: {error}");
    }
    Ok(tests)
}

/// Nextest forwards Cargo's JSON lines before its compact listing. Only save a completed stream.
fn split_listing(stdout: &str) -> (Option<&str>, &str) {
    let Some((messages, listing)) = stdout.trim_end().rsplit_once('\n') else {
        return (None, stdout);
    };
    let finished = messages
        .lines()
        .last()
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .is_some_and(|event| event["reason"] == "build-finished" && event["success"] == true);
    (finished.then_some(messages), listing)
}

/// Publish the completed stream atomically so the cache cannot read a partial file.
fn save_cargo_messages(path: &Path, messages: &str) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(file, "{messages}")?;
    file.persist(path)?;
    Ok(())
}

/// Selects the tests nextest's JSON listing marks as matching its filter.
fn parse_listing(listing: &str) -> Result<Vec<BudgetTest>, DevtoolError> {
    let listing: serde_json::Value = serde_json::from_str(listing)?;
    let suites = listing["rust-suites"]
        .as_object()
        .ok_or_else(|| error("nextest listing has no rust-suites"))?;
    let mut tests = Vec::new();
    for (binary_id, suite) in suites {
        let Some(cases) = suite["testcases"].as_object() else {
            continue;
        };
        for (name, case) in cases {
            if case["filter-match"]["status"] != "matches" {
                continue;
            }
            let field = |key: &str| {
                suite[key]
                    .as_str()
                    .map(PathBuf::from)
                    .ok_or_else(|| error(format!("suite {binary_id} has no {key}")))
            };
            tests.push(BudgetTest {
                id: format!("{binary_id} {name}"),
                name: name.clone(),
                binary: field("binary-path")?,
                cwd: field("cwd")?,
            });
        }
    }
    tests.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(tests)
}

/// Runs one test under Callgrind and returns what its counted region retired and its counters.
fn measure(test: &BudgetTest, profile: &Path) -> Result<Measurement, DevtoolError> {
    let log_path = profile.with_extension("log");
    let log =
        fs::File::create(&log_path).map_err(|source| io_error("create Callgrind log", source))?;
    let stderr = log
        .try_clone()
        .map_err(|source| io_error("share Callgrind log", source))?;
    let mut child = Command::new("valgrind")
        .arg("--tool=callgrind")
        .arg("--collect-atstart=no")
        .arg(format!(
            "--toggle-collect={}",
            test_instructions::REGION_SYMBOL
        ))
        .arg(format!("--callgrind-out-file={}", profile.display()))
        .arg(&test.binary)
        // Without `--nocapture` the harness hides a passing test's counters.
        .args(["--exact", &test.name, "--test-threads=1", "--nocapture"])
        .current_dir(&test.cwd)
        .env("CARGO_MANIFEST_DIR", &test.cwd)
        .env("GLIBC_TUNABLES", GLIBC_TUNABLES)
        .stdout(log)
        .stderr(stderr)
        .spawn()
        .map_err(|source| io_error("valgrind (install Valgrind to measure budgets)", source))?;
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|source| io_error("wait for valgrind", source))?
        {
            break status;
        }
        if started.elapsed() > CALLGRIND_DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            let log = read_log(&log_path)?;
            let tail = &log[log.floor_char_boundary(log.len().saturating_sub(4096))..];
            return Err(error(format!(
                "{} ran past {} s under Callgrind; its output ended:\n{tail}",
                test.id,
                CALLGRIND_DEADLINE.as_secs(),
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let log = read_log(&log_path)?;
    if !status.success() {
        return Err(DevtoolError::Command {
            command: format!("valgrind {}", test.id),
            status: status.to_string(),
            stderr: log,
        });
    }
    let text =
        fs::read_to_string(profile).map_err(|source| io_error("read Callgrind output", source))?;
    let instructions = callgrind_total(&text)
        .filter(|total| *total > 0)
        .ok_or_else(|| {
            error(format!(
                "{} never entered test_instructions::count; did it run?",
                test.id
            ))
        })?;
    Ok(Measurement {
        instructions,
        counters: work_counters(&log)?,
    })
}

/// Reads a test's log, which may hold bytes that are not UTF-8.
fn read_log(path: &Path) -> Result<String, DevtoolError> {
    let bytes = fs::read(path).map_err(|source| io_error("read Callgrind log", source))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads the counters a test passed to `test_instructions::record`. The harness may have written
/// the test's name earlier on the same line.
fn work_counters(log: &str) -> Result<BTreeMap<String, u64>, DevtoolError> {
    let mut counters = BTreeMap::new();
    for line in log.lines() {
        let Some((_, counter)) = line.split_once(test_instructions::COUNTER_MARKER) else {
            continue;
        };
        let (name, value) = counter
            .split_once('=')
            .and_then(|(name, value)| Some((name, value.trim().parse::<u64>().ok()?)))
            .ok_or_else(|| error(format!("malformed work counter `{counter}`")))?;
        if counters.insert(name.to_owned(), value).is_some() {
            return Err(error(format!("work counter `{name}` was recorded twice")));
        }
    }
    Ok(counters)
}

/// Reads the collected instruction total from a Callgrind profile.
fn callgrind_total(profile: &str) -> Option<u64> {
    profile.lines().find_map(|line| {
        line.strip_prefix("totals:")
            .or_else(|| line.strip_prefix("summary:"))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// Turns a test id into a portable file name.
fn file_stem(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '.'
            }
        })
        .collect()
}

/// Signed change from `from` to `to` in percent; any count over zero is infinite.
fn percent_change(from: u64, to: u64) -> f64 {
    if from == 0 {
        return if to == 0 { 0.0 } else { f64::INFINITY };
    }
    (to as f64 - from as f64) / from as f64 * 100.0
}

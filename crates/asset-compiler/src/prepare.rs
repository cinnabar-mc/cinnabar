//! Builds every stale carrier in the carrier table in one process, running independent recipes in
//! parallel and each recipe only after the carriers it reads.

use std::{
    collections::HashMap,
    error::Error,
    fs,
    panic::{self, AssertUnwindSafe},
    path::PathBuf,
    sync::{Condvar, Mutex},
    thread,
    time::Instant,
};

use assets::{
    carriers::{
        self, Carrier, Input, Recipe, Sources, VANILLA_MANIFEST,
        preparation::{Event, Selection},
    },
    java_font,
};
use pack_font_compiler::JavaFont;

use crate::command::{self, cli::Command, vanilla_pack_command};

pub(crate) mod plan;
use plan::{Context, Entry, Plan, Stamp, plan, plan_with_cache, read_stamp, write_stamp};

/// Digest of the compiler's own sources, from the build script.
const COMPILER: &str = env!("ASSETC_SOURCE_SHA256");

/// One run's inputs, output directory and limits.
pub struct Options {
    pub sources: Sources,
    /// Holds the unpacked sample pack and the Java font cache.
    pub workspace: PathBuf,
    pub out: PathBuf,
    /// Carriers to build, plus the carriers they read; empty builds every carrier.
    pub only: Vec<String>,
    /// The user accepted the Minecraft EULA, so missing inputs may be downloaded.
    pub accept_eula: bool,
    pub clouds_override: Option<PathBuf>,
    /// Most carriers built at once; `None` means one per core.
    pub jobs: Option<usize>,
}

impl Options {
    fn context(&self) -> Result<Context, Box<dyn Error>> {
        Context::new(
            self.sources.clone(),
            self.workspace.clone(),
            self.out.clone(),
            self.clouds_override.clone(),
        )
    }
}

/// Watches a run. Carriers build on several threads, which all report here.
pub trait Monitor: Sync {
    fn event(&self, _event: &Event) {}
    /// One line about finished work.
    fn note(&self, _line: &str) {}
    /// One line about a problem the run continues past.
    fn warn(&self, _line: &str) {}
    /// Checked before each carrier starts; carriers already building finish first.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Ignores every report and never cancels.
impl Monitor for () {}

/// The carriers in the output directory that are stale; builds and downloads nothing.
pub fn check(options: &Options) -> Result<Selection, Box<dyn Error>> {
    let context = options.context()?;
    let plan = plan(&context, COMPILER, &options.only, &read_stamp(&context.out))?;
    Ok(Selection {
        stale: plan.stale_names(),
        needs_pack: plan.needs_pack(),
        needs_java_font: plan.needs_java_font(),
    })
}

/// Rebuilds the stale carriers and returns a summary. A cancelled run succeeds with the carriers
/// it finished, so the caller decides what its cancellation means.
pub fn prepare(options: &Options, monitor: &dyn Monitor) -> Result<String, Box<dyn Error>> {
    prepare_with(options, monitor, vanilla_pack_command::acquire_java_font)
}

/// Only an explicitly consented build may turn a cache miss into a download.
fn prepare_with(
    options: &Options,
    monitor: &dyn Monitor,
    fetch: impl Fn(&java_font::Source) -> Result<java_font::Files, Box<dyn Error>>,
) -> Result<String, Box<dyn Error>> {
    let context = options.context()?;
    let mut stamp = read_stamp(&context.out);
    let plan = if options.accept_eula {
        plan_with_cache(&context, COMPILER, &options.only, &stamp, || {
            let source = java_font::Source::read(&context.sources, &context.workspace)?;
            match source.cached() {
                Ok(files) => Ok(files),
                Err(_) => fetch(&source),
            }
        })?
    } else {
        plan(&context, COMPILER, &options.only, &stamp)?
    };
    if let Some(Err(error)) = &plan.java_font {
        monitor.warn(&format!(
            "Java font unavailable, keeping the Cinnangles Sans outline: {error}"
        ));
    }
    let started = Instant::now();
    let summary = || {
        format!(
            "prepare: {} rebuilt, {} current in {:.2?}",
            plan.stale.len(),
            plan.selected.len() - plan.stale.len(),
            started.elapsed()
        )
    };
    monitor.event(&Event::Plan {
        stale: plan.stale_names(),
    });
    let refreshed = stamp.inputs != plan.inputs;
    stamp.inputs.clone_from(&plan.inputs);
    if plan.stale.is_empty() {
        if refreshed && context.out.is_dir() {
            write_stamp(&context.out, &stamp)?;
        }
        return Ok(summary());
    }
    if plan.needs_pack() && !context.pack.is_unpacked() {
        if !options.accept_eula {
            return Err(format!(
                "the pinned sample pack is missing at {}; fetch it with `make vanilla-assets`",
                context.pack.cache.display()
            )
            .into());
        }
        let manifest = context.sources.resolve(VANILLA_MANIFEST);
        monitor.note(&vanilla_pack_command::acquire(
            &manifest,
            &context.workspace,
            true,
            monitor,
        )?);
    }
    fs::create_dir_all(&context.out)?;
    for carrier in &plan.stale {
        stamp.carriers.remove(carrier.name);
        clear_outputs(carrier, &context);
    }
    write_stamp(&context.out, &stamp)?;
    execute(&context, &plan, stamp, monitor, options.jobs)?;
    Ok(summary())
}

/// Removes a carrier's earlier outputs so a failed optional rebuild leaves nothing stale behind.
fn clear_outputs(carrier: &Carrier, context: &Context) {
    for path in carrier.outputs(&context.out) {
        let _ = if path.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
}

struct Queue {
    /// Indices into the stale list, in table order.
    pending: Vec<usize>,
    /// Finished carriers and whether they succeeded.
    finished: HashMap<&'static str, bool>,
    /// The first required failure; nothing new starts once it is set.
    abort: Option<String>,
}

/// Builds the stale carriers on `workers` threads (one per core when unset), recording each
/// outcome in the stamp as it lands.
fn execute(
    context: &Context,
    plan: &Plan,
    stamp: Stamp,
    monitor: &dyn Monitor,
    workers: Option<usize>,
) -> Result<(), String> {
    let jobs = &plan.stale;
    let queue = Mutex::new(Queue {
        pending: (0..jobs.len()).collect(),
        finished: HashMap::new(),
        abort: None,
    });
    let changed = Condvar::new();
    let stamp = Mutex::new(stamp);
    let workers = workers
        .unwrap_or_else(|| thread::available_parallelism().map_or(4, usize::from))
        .min(jobs.len());
    thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some((index, blocked)) = next_job(&queue, &changed, jobs, monitor) {
                    let carrier = jobs[index];
                    monitor.event(&Event::Start {
                        name: carrier.name.into(),
                        label: carrier.label.into(),
                    });
                    let started = Instant::now();
                    let java = carrier.inputs.contains(&Input::JavaFont);
                    let mut overlay = plan
                        .java_font
                        .as_ref()
                        .and_then(|font| font.as_ref().ok())
                        .filter(|_| java);
                    let mut result = match blocked {
                        Some(dependency) => Err(format!("needs {dependency}, which failed")),
                        None => build(carrier, context, overlay, monitor),
                    };
                    if overlay.is_some()
                        && let Err(error) = &result
                    {
                        monitor.warn(&format!(
                            "Java overlay failed, rebuilding Cinnangles Sans: {error}"
                        ));
                        overlay = None;
                        result = build(carrier, context, None, monitor);
                    }
                    let recorded = record(
                        context,
                        &stamp,
                        plan,
                        carrier,
                        &result,
                        java && overlay.is_none(),
                    );
                    monitor.event(&finished(carrier, &result, started));
                    let mut queue = queue.lock().unwrap();
                    queue.finished.insert(carrier.name, result.is_ok());
                    let failure = result.err().filter(|_| carrier.required).or(recorded.err());
                    if let Some(error) = failure {
                        queue
                            .abort
                            .get_or_insert_with(|| format!("{}: {error}", carrier.label));
                    }
                    changed.notify_all();
                }
            });
        }
    });
    queue.into_inner().unwrap().abort.map_or(Ok(()), Err)
}

/// Blocks until a job is ready, or returns `None` once nothing is left to start.
fn next_job(
    queue: &Mutex<Queue>,
    changed: &Condvar,
    jobs: &[&'static Carrier],
    monitor: &dyn Monitor,
) -> Option<(usize, Option<&'static str>)> {
    let mut queue = queue.lock().unwrap();
    loop {
        if queue.abort.is_some() || monitor.cancelled() {
            queue.pending.clear();
        }
        if queue.pending.is_empty() {
            return None;
        }
        if let Some(job) = take_ready(&mut queue, jobs) {
            return Some(job);
        }
        queue = changed.wait(queue).unwrap();
    }
}

/// The first pending job whose planned dependencies have finished, and a dependency that failed.
fn take_ready(
    queue: &mut Queue,
    jobs: &[&'static Carrier],
) -> Option<(usize, Option<&'static str>)> {
    let planned = |name: &str| jobs.iter().any(|carrier| carrier.name == name);
    let position = queue.pending.iter().position(|&index| {
        jobs[index]
            .reads
            .iter()
            .all(|&read| !planned(read) || queue.finished.contains_key(read))
    })?;
    let index = queue.pending.remove(position);
    let blocked = jobs[index]
        .reads
        .iter()
        .copied()
        .find(|read| queue.finished.get(*read) == Some(&false));
    Some((index, blocked))
}

/// Stamps a success, or an optional failure so it is not retried until its inputs change.
fn record(
    context: &Context,
    stamp: &Mutex<Stamp>,
    plan: &Plan,
    carrier: &Carrier,
    result: &Result<(), String>,
    java_font_missing: bool,
) -> Result<(), String> {
    if result.is_err() {
        clear_outputs(carrier, context);
        if carrier.required {
            return Ok(());
        }
    }
    let mut stamp = stamp.lock().unwrap();
    stamp.carriers.insert(
        carrier.name.to_owned(),
        Entry {
            fingerprint: plan.fingerprints[carrier.name].clone(),
            failed: result.is_err(),
            java_font_missing: result.is_ok() && java_font_missing,
        },
    );
    write_stamp(&context.out, &stamp).map_err(|error| format!("write the stamp: {error}"))
}

/// The report for a carrier that finished building with `result`.
fn finished(carrier: &Carrier, result: &Result<(), String>, started: Instant) -> Event {
    match result {
        Ok(()) => Event::Done {
            name: carrier.name.into(),
            seconds: started.elapsed().as_secs_f64(),
        },
        Err(error) => Event::Failed {
            name: carrier.name.into(),
            label: carrier.label.into(),
            required: carrier.required,
            error: error.clone(),
        },
    }
}

fn build(
    carrier: &Carrier,
    context: &Context,
    overlay: Option<&JavaFont>,
    monitor: &dyn Monitor,
) -> Result<(), String> {
    let command = command(carrier, context).map_err(|error| error.to_string())?;
    let text = panic::catch_unwind(AssertUnwindSafe(|| {
        command::run_with_font(command, overlay, monitor).map_err(|error| error.to_string())
    }))
    .unwrap_or_else(|payload| {
        let message = payload
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        Err(format!("the compiler panicked: {message}"))
    })?;
    if !text.is_empty() {
        monitor.note(&text);
    }
    Ok(())
}

/// The single-carrier command a recipe runs, with every path taken from the carrier table.
fn command(carrier: &Carrier, context: &Context) -> Result<Command, Box<dyn Error>> {
    let pack = context.resource_pack();
    let out = context.out.join(carrier.output);
    let report = || {
        context
            .out
            .join(carrier.report.expect("recipe writes a report"))
    };
    let manifest = || context.manifest(carrier);
    let read = |name| context.out.join(carriers::by_name(name).unwrap().output);
    Ok(match carrier.recipe {
        Recipe::EntityFacts => {
            let [source] = <[PathBuf; 1]>::try_from(context.files(carrier))
                .map_err(|_| "entity facts require one pinned carrier")?;
            Command::EntityFacts { source, out }
        }
        Recipe::ItemFacts => Command::ItemFacts {
            root: context.sources.resolve(""),
            out,
        },
        Recipe::BlockPhysics => {
            let [registry, seed] = <[PathBuf; 2]>::try_from(context.files(carrier))
                .map_err(|_| "the physics recipe takes a registry and its seed")?;
            Command::BlockPhysics {
                registry,
                seed,
                out,
            }
        }
        Recipe::World => {
            let [registry, light_registry, biome_registry] =
                <[PathBuf; 3]>::try_from(context.files(carrier))
                    .map_err(|_| "the world recipe takes three registries")?;
            Command::Compile {
                pack,
                source_manifest: manifest(),
                registry,
                light_registry,
                biome_registry,
                out,
            }
        }
        Recipe::Atmosphere => Command::Atmosphere {
            pack,
            source_manifest: manifest(),
            clouds_override: context.clouds_override.clone(),
            out,
            report: report(),
        },
        Recipe::Entity => Command::EntityAssets {
            pack,
            behavior_pack: context.seat_behavior_pack(),
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Font => {
            let font = carrier.inputs.iter().find_map(|input| match input {
                Input::FontFile(manifest) => Some(*manifest),
                _ => None,
            });
            Command::FontAssets {
                pack: None,
                font: Some(context.font_file(font.ok_or("the font recipe names no font")?)?),
                source_manifest: manifest(),
                out,
                report: report(),
            }
        }
        Recipe::Hud => Command::HudAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Lang => Command::LangAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Languages => Command::LanguageAssets {
            pack,
            source_manifest: manifest(),
            out_dir: out,
        },
        Recipe::Icon => Command::IconAssets {
            pack,
            source_manifest: manifest(),
            block_assets: Some(read(carriers::WORLD.name)),
            out,
            report: report(),
        },
        Recipe::Audio => Command::AudioAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Actor => Command::ActorAssets {
            pack,
            behavior_pack: context.seat_behavior_pack(),
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::AudioBank => Command::AudioBank {
            pack,
            out,
            report: report(),
        },
        Recipe::Equipment => Command::EquipmentAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
            behavior_pack: context.behavior_pack(),
        },
        Recipe::Ui => Command::UiAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Particle => Command::ParticleAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::BlockEntity => Command::BlockEntityAssets {
            pack,
            source_manifest: manifest(),
            out,
            report: report(),
        },
        Recipe::Weather => Command::WeatherAssets { pack, out },
        Recipe::OreUiIcons => Command::OreuiIconsAssets {
            source_manifest: manifest(),
            out,
        },
        Recipe::StarterSkins => Command::StarterSkinAssets { pack, out },
    })
}

#[cfg(test)]
mod tests;

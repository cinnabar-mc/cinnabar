//! Runs an asset compiler linked into this process, for apps whose system lets them start no other.

use std::{
    error::Error,
    io::Write,
    num::NonZeroUsize,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    thread,
};

use anyhow::{Result, anyhow};
use assets::carriers::{
    self, Sources,
    preparation::{Event, Monitor, Options, Selection},
};
use diagnostics::session_log::SharedLog;

use super::{Cancelled, Compiler};

/// Two carriers at once peak below 0.5 GB, well inside what iOS grants an app.
const JOBS: Option<NonZeroUsize> = NonZeroUsize::new(2);

static LINKED: OnceLock<LinkedCompiler> = OnceLock::new();

type Check = fn(&Options) -> Result<Selection, Box<dyn Error>>;
type Prepare = fn(&Options, &dyn Monitor) -> Result<String, Box<dyn Error>>;

/// The entry points of a compiler inside this process.
#[derive(Clone, Copy)]
pub struct LinkedCompiler {
    /// Plans a run without building or downloading anything.
    pub check: Check,
    /// Rebuilds the stale carriers and returns a summary for the log.
    pub prepare: Prepare,
}

/// Makes setup call `compiler` for a kit that ships no executable. The app host sets it once,
/// before anything asks whether carriers are current.
pub fn link_compiler(compiler: LinkedCompiler) {
    let _ = LINKED.set(compiler);
}

/// The linked compiler, when `kit` has no executable of its own.
pub(super) fn instead_of(kit: &Path) -> Option<LinkedCompiler> {
    LINKED
        .get()
        .copied()
        .filter(|_| !carriers::kit_compiler(kit).is_file())
}

impl LinkedCompiler {
    /// The carriers in `out` that the kit's pins make stale.
    pub(super) fn check(self, compiler: &Compiler<'_>, out: &Path) -> Result<Selection> {
        (self.check)(&options(compiler, out, false)).map_err(|error| anyhow!("{error}"))
    }

    /// Rebuilds the stale carriers in `out`, handing each event to `progress` on the calling
    /// thread. Cancelling waits for the carriers already building.
    pub(super) fn prepare(
        self,
        compiler: &Compiler<'_>,
        out: &Path,
        fetch_font: bool,
        mut progress: impl FnMut(&Event),
    ) -> Result<()> {
        let options = options(compiler, out, fetch_font);
        let (sender, events) = channel();
        let observer = Observer {
            events: sender,
            log: compiler.log.clone(),
            cancel: compiler.cancel,
        };
        let result = thread::scope(|scope| {
            // The run owns the only sender, so the loop below ends with it.
            let run = scope.spawn(move || {
                (self.prepare)(&options, &observer)
                    .map(|summary| observer.note(&summary))
                    .map_err(|error| anyhow!("{error}"))
            });
            for event in events {
                progress(&event);
            }
            run.join()
                .unwrap_or_else(|_| Err(anyhow!("the asset compiler panicked")))
        });
        if compiler.cancel.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        result
    }
}

fn options(compiler: &Compiler<'_>, out: &Path, accept_eula: bool) -> Options {
    Options {
        sources: Sources::Kit(compiler.kit.clone()),
        workspace: compiler.workspace.clone(),
        music_pack: compiler.music_pack.clone(),
        out: out.to_owned(),
        only: Vec::new(),
        accept_eula,
        clouds_override: None,
        jobs: JOBS,
    }
}

/// Forwards what the compiler's worker threads report.
struct Observer<'a> {
    events: Sender<Event>,
    log: Option<SharedLog>,
    cancel: &'a AtomicBool,
}

impl Monitor for Observer<'_> {
    fn event(&self, event: &Event) {
        if let Event::Failed { label, error, .. } = event {
            self.warn(&format!("{label}: {error}"));
        }
        let _ = self.events.send(event.clone());
    }

    fn note(&self, line: &str) {
        if let Some(log) = &self.log {
            let _ = writeln!(log.clone(), "{line}");
        }
    }

    fn warn(&self, line: &str) {
        self.note(&format!("warning: {line}"));
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests;

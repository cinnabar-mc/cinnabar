//! Runs the asset compiler linked into this process, for systems whose apps cannot start another.

use std::{
    io::Write,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Sender, channel},
    },
    thread,
};

use anyhow::{Result, anyhow};
use asset_compiler::prepare::{self, Monitor, Options};
use assets::carriers::{
    self, Sources,
    preparation::{Event, Selection},
};
use diagnostics::session_log::SharedLog;

use super::{Cancelled, Compiler};

/// Two carriers at once peak below 0.5 GB, well inside what iOS grants an app.
const JOBS: usize = 2;

/// Whether `kit` ships no compiler of its own, as in an iOS app.
pub(super) fn needed(kit: &Path) -> bool {
    !carriers::kit_compiler(kit).is_file()
}

/// The carriers in `out` that the kit's pins make stale.
pub(super) fn check(compiler: &Compiler<'_>, out: &Path) -> Result<Selection> {
    prepare::check(&options(compiler, out, false)).map_err(|error| anyhow!("{error}"))
}

/// Rebuilds the stale carriers in `out`, handing each event to `progress` on the calling thread.
/// Cancelling waits for the carriers already building.
pub(super) fn prepare(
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
            prepare::prepare(&options, &observer)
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

fn options(compiler: &Compiler<'_>, out: &Path, accept_eula: bool) -> Options {
    Options {
        sources: Sources::Kit(compiler.kit.clone()),
        workspace: compiler.workspace.clone(),
        out: out.to_owned(),
        only: Vec::new(),
        accept_eula,
        clouds_override: None,
        jobs: Some(JOBS),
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

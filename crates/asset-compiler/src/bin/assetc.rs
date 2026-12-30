//! The command line for the carrier compilers.
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "assetc reports compiled outputs and prepare progress on stdout and prepare failures on stderr"
)]

use std::{error::Error, thread, time::Duration};

use asset_compiler::command::{
    self,
    cli::{Cli, Command},
};
use assets::carriers::preparation::{Event, Monitor};
use clap::Parser;

fn main() -> Result<(), Box<dyn Error>> {
    let command = Cli::parse().command;
    let (json, lifeline) = match &command {
        Command::Prepare { json, lifeline, .. } => (*json, *lifeline),
        _ => (false, false),
    };
    if lifeline {
        exit_when_stdin_closes();
    }
    let text = command::run(command, &Console { json })?;
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(())
}

/// Ends the process once stdin reaches EOF, which a parent's exit or crash also causes.
fn exit_when_stdin_closes() {
    thread::spawn(|| {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        std::process::exit(1);
    });
}

/// Progress for people, or JSON lines for first-run setup.
struct Console {
    json: bool,
}

impl Monitor for Console {
    fn event(&self, event: &Event) {
        if self.json {
            println!(
                "{}",
                serde_json::to_string(event).expect("events are serializable")
            );
            return;
        }
        match event {
            Event::Plan { stale } if !stale.is_empty() => {
                println!("prepare: rebuilding {}", stale.join(", "));
            }
            Event::Plan { .. } | Event::Start { .. } => {}
            Event::Done { name, seconds } => {
                println!(
                    "prepare: {name} built in {:.2?}",
                    Duration::from_secs_f64(*seconds)
                );
            }
            Event::Failed {
                name,
                required,
                error,
                ..
            } => eprintln!(
                "prepare: {name} failed{}: {error}",
                if *required {
                    ""
                } else {
                    " (optional, skipped)"
                }
            ),
            Event::Note { line } => println!("{line}"),
        }
    }

    fn note(&self, line: &str) {
        self.event(&Event::Note { line: line.into() });
    }

    fn warn(&self, line: &str) {
        eprintln!("warning: {line}");
    }
}

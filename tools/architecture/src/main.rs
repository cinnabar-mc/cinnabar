#![expect(
    clippy::print_stderr,
    reason = "the architecture check reports policy diagnostics and errors on stderr"
)]

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Check {
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        policy: PathBuf,
        /// Also reject structural debt added since the merge base of this revision and `HEAD`.
        #[arg(long)]
        base: Option<String>,
    },
}

fn main() {
    let Cli {
        command: Command::Check { root, policy, base },
    } = Cli::parse();
    match architecture::check_repository_since(&root, &policy, base.as_deref()) {
        Ok(diagnostics) if diagnostics.is_empty() => {}
        Ok(diagnostics) => {
            for diagnostic in diagnostics {
                eprintln!("{diagnostic}");
            }
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
}

//! File adapters for the offline parity checks.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use parity::{
    packets::{Report, Verdict, check_retail_stability, diff_packets},
    probes::Frame,
    scenario::ScenarioManifest,
};

#[derive(Parser)]
#[command(about = "Check recorded scenarios and parity evidence")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compare the client only after establishing a stable two-run baseline.
    DiffPackets {
        scenario: PathBuf,
        retail_a: PathBuf,
        retail_b: PathBuf,
        cinnabar: PathBuf,
    },
    /// Reject unexplained differences between two retail captures.
    CheckRetailStability {
        scenario: PathBuf,
        retail_a: PathBuf,
        retail_b: PathBuf,
    },
    /// Decode a PNG overlay and optionally compare an exported JSON array of DrawNodes.
    DecodeRects {
        scenario: PathBuf,
        image: PathBuf,
        #[arg(long)]
        nodes: Option<PathBuf>,
    },
    /// Check every pixel of each declared colour region.
    CheckProbes { scenario: PathBuf, image: PathBuf },
    /// Validate a witness against a repository and optionally hash a local fixture.
    VerifyWitness {
        witness: PathBuf,
        #[arg(long, default_value = ".")]
        root: PathBuf,
        #[arg(long)]
        fixture: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let mut out = io::stdout().lock();
    match Cli::parse().command {
        Command::CheckRetailStability {
            scenario,
            retail_a,
            retail_b,
        } => {
            report(
                &mut out,
                check_retail_stability(
                    &manifest(&scenario)?,
                    read(&retail_a)?.into(),
                    read(&retail_b)?.into(),
                ),
            )?;
        }
        Command::DiffPackets {
            scenario,
            retail_a,
            retail_b,
            cinnabar,
        } => {
            report(
                &mut out,
                diff_packets(
                    &manifest(&scenario)?,
                    read(&retail_a)?.into(),
                    read(&retail_b)?.into(),
                    read(&cinnabar)?.into(),
                ),
            )?;
        }
        Command::DecodeRects {
            scenario,
            image,
            nodes,
        } => {
            let scenario = manifest(&scenario)?;
            let rgba = load_image(&image, scenario.viewport)?;
            let frame = Frame::new(scenario.viewport, &rgba)?;
            let bounds = if let Some(path) = nodes {
                let nodes: Vec<_> = serde_json::from_slice(&read(&path)?)
                    .with_context(|| path.display().to_string())?;
                frame.compare_rects(&scenario.rects, &nodes)?
            } else {
                frame.decode_rects(&scenario.rects)?
            };
            writeln!(out, "{}", serde_json::to_string(&bounds)?)?;
        }
        Command::CheckProbes { scenario, image } => {
            let scenario = manifest(&scenario)?;
            let rgba = load_image(&image, scenario.viewport)?;
            let readings = Frame::new(scenario.viewport, &rgba)?.check_probes(&scenario.probes)?;
            writeln!(out, "{}", serde_json::to_string(&readings)?)?;
        }
        Command::VerifyWitness {
            witness,
            root,
            fixture,
        } => {
            let bytes = fixture.as_deref().map(read).transpose()?;
            let problems =
                architecture::completion_plan::verify_witness(&root, &witness, bytes.as_deref())?;
            ensure!(problems.is_empty(), "{}", problems.join("\n"));
            writeln!(out, "Valid witness {}", witness.display())?;
        }
    }
    Ok(())
}

/// Includes the failing path for every file input.
fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| path.display().to_string())
}

/// Rejects unrecognized rules even when running a different kind of comparison.
fn manifest(path: &Path) -> Result<ScenarioManifest> {
    let scenario: ScenarioManifest =
        toml::from_str(&fs::read_to_string(path).with_context(|| path.display().to_string())?)
            .with_context(|| path.display().to_string())?;
    scenario.validate()?;
    Ok(scenario)
}

/// Check the two dimensions separately before flattening the decoded pixels.
fn load_image(path: &Path, viewport: [u32; 2]) -> Result<Vec<u8>> {
    let image = image::load_from_memory_with_format(&read(path)?, image::ImageFormat::Png)
        .with_context(|| path.display().to_string())?;
    let actual = [image.width(), image.height()];
    ensure!(
        actual == viewport,
        "expected viewport {viewport:?}, observed {actual:?}"
    );
    ensure!(
        matches!(
            image.color(),
            image::ColorType::Rgba8
                | image::ColorType::Rgb8
                | image::ColorType::L8
                | image::ColorType::La8
        ),
        "expected 8-bit PNG samples"
    );
    Ok(image.into_rgba8().into_raw())
}

/// Differences and incomplete evidence both fail the command.
fn report(out: &mut impl Write, report: Report) -> Result<()> {
    ensure!(
        matches!(report.verdict, Verdict::Exact | Verdict::Mapped),
        "{:?}: {}",
        report.verdict,
        report.detail
    );
    writeln!(out, "{:?}: {}", report.verdict, report.detail)?;
    Ok(())
}

//! Renderer A/B matrices: one isolated run per backend, culling mode and DX12 shader compiler.

use super::{Plan, files, run};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// wgpu's own override variables.
const BACKEND_ENV: &str = "WGPU_BACKEND";
const DX12_COMPILER_ENV: &str = "WGPU_DX12_COMPILER";
/// Prefix of the GPU stages only GPU-culled terrain records.
const GPU_CULL_STAGES: &str = "gpu_cull_";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Backend {
    Dx12,
    Vulkan,
    Metal,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::Dx12 => "dx12",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
        }
    }

    /// Whether the client can open this API on `os`, named as in `std::env::consts::OS`.
    fn runs_on(self, os: &str) -> bool {
        match self {
            Self::Dx12 => os == "windows",
            Self::Vulkan => os == "windows" || os == "linux",
            Self::Metal => os == "macos",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Culling {
    Gpu,
    Cpu,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Dx12Compiler {
    Dxc,
    Fxc,
}

impl Dx12Compiler {
    fn name(self) -> &'static str {
        match self {
            Self::Dxc => "dxc",
            Self::Fxc => "fxc",
        }
    }
}

/// Axes to cross; the compiler axis applies only to DX12 cells.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Matrix {
    backends: Vec<Backend>,
    #[serde(default = "default_culling")]
    culling: Vec<Culling>,
    #[serde(default = "default_compilers")]
    dx12_compilers: Vec<Dx12Compiler>,
    #[serde(default = "default_repeats")]
    repeats: u32,
}

fn default_culling() -> Vec<Culling> {
    vec![Culling::Gpu]
}

fn default_compilers() -> Vec<Dx12Compiler> {
    vec![Dx12Compiler::Dxc]
}

fn default_repeats() -> u32 {
    1
}

impl Matrix {
    /// Expands the axes in plan order, rejecting empty, repeated or unsupported choices.
    pub(super) fn cells(&self, os: &str) -> Result<Vec<Renderer>, String> {
        if self.repeats == 0
            || self.backends.is_empty()
            || self.culling.is_empty()
            || self.dx12_compilers.is_empty()
        {
            return Err("matrix axes must be nonempty and repeats positive".into());
        }
        let mut cells = Vec::new();
        for &backend in &self.backends {
            if !backend.runs_on(os) {
                return Err(format!(
                    "matrix backend {} cannot run on {os}",
                    backend.name()
                ));
            }
            let compilers: Vec<_> = if backend == Backend::Dx12 {
                self.dx12_compilers.iter().copied().map(Some).collect()
            } else {
                vec![None]
            };
            for &culling in &self.culling {
                for &dx12_compiler in &compilers {
                    let cell = Renderer {
                        backend,
                        culling,
                        dx12_compiler,
                    };
                    if cells.contains(&cell) {
                        return Err(format!("matrix repeats cell {}", cell.name()));
                    }
                    cells.push(cell);
                }
            }
        }
        Ok(cells)
    }
}

/// Renderer overrides requested for one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Renderer {
    backend: Backend,
    culling: Culling,
    #[serde(skip_serializing_if = "Option::is_none")]
    dx12_compiler: Option<Dx12Compiler>,
}

impl Renderer {
    /// Names the cell's output directory.
    pub(super) fn name(&self) -> String {
        let culling = match self.culling {
            Culling::Gpu => "gpu-cull",
            Culling::Cpu => "cpu-cull",
        };
        let mut name = format!("{}-{culling}", self.backend.name());
        if let Some(compiler) = self.dx12_compiler {
            name.push('-');
            name.push_str(compiler.name());
        }
        name
    }

    /// Sets every axis explicitly so values inherited from the shell cannot change a cell.
    pub(super) fn env(&self) -> Vec<(String, String)> {
        let forced_cpu = match self.culling {
            Culling::Gpu => "0",
            Culling::Cpu => "1",
        };
        let mut env = vec![
            (BACKEND_ENV.into(), self.backend.name().into()),
            (render_api::CPU_CULLING_ENV.into(), forced_cpu.into()),
        ];
        if let Some(compiler) = self.dx12_compiler {
            env.push((DX12_COMPILER_ENV.into(), compiler.name().into()));
        }
        env
    }

    /// Rejects a client that opened another graphics API.
    pub(super) fn check_backend(&self, state: &Value) -> Result<(), String> {
        let used = state["gpu"]["backend"].as_str().unwrap_or("unknown");
        if used.eq_ignore_ascii_case(self.backend.name()) {
            Ok(())
        } else {
            Err(format!(
                "requested backend {} but the client used {used}",
                self.backend.name()
            ))
        }
    }

    /// Rejects DX12 runs whose client fell back to another shader compiler, as it does when
    /// DXC is missing or the driver cannot use its output.
    pub(super) fn check_compiler(&self, log: &str) -> Result<(), String> {
        let Some(requested) = self.dx12_compiler else {
            return Ok(());
        };
        let used = log
            .lines()
            .rev()
            .find_map(|line| line.split_once(render_api::DX12_COMPILER_LOG))
            .map_or("unknown", |(_, compiler)| compiler.trim());
        if used == requested.name() {
            Ok(())
        } else {
            Err(format!(
                "requested DX12 shader compiler {} but the client used {used}",
                requested.name()
            ))
        }
    }

    /// Returns whether GPU culling passes were timed, rejecting them in a CPU-culled cell. Their
    /// absence is not an error: adapters without timestamps never report them.
    pub(super) fn check_culling(&self, phases: &[Value]) -> Result<bool, String> {
        let timed = phases.iter().any(|phase| {
            phase["gpu_received_samples"]
                .as_object()
                .is_some_and(|stages| stages.keys().any(|name| name.starts_with(GPU_CULL_STAGES)))
        });
        if timed && self.culling == Culling::Cpu {
            return Err("requested CPU culling but the client ran GPU culling passes".into());
        }
        Ok(timed)
    }
}

/// Runs every cell once per repeat, so slow drift spreads across cells, and keeps failed cells
/// in the summary while the rest continue.
pub(super) fn run(plan: &Plan, matrix: &Matrix, output: &Path) -> Result<(), String> {
    let cells = matrix.cells(std::env::consts::OS)?;
    let mut runs = Vec::new();
    let mut failures = Vec::new();
    for repeat in 1..=matrix.repeats {
        for renderer in &cells {
            let name = format!("{}-r{repeat}", renderer.name());
            let directory = output.join(&name);
            std::fs::create_dir(&directory).map_err(|e| e.to_string())?;
            let result = run::attempt(&directory, || {
                run::run_once(plan, &directory, Some(*renderer))
            });
            let mut row = json!({"name": name, "renderer": renderer, "repeat": repeat});
            match result {
                Ok(()) => {
                    let report: Value = files::read(&directory.join("report.json"))?;
                    row["frames"] = report["frames"].clone();
                }
                Err(error) => {
                    row["error"] = json!(error);
                    failures.push(format!("{name}: {error}"));
                }
            }
            runs.push(row);
        }
    }
    files::write(
        &output.join("matrix.json"),
        &json!({"format": "cinnabar-benchmark-matrix", "version": 1, "runs": runs}),
    )?;
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!("matrix cells failed: {}", failures.join("; ")))
    }
}

//! naga GLSL parsing and validation, with errors mapped back to pack files.

use crate::diagnostics::{Diagnostic, Phase};
use crate::preprocess::LineMap;
use crate::programs::StageKind;
use naga::valid::ModuleInfo;
use std::collections::HashSet;

mod inputs;
mod order;
mod wire;

// wgpu's downlevel default selects when to compact wide interfaces, never an admission limit.
pub(crate) const PORTABLE_LOCATIONS: u32 = 15;

#[cfg(test)]
mod tests;

/// A validated stage module.
#[derive(serde::Serialize, Clone, Debug)]
pub struct CompiledStage {
    pub stage: StageKind,
    /// The translated GLSL 4.50 that naga parsed.
    pub glsl: String,
    pub module: naga::Module,
    /// Validation info for `module`, validated with every capability; the host checks the
    /// capabilities and limits its device actually has.
    #[serde(skip_serializing)]
    pub info: ModuleInfo,
}

/// Compilation diagnostics and the unresolved variable names reported by the GLSL parser.
#[derive(Debug)]
pub(crate) struct CompileFailure {
    pub diagnostics: Vec<Diagnostic>,
    pub unknown_variables: HashSet<String>,
}

impl From<Vec<Diagnostic>> for CompileFailure {
    /// Keeps failures outside name resolution ineligible for declaration repair.
    fn from(diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            diagnostics,
            unknown_variables: HashSet::new(),
        }
    }
}

/// naga's stage for a translatable stage kind.
pub(crate) fn naga_stage(stage: StageKind) -> Option<naga::ShaderStage> {
    match stage {
        StageKind::Vertex => Some(naga::ShaderStage::Vertex),
        StageKind::Fragment => Some(naga::ShaderStage::Fragment),
        StageKind::Compute => Some(naga::ShaderStage::Compute),
        _ => None,
    }
}

/// Maps lines of translated GLSL to pack locations.
pub(crate) struct OutputMap<'a> {
    pub glsl: &'a str,
    /// Include-expanded source line of every GLSL line (0 = generated).
    pub origins: &'a [u32],
    pub lines: &'a LineMap,
}

impl OutputMap<'_> {
    /// A diagnostic at 1-based GLSL line `line`: located in the pack when the line came
    /// from it, otherwise carrying the generated line as its snippet.
    pub fn diagnostic(&self, phase: Phase, message: String, line: Option<u32>) -> Diagnostic {
        let mut d = Diagnostic::new(phase, message);
        let Some(line) = line else {
            return d;
        };
        let origin = self.origins.get(line as usize - 1).copied().unwrap_or(0);
        d.location = self.lines.locate(origin);
        if d.location.is_none() {
            d.snippet = self.glsl.lines().nth(line as usize - 1).map(str::to_string);
        }
        d
    }
}

/// Parses translated GLSL with naga's GLSL frontend and validates the module.
pub(crate) fn compile(
    stage: StageKind,
    map: &OutputMap<'_>,
) -> Result<CompiledStage, CompileFailure> {
    let mut module = parse_module(stage, map)?;
    let info = inputs::validate(&mut module).map_err(|error| validation_failure(&error, map))?;
    Ok(CompiledStage {
        stage,
        glsl: map.glsl.to_string(),
        module,
        info,
    })
}

/// Finds resolved numeric reads before dead inputs and uncalled functions are removed.
pub(crate) fn numeric_reads(compiled: &CompiledStage) -> Result<HashSet<String>, CompileFailure> {
    let map = OutputMap {
        glsl: &compiled.glsl,
        origins: &[],
        lines: &LineMap::default(),
    };
    let module = parse_module(compiled.stage, &map)?;
    let info = inputs::module_info(&module).map_err(|error| validation_failure(&error, &map))?;
    let usage = info.get_entry_point(0);
    Ok(module
        .global_variables
        .iter()
        .filter(|(global, variable)| {
            matches!(
                &module.types[variable.ty].inner,
                naga::TypeInner::Scalar(_)
                    | naga::TypeInner::Vector { .. }
                    | naga::TypeInner::Matrix { .. }
            ) && (usage[*global].contains(naga::valid::GlobalUse::READ)
                || module.functions.iter().any(|(function, _)| {
                    info[function][*global].contains(naga::valid::GlobalUse::READ)
                }))
        })
        .filter_map(|(_, variable)| variable.name.clone())
        .collect())
}

/// Parses GLSL and orders function dependencies while retaining structured name failures.
fn parse_module(stage: StageKind, map: &OutputMap<'_>) -> Result<naga::Module, CompileFailure> {
    let Some(naga_stage) = naga_stage(stage) else {
        return Err(vec![Diagnostic::new(
            Phase::Parse,
            format!("{} shaders are not supported", stage.extension()),
        )]
        .into());
    };
    let mut frontend = naga::front::glsl::Frontend::default();
    let mut module = frontend
        .parse(&naga::front::glsl::Options::from(naga_stage), map.glsl)
        .map_err(|e| CompileFailure {
            unknown_variables: e
                .errors
                .iter()
                .filter_map(|error| match &error.kind {
                    naga::front::glsl::ErrorKind::UnknownVariable(name) => Some(name.clone()),
                    _ => None,
                })
                .collect(),
            diagnostics: e
                .errors
                .iter()
                .map(|err| {
                    let line = err
                        .meta
                        .is_defined()
                        .then(|| err.meta.location(map.glsl).line_number);
                    map.diagnostic(Phase::Parse, err.kind.to_string(), line)
                })
                .collect(),
        })?;
    order::functions(&mut module).map_err(|span| {
        let line = span
            .is_defined()
            .then(|| span.location(map.glsl).line_number);
        vec![map.diagnostic(
            Phase::Validate,
            "recursive function calls are not supported".to_string(),
            line,
        )]
    })?;
    Ok(module)
}

/// Maps a validator failure to the source coordinates used by this compilation.
fn validation_failure(
    error: &naga::WithSpan<naga::valid::ValidationError>,
    map: &OutputMap<'_>,
) -> CompileFailure {
    let line = error
        .spans()
        .find(|(span, _)| span.is_defined())
        .map(|(span, _)| span.location(map.glsl).line_number);
    vec![map.diagnostic(Phase::Validate, error_chain(error), line)].into()
}

/// `error: cause: cause …`.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

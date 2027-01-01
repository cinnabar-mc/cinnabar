//! One program through include expansion, preprocessing, transform, naga and reflection.

use crate::buffers::MAX_COLOR_BUFFERS;
use crate::compile::{CompiledStage, OutputMap, compile};
use crate::diagnostics::{Diagnostic, Phase};
use crate::options::{OptionKind, OptionValues, PackOption};
use crate::preprocess::{ConstDirective, LineMap, Preprocessed, expand, preprocess};
use crate::programs::{LINE_PROGRAM, ProgramKind, ProgramSource, StageKind};
use crate::properties::ProgramRule;
use crate::reflect::{StageNames, reflect};
use crate::reflection::ProgramReflection;
use crate::source::PackSource;
use crate::transform::{
    ProgramInterface, ResourceNames, StageDraft, assemble, merge_uniforms, transform,
};
use std::collections::{BTreeMap, HashMap, HashSet};

mod geometry;

/// The outcome for one stage file.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct StageTranslation {
    pub stage: StageKind,
    /// `shaders/`-relative path of the stage file.
    pub path: String,
    pub result: Result<CompiledStage, Vec<Diagnostic>>,
}

/// The outcome for one program. A failing program never affects the others.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug)]
pub struct ProgramTranslation {
    pub program: ProgramSource,
    /// The pack's `program.*.enabled` rule holds for the configured options (true without a rule).
    pub enabled: bool,
    /// For a disabled program translated in force mode: the option values and macros that
    /// made its rule hold, as (name, value).
    pub forced: Vec<(String, String)>,
    /// Per stage file, in pipeline order, without left out tessellation stages; empty for a
    /// disabled program that was not forced.
    pub stages: Vec<StageTranslation>,
    /// Program-level problems: missing stages, stages that disagree on the interface.
    pub diagnostics: Vec<Diagnostic>,
    /// The binding contract; present when every stage compiled and the stages agree.
    pub reflection: Option<ProgramReflection>,
    /// Compute expansion and vertex-reader contract when this program has a geometry stage.
    pub geometry: Option<crate::GeometryEmulation>,
    /// Buffer index per fragment output location, from the last active RENDERTARGETS or
    /// DRAWBUFFERS directive (fragment stage first, then vertex), else `[0]` as in Iris.
    pub draw_buffers: Vec<u32>,
    /// Active `const` directives of every stage, in stage order.
    pub consts: Vec<ConstDirective>,
    /// Bit per colour buffer an earlier full-screen pass of the program's stage flipped
    /// (Iris's `flippedAtLeastOnce`): its `texture.<stage>` binding no longer replaces the
    /// buffer, so the program samples `colortexN` and its legacy alias from the buffer.
    pub released_overrides: u32,
}

impl ProgramTranslation {
    /// Whether the program is ready to bind.
    pub fn is_ok(&self) -> bool {
        self.reflection.is_some()
    }

    /// Whether the vertex stage feeds the fragment stage in place of tessellation stages, which
    /// naga cannot compile. The surface they would displace then stays flat.
    pub fn untessellated(&self) -> bool {
        !self.stages.is_empty() && leaves_out_tessellation(&self.program)
    }

    /// Bit per colour buffer in [`Self::draw_buffers`]; none for a compute program.
    pub fn draw_buffer_mask(&self) -> u32 {
        if self.program.kind != ProgramKind::Render {
            return 0;
        }
        let buffers = self.draw_buffers.iter();
        buffers
            .filter(|&&b| b < MAX_COLOR_BUFFERS)
            .fold(0, |mask, b| mask | (1 << b))
    }

    /// Stage and program diagnostics together.
    pub fn all_diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.stages
            .iter()
            .filter_map(|s| s.result.as_ref().err())
            .flatten()
            .chain(&self.diagnostics)
    }
}

/// Whether `program` is translated without its tessellation stages. A geometry stage reads what
/// those write, so a program with one needs them.
fn leaves_out_tessellation(program: &ProgramSource) -> bool {
    let has = |wanted: fn(StageKind) -> bool| program.stages.iter().any(|(s, _)| wanted(*s));
    has(StageKind::tessellates) && !has(|stage| stage == StageKind::Geometry)
}

/// Inputs shared by every program of one translation.
pub(crate) struct Context<'a> {
    pub software_fused_dot: bool,
    pub cancelled: &'a (dyn Fn() -> bool + Sync),
    pub source: &'a PackSource,
    pub options: &'a [PackOption],
    pub values: &'a OptionValues,
    /// Standard macros plus extra (forced) macros.
    pub defines: &'a [(String, String)],
    /// Image name → GLSL format qualifier.
    pub image_formats: &'a HashMap<String, String>,
    /// Sampler classes overriding [`crate::SamplerClass::for_name`] for this program.
    pub sampler_classes: &'a crate::transform::SamplerClasses,
}

/// Most rule identifiers force mode considers; the search tries every subset of them.
const MAX_FORCED_NAMES: usize = 12;

/// The fewest option flips and macro definitions that make `rule` hold, as (name, value)
/// where boolean options get "true"/"false" and undefined macros get "".
pub(crate) fn forcing(
    rule: &ProgramRule,
    options: &[PackOption],
    defines: &BTreeMap<String, String>,
) -> Option<Vec<(String, String)>> {
    let flips: Vec<(String, String)> = rule
        .expr
        .identifiers()
        .into_iter()
        .filter_map(|name| {
            let option = options.iter().find(|o| o.name == name);
            match option.map(|o| &o.kind) {
                Some(OptionKind::Bool { .. }) => {
                    let on = defines.contains_key(name);
                    Some((
                        name.to_string(),
                        if on { "false" } else { "true" }.to_string(),
                    ))
                }
                Some(_) => None,
                None if !defines.contains_key(name) && name != "true" && name != "false" => {
                    Some((name.to_string(), String::new()))
                }
                None => None,
            }
        })
        .take(MAX_FORCED_NAMES)
        .collect();
    let mut subsets: Vec<u32> = (1..(1u32 << flips.len())).collect();
    subsets.sort_by_key(|m| m.count_ones());
    subsets.into_iter().find_map(|m| {
        let chosen: Vec<(String, String)> = flips
            .iter()
            .enumerate()
            .filter(|(i, _)| m & (1 << i) != 0)
            .map(|(_, f)| f.clone())
            .collect();
        let mut d = defines.clone();
        for (name, value) in &chosen {
            match value.as_str() {
                "false" => {
                    d.remove(name);
                }
                "true" => {
                    d.insert(name.clone(), String::new());
                }
                v => {
                    d.insert(name.clone(), v.to_string());
                }
            }
        }
        rule.is_enabled(&d).then_some(chosen)
    })
}

/// Translates `program`'s stage files. `enabled`/`forced` are recorded as given.
pub(crate) fn translate_program(
    cx: &Context<'_>,
    program: &ProgramSource,
    enabled: bool,
    forced: Vec<(String, String)>,
) -> ProgramTranslation {
    let mut out = ProgramTranslation {
        program: program.clone(),
        enabled,
        forced,
        stages: vec![],
        diagnostics: vec![],
        reflection: None,
        geometry: None,
        draw_buffers: vec![0],
        consts: vec![],
        released_overrides: 0,
    };
    let has = |s: StageKind| program.stages.iter().any(|(k, _)| *k == s);
    if program.kind == ProgramKind::Render {
        for (needed, what) in [
            (StageKind::Vertex, "vertex"),
            (StageKind::Fragment, "fragment"),
        ] {
            if !has(needed) {
                out.diagnostics.push(Diagnostic::new(
                    Phase::Link,
                    format!("program has no {what} stage"),
                ));
            }
        }
    }
    let untessellated = leaves_out_tessellation(program);
    let mut fragment_targets = None;
    let mut vertex_targets = None;
    let mut preprocessed = Vec::new();
    for (stage, path) in &program.stages {
        if (cx.cancelled)() {
            return out;
        }
        if untessellated && stage.tessellates() {
            continue;
        }
        let i = out.stages.len();
        out.stages.push(StageTranslation {
            stage: *stage,
            path: path.clone(),
            result: Err(vec![]),
        });
        if crate::compile::naga_stage(*stage).is_none() && *stage != StageKind::Geometry {
            out.stages[i].result = Err(vec![Diagnostic::new(
                Phase::Transform,
                format!("{} shaders are not supported", stage.extension()),
            )]);
            continue;
        }
        let pp =
            expand(cx.source, path, cx.options, cx.values).and_then(|e| preprocess(e, cx.defines));
        let pp = match pp {
            Ok(pp) => pp,
            Err(d) => {
                out.stages[i].result = Err(vec![d]);
                continue;
            }
        };
        match stage {
            StageKind::Fragment => fragment_targets = pp.render_targets.clone(),
            StageKind::Vertex => vertex_targets = pp.render_targets.clone(),
            _ => {}
        }
        out.consts.extend(pp.consts.iter().cloned());
        preprocessed.push((i, pp));
    }
    if let Some(targets) = fragment_targets.or(vertex_targets) {
        out.draw_buffers = targets;
    }
    if program
        .stages
        .iter()
        .any(|(stage, _)| *stage == StageKind::Geometry)
    {
        geometry::translate(cx, &preprocessed, &mut out);
        return out;
    }
    let mut attempted = HashSet::new();
    let drafts = loop {
        if (cx.cancelled)() {
            return out;
        }
        let (drafts, mut unknown) =
            compile_stages(cx, &preprocessed, program.group.draws_geometry(), &mut out);
        unknown.retain(|name| attempted.insert(name.clone()));
        if !out.diagnostics.is_empty()
            || unknown.is_empty()
            || out
                .stages
                .iter()
                .any(|s| !matches!(s.stage, StageKind::Vertex | StageKind::Fragment))
        {
            break drafts;
        }
        let Some(vertex) = preprocessed
            .iter()
            .position(|(i, _)| out.stages[*i].stage == StageKind::Vertex)
        else {
            break drafts;
        };
        let Some(fragment) = preprocessed
            .iter()
            .position(|(i, _)| out.stages[*i].stage == StageKind::Fragment)
        else {
            break drafts;
        };
        let Ok(compiled) = &out.stages[preprocessed[fragment].0].result else {
            break drafts;
        };
        let vertex_source = &preprocessed[vertex].1;
        let replacement = match crate::transform::vertex_outputs(
            vertex_source,
            &preprocessed[fragment].1,
            compiled,
            &unknown,
        ) {
            Ok(Some(tokens)) => tokens,
            Ok(None) => break drafts,
            Err(error) => {
                out.diagnostics.push(
                    Diagnostic::new(Phase::Transform, error.message)
                        .at(vertex_source.map.locate(error.line)),
                );
                break drafts;
            }
        };
        preprocessed[vertex].1.tokens = replacement;
    };
    if !out.diagnostics.is_empty() || out.stages.iter().any(|s| s.result.is_err()) {
        return out;
    }
    if let Some(vertex) = out.stages.iter().position(|s| s.stage == StageKind::Vertex)
        && let Some(fragment) = out
            .stages
            .iter()
            .position(|s| s.stage == StageKind::Fragment)
    {
        let [vertex, fragment] = out.stages.get_disjoint_mut([vertex, fragment]).unwrap();
        if let Err(message) = crate::reflect_link::link_varyings(
            vertex.result.as_mut().unwrap(),
            fragment.result.as_mut().unwrap(),
        ) {
            out.diagnostics.push(Diagnostic::new(Phase::Link, message));
            return out;
        }
    }
    let inputs: Vec<(&CompiledStage, StageNames<'_>)> = drafts
        .iter()
        .filter_map(|(i, draft, _)| {
            let compiled = out.stages[*i].result.as_ref().ok()?;
            Some((
                compiled,
                StageNames {
                    vertex_inputs: &draft.vertex_inputs,
                    frag_outputs: &draft.frag_outputs,
                    resources: &draft.resource_names,
                },
            ))
        })
        .collect();
    match reflect(program.kind, &inputs, &out.draw_buffers) {
        Ok(r) => out.reflection = Some(r),
        Err(message) => out.diagnostics.push(Diagnostic::new(Phase::Link, message)),
    }
    out
}

/// Compiles stage drafts with one shared interface and retains vertex name-resolution failures.
/// `geometry` programs have the block atlas rather than `colortex0` on texture unit 0.
fn compile_stages(
    cx: &Context<'_>,
    preprocessed: &[(usize, Preprocessed)],
    geometry: bool,
    out: &mut ProgramTranslation,
) -> (Vec<(usize, StageDraft, LineMap)>, HashSet<String>) {
    let mut iface = ProgramInterface::default();
    let mut drafts = Vec::new();
    for (i, pp) in preprocessed {
        if (cx.cancelled)() {
            return (drafts, HashSet::new());
        }
        let names = ResourceNames {
            software_fused_dot: cx.software_fused_dot,
            image_formats: cx.image_formats,
            sampler_classes: cx.sampler_classes,
            normalize_legacy: normalize_legacy(out.stages[*i].stage, pp),
            geometry,
            vertex_clip: true,
            bound_core_inputs: bound_core_inputs(&out.program.name, pp),
        };
        match transform(pp, out.stages[*i].stage, &mut iface, &names) {
            Ok(draft) => drafts.push((*i, draft, pp.map.clone())),
            Err(error) => {
                out.stages[*i].result = Err(vec![
                    Diagnostic::new(Phase::Transform, error.message).at(pp.map.locate(error.line)),
                ]);
            }
        }
    }
    if out.untessellated() && !iface.links_directly() {
        out.diagnostics.push(Diagnostic::new(
            Phase::Link,
            "tessellation shaders are not supported, and the vertex shader cannot replace them",
        ));
        return (drafts, HashSet::new());
    }
    let ubo = match merge_uniforms(drafts.iter().map(|(_, draft, _)| draft)) {
        Ok(ubo) => ubo,
        Err(message) => {
            out.diagnostics.push(Diagnostic::new(Phase::Link, message));
            return (drafts, HashSet::new());
        }
    };
    let locations = match iface.location_defines() {
        Ok(locations) => locations,
        Err(message) => {
            out.diagnostics.push(Diagnostic::new(Phase::Link, message));
            return (drafts, HashSet::new());
        }
    };
    let mut unknown = HashSet::new();
    for (i, draft, map) in &drafts {
        if (cx.cancelled)() {
            return (drafts, unknown);
        }
        let (glsl, origins) = assemble(draft, &ubo, &locations);
        let output = OutputMap {
            glsl: &glsl,
            origins: &origins,
            lines: map,
        };
        out.stages[*i].result = compile(out.stages[*i].stage, &output).map_err(|failure| {
            if out.stages[*i].stage == StageKind::Vertex {
                unknown.extend(failure.unknown_variables);
            }
            failure.diagnostics
        });
    }
    (drafts, unknown)
}

/// Applies compatibility sampler names only to legacy profiles and pack compute stages.
fn normalize_legacy(stage: StageKind, source: &Preprocessed) -> bool {
    stage == StageKind::Compute
        || source.profile.as_deref() != Some("core")
            && (source.version < 150 || source.profile.as_deref() == Some("compatibility"))
}

/// Whether declared core-profile vertex inputs (`vaPosition`, …) read vertex data. Iris's
/// core-profile transformer, which also compiles the line program whatever its version,
/// renames them to the inputs it binds; its compatibility-profile transformers leave them as
/// declared and bind nothing to them.
pub(crate) fn bound_core_inputs(program: &str, source: &Preprocessed) -> bool {
    program == LINE_PROGRAM || !normalize_legacy(StageKind::Vertex, source)
}

//! Compatibility-profile / GLSL 1.20 → Vulkan-flavoured GLSL 4.50 for naga's GLSL frontend.
//!
//! Works on the fully preprocessed token stream (no macros left), so a light parser over
//! top-level declarations is enough; function bodies are only rewritten at identifier level.
//! Assembles [`StageDraft`]s with one shared loose-uniform block and layout.

mod assemble;
mod body;
mod builtins;
mod constant_expr;
mod declare;
mod dot;
mod interface;
pub(crate) mod items;
mod legacy;
pub use legacy::ALPHA_TESTED_OUTPUT;
pub(crate) use legacy::{interface_identifier, original_identifier};
mod local_constants;
mod math;
mod missing;
mod narrow;
mod samplers;
mod shared;
mod specialize;
mod type_shadow;

use crate::preprocess::Preprocessed;
use crate::programs::StageKind;
use crate::reflection::{
    LEGACY_UNIFORMS, SHADOW_SAMPLER_BINDING, SHADOW_SAMPLER_NAME, TEXTURE_GROUP,
};
use crate::token::{Tok, lex};
pub(crate) use assemble::{UboMember, assemble, merge_uniforms};
use body::{BodyContext, SamplerUse, convert_returns, return_type, rewrite_body, rewrite_params};
pub(crate) use interface::ProgramInterface;
use items::{Item, func_params, parse_decl, split_items};
pub(crate) use missing::vertex_outputs;
pub(crate) use samplers::SamplerClasses;
use std::collections::{HashMap, HashSet};

/// A transform failure at a 1-based line of the include-expanded source (0 if unknown).
#[derive(Debug)]
pub(crate) struct TransformError {
    pub message: String,
    pub line: u32,
}

impl TransformError {
    /// Creates a transform error at the expanded source line.
    pub fn new(message: impl Into<String>, line: u32) -> TransformError {
        TransformError {
            message: message.into(),
            line,
        }
    }
}

/// Converts the vertex stage's OpenGL clip position to wgpu's: depth `[-w, w]` becomes
/// `[0, w]`, so window depth keeps GL's `(z + 1) / 2`, and Y flips, so rows are stored
/// bottom-up exactly as GL stores them. Texture coordinates, `gl_FragCoord` and
/// `texelFetch` then agree with the pack's GL assumptions; hosts flip Y when copying
/// images into or out of pack buffers, and triangle winding is mirrored.
const GL_CLIP_TO_WGPU: &str = "gl_Position = vec4(gl_Position.x, -gl_Position.y, (gl_Position.z + gl_Position.w) * 0.5, gl_Position.w);";

impl crate::compile::CompiledStage {
    /// Recognizes an unconditional legacy position with only the generated clip conversion.
    /// The host must supply the unit quad, identity model-view and unit orthographic projection.
    pub fn standard_quad_position(&self) -> bool {
        if self.stage != StageKind::Vertex {
            return false;
        }
        let compact = |text: &str| text.split_whitespace().collect::<String>();
        let vertex = compact(&self.glsl);
        let unpack = declare::position_unpack("iris_float_iris_Vertex", "vec4");
        let tail = compact(&format!(
            "void main() {{ iris_Vertex = {unpack}; iris_user_main(); {GL_CLIP_TO_WGPU} }}"
        ));
        let Some(body) = vertex.strip_suffix(&tail) else {
            return false;
        };
        let Some((before, after)) = body.split_once("gl_Position") else {
            return false;
        };
        (before.ends_with("voidiris_user_main(){") || before.ends_with("voidiris_user_main(void){"))
            && after.starts_with(&format!("={};", compact(legacy::FTRANSFORM)))
            && !after.contains("gl_Position")
            && !body.contains("gl_ClipDistance")
            && !body.contains("gl_CullDistance")
    }
}

/// One translated stage, waiting for the program's merged uniform block.
pub(crate) struct StageDraft {
    header: String,
    hoisted: Vec<Tok>,
    pub ubo: Vec<UboMember>,
    resources: Vec<Tok>,
    samplers: SamplerUse,
    builtin_io: String,
    io: Vec<Tok>,
    split_globals: Vec<Tok>,
    body: Vec<Tok>,
    /// Vertex inputs as (location, translated name).
    pub vertex_inputs: Vec<(u32, String)>,
    /// Fragment outputs as (location, translated name).
    pub frag_outputs: Vec<(u32, String)>,
    /// Pack-visible resource names as (group, binding, name).
    pub resource_names: Vec<(u32, u32, String)>,
}

/// Pack-level facts about resource names, from `shaders.properties`.
pub(crate) struct ResourceNames<'a> {
    /// Use integer arithmetic for the fused steps in runtime dot products.
    pub software_fused_dot: bool,
    /// Image name → GLSL format qualifier from `image.<name>`.
    pub image_formats: &'a HashMap<String, String>,
    pub sampler_classes: &'a SamplerClasses,
    /// This stage applies compatibility-profile sampler renames before raw directives.
    pub normalize_legacy: bool,
    /// The program draws world geometry, so texture unit 0 holds the atlas, not `colortex0`.
    pub geometry: bool,
    /// Convert a raster vertex to wgpu clip space; emulated vertex pre-passes retain GL coordinates.
    pub vertex_clip: bool,
    /// Declared core-profile vertex inputs (`vaPosition`, …) read vertex data, as Iris's
    /// core-profile transformer binds them. Its compatibility-profile transformers leave them
    /// unbound unless they have explicit locations.
    pub bound_core_inputs: bool,
}

/// Transforms one preprocessed stage.
pub(crate) fn transform(
    pp: &Preprocessed,
    stage: StageKind,
    iface: &mut ProgramInterface,
    names: &ResourceNames<'_>,
) -> Result<StageDraft, TransformError> {
    items::validate_delimiters(&pp.tokens)?;
    let unbound_core_inputs = stage == StageKind::Vertex && !names.bound_core_inputs;
    let lg = stage_tokens(
        &pp.tokens,
        stage,
        pp.version,
        names.normalize_legacy,
        names.software_fused_dot,
        unbound_core_inputs,
    )?;
    let mut items: Vec<Item> = vec![];
    let mut user_funcs: HashSet<String> = HashSet::new();
    for it in split_items(&lg.toks) {
        let is_default_precision = it.first().and_then(Tok::ident) == Some("precision");
        if is_default_precision || (it.len() == 1 && it[0].is(";")) {
            continue;
        }
        let first_brace = it.iter().position(|t| t.is("{"));
        let is_func = it.last().is_some_and(|t| t.is("}"))
            && first_brace.is_some_and(|b| b > 0 && it[b - 1].is(")"));
        let lp = it.iter().position(|t| t.is("("));
        let fname = lp
            .filter(|lp| *lp > 0)
            .and_then(|lp| it[lp - 1].ident())
            .map(str::to_string);
        if is_func && let Some(name) = fname {
            user_funcs.insert(name.clone());
            items.push(Item::Func { name, toks: it });
        } else if let Some(d) = parse_decl(&it) {
            items.push(Item::Decl(d, it));
        } else {
            if let Some(name) = fname {
                user_funcs.insert(name);
            }
            items.push(Item::Other(it));
        }
    }
    math::defer_negative_sqrt(&mut items, &user_funcs, &lg.toks);
    type_shadow::rename_struct_shadowing_locals(&mut items, &lg.toks);
    let items = shared::split_declarations(items);
    let items = specialize::specialize_opaque_params(items)?;
    let mut c = declare::collect(items, stage, iface, names)?;
    if stage == StageKind::Vertex && names.vertex_clip {
        c.after_main.push(GL_CLIP_TO_WGPU.to_string());
    }

    let mut ubo: Vec<UboMember> = LEGACY_UNIFORMS
        .iter()
        .filter(|(g, _, _)| lg.builtins.contains(*g))
        .map(|(_, m, decl)| UboMember::new(m, lex(decl)))
        .collect();
    ubo.append(&mut c.ubo);

    let builtin_io = builtins::declarations(stage, &lg, &mut c, iface)?;

    let mut used = SamplerUse::default();
    let mut out_body: Vec<Tok> = vec![];
    let wrapper =
        !c.after_main.is_empty() || !c.before_main.is_empty() || !c.global_inits.is_empty();
    for item in std::mem::take(&mut c.body) {
        match item {
            Item::Func { name, toks } => {
                let brace = toks.iter().position(|t| t.is("{")).unwrap_or(toks.len());
                let mut local = c.samplers.clone();
                let mut bools = c.bools.clone();
                if let Some((_, params)) = func_params(&toks) {
                    for param in params {
                        local.remove(&param.name);
                        bools.remove(&param.name);
                    }
                }
                let mut header = rewrite_params(&toks[..brace], &mut local);
                let return_ty = return_type(&header);
                if name == "main"
                    && wrapper
                    && let Some(lp) = header.iter().position(|t| t.is("("))
                    && lp > 0
                {
                    header[lp - 1] = crate::token::id("iris_user_main").at(header[lp - 1].line);
                }
                out_body.extend(header);
                let cx = BodyContext {
                    samplers: &local,
                    bools: &bools,
                    user_funcs: &user_funcs,
                };
                out_body.extend(convert_returns(
                    rewrite_body(&toks[brace..], &cx, &mut used),
                    &return_ty,
                ));
            }
            Item::Other(toks)
                if func_params(&toks).is_some()
                    && toks.last().is_some_and(|token| token.is(";")) =>
            {
                out_body.extend(rewrite_params(&toks, &mut HashMap::new()));
            }
            Item::Decl(_, toks) | Item::Other(toks) => {
                let cx = BodyContext {
                    samplers: &c.samplers,
                    bools: &c.bools,
                    user_funcs: &user_funcs,
                };
                out_body.extend(rewrite_body(&toks, &cx, &mut used));
            }
        }
    }
    if wrapper {
        let mut w = String::from("void main() {\n");
        for s in &c.before_main {
            w.push_str(s);
            w.push('\n');
        }
        out_body.extend(lex(&w));
        let cx = BodyContext {
            samplers: &c.samplers,
            bools: &c.bools,
            user_funcs: &user_funcs,
        };
        out_body.extend(rewrite_body(&c.global_inits, &cx, &mut used));
        let mut w = String::from("iris_user_main();\n");
        for s in &c.after_main {
            w.push_str(s);
            w.push('\n');
        }
        w.push('}');
        out_body.extend(lex(&w));
    }

    let mut header = String::from("#version 450\n");
    for e in &pp.extensions {
        // Everything else the packs enable is core in GLSL 4.50.
        if e.contains("GL_KHR_shader_subgroup") {
            header.push_str(&format!("#extension {e}\n"));
        }
    }
    let mut resource_names = c.resource_names;
    for class in &used.filtering {
        resource_names.push((
            TEXTURE_GROUP,
            class.binding(),
            class.glsl_name().to_string(),
        ));
    }
    if used.comparison {
        resource_names.push((
            TEXTURE_GROUP,
            SHADOW_SAMPLER_BINDING,
            SHADOW_SAMPLER_NAME.to_string(),
        ));
    }
    Ok(StageDraft {
        header,
        hoisted: c.hoisted,
        ubo,
        resources: c.resources,
        samplers: used,
        builtin_io,
        io: c.io,
        split_globals: c.split_globals,
        body: out_body,
        vertex_inputs: c.vertex_inputs,
        frag_outputs: c.frag_outputs,
        resource_names,
    })
}

/// Applies the type, expression and legacy-name rewrites shared by stage compilation and repair.
/// `unbound_core_inputs`: implicitly located core-profile inputs read GL's unbound default.
fn stage_tokens(
    tokens: &[Tok],
    stage: StageKind,
    version: u32,
    compatibility: bool,
    software_fused_dot: bool,
    unbound_core_inputs: bool,
) -> Result<legacy::Legacy, TransformError> {
    let wide = narrow::lower(tokens);
    let wide = wide.as_deref().unwrap_or(tokens);
    let fused = dot::order(wide, software_fused_dot);
    legacy::rewrite(
        fused.as_deref().unwrap_or(wide),
        stage,
        version,
        compatibility,
        unbound_core_inputs,
    )
}

#[cfg(test)]
mod tests;

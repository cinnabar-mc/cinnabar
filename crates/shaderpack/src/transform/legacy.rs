//! Token-level rewrites of compatibility-profile and GLSL 1.20 constructs.

use super::items::{
    binding_uses, func_params, matching, parse_decl, size_unsized_arrays, split_args, split_items,
    struct_body_end,
};
use super::local_constants::fold_array_sizes;
use super::{GL_CLIP_TO_WGPU, TransformError, declare};
use crate::compile::CompiledStage;
use crate::programs::StageKind;
use crate::token::{Tok, TokKind, id, int, lex, p};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

/// Legacy clip transform using the host's model-view and projection matrices.
const FTRANSFORM: &str = "(iris_ProjMat * (iris_ModelViewMat * iris_Vertex))";

impl CompiledStage {
    /// Recognizes an unconditional full-screen position followed by the generated clip conversion.
    /// The host supplies the unit quad, identity model-view and unit orthographic projection.
    pub fn standard_quad_position(&self) -> bool {
        if self.stage != StageKind::Vertex
            || self.glsl.contains("gl_ClipDistance")
            || self.glsl.contains("gl_CullDistance")
        {
            return false;
        }
        let Some((before, after)) = self.glsl.split_once("gl_Position") else {
            return false;
        };
        let Some((_, setup)) = before.rsplit_once("void iris_user_main(") else {
            return false;
        };
        let Some((params, setup)) = setup.split_once('{') else {
            return false;
        };
        let setup = setup.trim_end();
        if !matches!(params.trim(), ")" | "void)")
            || !(setup.is_empty() || setup.ends_with(';'))
            || setup.contains(['{', '}'])
            || setup
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| matches!(word, "if" | "for" | "while" | "do" | "switch" | "return"))
        {
            return false;
        }
        let compact = |text: &str| text.split_whitespace().collect::<String>();
        let unpack = declare::position_unpack("iris_float_iris_Vertex", "vec4");
        let tail = compact(&format!(
            "void main() {{ iris_Vertex = {unpack}; iris_user_main(); {GL_CLIP_TO_WGPU} }}"
        ));
        let after = compact(after);
        let Some(body) = after.strip_suffix(&tail) else {
            return false;
        };
        !body.contains("gl_Position")
            && (body.starts_with(&format!("={};", compact(FTRANSFORM)))
                || body.starts_with("=vec4(iris_Vertex.xy*2.0-1.0,0,1);")
                || body.starts_with("=vec4(iris_Vertex.xy*2.0-1.0,0.0,1.0);"))
            && self.uses_quad_inputs()
    }

    /// Rejects local shadows and writes to the unpacked vertex, including through helpers.
    fn uses_quad_inputs(&self) -> bool {
        let Some((main, function)) =
            self.module.functions.iter().find(|(_, f)| {
                f.name.as_deref() == Some("iris_user_main") && f.arguments.is_empty()
            })
        else {
            return false;
        };
        if function.local_variables.iter().any(|(_, var)| {
            matches!(
                var.name.as_deref(),
                Some("iris_Vertex" | "iris_ProjMat" | "iris_ModelViewMat")
            )
        }) {
            return false;
        }
        self.module.global_variables.iter().any(|(id, var)| {
            var.name.as_deref() == Some("iris_Vertex")
                && self.info[main][id] == naga::valid::GlobalUse::READ
        })
    }
}

/// Words the emitted `#version 450` reserves, each with the first GLSL version whose section
/// 3.6 "Keywords" lists it as a keyword or as reserved for future use. Older sources may use
/// them as identifiers. `precise` is the 4.00 qualifier of section 4.7, though the keyword list
/// first names it in 4.30. `input`, `output` and `volatile` are reserved from GLSL 1.10, so no
/// valid source names anything with them.
pub(super) const RESERVED_SINCE: &[(&str, u32)] = &[
    ("filter", 130),
    ("common", 130),
    ("partition", 130),
    ("active", 130),
    ("layout", 140),
    ("sample", 400),
    ("patch", 400),
    ("subroutine", 400),
    ("precise", 400),
    ("resource", 420),
    ("coherent", 420),
    ("restrict", 420),
    ("readonly", 420),
    ("writeonly", 420),
    ("buffer", 430),
    ("shared", 430),
];

/// Vulkan GLSL type keywords that are plain identifiers in OpenGL GLSL.
const RESERVED_VULKAN: &[&str] = &["sampler", "samplerShadow", "subpassInput"];

/// Private keyword escapes use double underscores, which GLSL reserves in source names.
const RESERVED_PREFIX: &str = "__shaderpack_reserved_";

/// Restores a keyword escaped in the translator's private namespace.
pub(crate) fn original_identifier(name: &str) -> &str {
    name.strip_prefix(RESERVED_PREFIX).unwrap_or(name)
}

/// A GLSL identifier that keeps a sampler named `texture` distinct from lookup calls.
const RENAMED_TEXTURE: &str = "_r_texture";

/// Returns the pack's sampler name before escaping keywords and `texture` for GLSL.
pub(super) fn sampler_name(name: &str) -> &str {
    if name == RENAMED_TEXTURE {
        "texture"
    } else {
        original_identifier(name)
    }
}

/// Uses the shared stage rewrites for a scalar or vector interface identifier.
pub(crate) fn interface_identifier(name: &str, version: u32) -> Result<String, TransformError> {
    let normalized = rewrite(
        &crate::token::lex(name),
        StageKind::Geometry,
        version,
        true,
        false,
    )?;
    match normalized.toks.as_slice() {
        [token] if token.ident().is_some() => Ok(token.ident().unwrap().to_owned()),
        _ => Err(TransformError::new(
            "unsupported geometry interface identifier",
            0,
        )),
    }
}

/// Result of the legacy pass.
pub(super) struct Legacy {
    pub toks: Vec<Tok>,
    /// Legacy built-ins the stage used (GLSL names such as `gl_ModelViewMatrix`).
    pub builtins: BTreeSet<String>,
    /// `gl_FragData[n]` / `gl_FragColor` indices written.
    pub frag_data: BTreeSet<u32>,
    /// The stage is in Iris's compatibility path, which alpha tests `gl_FragData[0]`.
    pub compatibility: bool,
    /// `gl_TexCoord[n]` indices used.
    pub tex_coords: BTreeSet<u32>,
}

/// The fragment output Iris's alpha test reads: `gl_FragData[0]` or `gl_FragColor` of a
/// compatibility-profile stage. Outputs a stage declares itself and every core-profile output
/// are never tested, so packs can store other data in their alpha.
pub const ALPHA_TESTED_OUTPUT: &str = "iris_FragData0";

/// The translated name of `gl_FragData[index]`.
pub(super) fn frag_data_output(index: u32, compatibility: bool) -> String {
    if compatibility {
        format!("iris_FragData{index}")
    } else {
        format!("iris_CoreFragData{index}")
    }
}

/// The modern name of a legacy texture lookup function.
fn texture_function(n: &str) -> Option<&'static str> {
    Some(match n {
        "texture1D" | "texture2D" | "texture3D" | "textureCube" | "texture2DRect"
        | "texture2DArray" | "texture" => "texture",
        "texture1DLod" | "texture2DLod" | "texture3DLod" | "textureCubeLod" | "texture2DLodEXT"
        | "texture2DArrayLod" => "textureLod",
        "texture2DGradARB" | "texture2DGrad" | "texture3DGradARB" | "texture2DGradEXT"
        | "texture3DGrad" => "textureGrad",
        "texture2DProj" | "texture3DProj" => "textureProj",
        "texture2DProjLod" => "textureProjLod",
        "texelFetch2D" | "texelFetch3D" | "texelFetch2DArray" => "texelFetch",
        "textureSize2D" | "textureSize3D" => "textureSize",
        _ => return None,
    })
}

/// Built-ins GLSL (4.60 section 7.1, and `GL_KHR_vulkan_glsl` for the `Index` names) declares
/// as `int` but naga's GLSL front end declares as `uint`, each with the name naga reads. Packs
/// compiled by an OpenGL driver use them as `int` (`int corner = gl_VertexID % 3;`), so every
/// read becomes `int(name)`. `gl_VertexID` and `gl_InstanceID` read Vulkan's
/// `gl_VertexIndex` and `gl_InstanceIndex`.
pub(super) const SIGNED_BUILTINS: &[(&str, &str)] = &[
    ("gl_VertexID", "gl_VertexIndex"),
    ("gl_InstanceID", "gl_InstanceIndex"),
    ("gl_VertexIndex", "gl_VertexIndex"),
    ("gl_InstanceIndex", "gl_InstanceIndex"),
    ("gl_PrimitiveID", "gl_PrimitiveID"),
    ("gl_SampleID", "gl_SampleID"),
    ("gl_DrawID", "gl_DrawID"),
    ("gl_BaseVertex", "gl_BaseVertex"),
    ("gl_BaseInstance", "gl_BaseInstance"),
];

/// Compatibility color pairs share a single inter-stage name.
pub(super) const COLOR_VARYINGS: [(&str, &str, &str); 2] = [
    ("gl_FrontColor", "gl_Color", "iris_FrontColor"),
    (
        "gl_FrontSecondaryColor",
        "gl_SecondaryColor",
        "iris_FrontSecondaryColor",
    ),
];

/// Legacy built-in variables and their translated names.
fn builtin_variable(name: &str, stage: StageKind) -> Option<&'static str> {
    Some(match (name, stage) {
        ("gl_Vertex", StageKind::Vertex) => "iris_Vertex",
        ("gl_Color", StageKind::Vertex) => "iris_Color",
        ("gl_Normal", _) => "iris_Normal",
        ("gl_MultiTexCoord0", _) => "iris_MultiTexCoord0",
        ("gl_MultiTexCoord1", _) => "iris_MultiTexCoord1",
        ("gl_MultiTexCoord2", _) => "iris_MultiTexCoord2",
        ("gl_MultiTexCoord3", _) => "iris_MultiTexCoord3",
        ("gl_FogFragCoord", _) => "iris_FogFragCoord",
        _ => {
            if let Some((_, _, translated)) = COLOR_VARYINGS.into_iter().find(|(out, input, _)| {
                *out == name || (stage == StageKind::Fragment && *input == name)
            }) {
                return Some(translated);
            }
            return crate::reflection::LEGACY_UNIFORMS
                .iter()
                .find(|(g, _, _)| *g == name)
                .map(|(_, m, _)| *m);
        }
    })
}

/// Core-profile names and the compatibility built-ins Iris's core-profile transformer
/// renames them to. Iris compiles line programs with that transformer whatever their
/// version, so Complementary's `#version 130` `gbuffers_line` uses these without declaring
/// them. Vertex attributes only apply to vertex stages.
const CORE_NAMES: &[(&str, &str, bool)] = &[
    ("modelViewMatrix", "gl_ModelViewMatrix", false),
    ("modelViewMatrixInverse", "gl_ModelViewMatrixInverse", false),
    ("projectionMatrix", "gl_ProjectionMatrix", false),
    (
        "projectionMatrixInverse",
        "gl_ProjectionMatrixInverse",
        false,
    ),
    ("normalMatrix", "gl_NormalMatrix", false),
    ("vaPosition", "gl_Vertex.xyz", true),
    ("vaColor", "gl_Color", true),
    ("vaNormal", "gl_Normal", true),
    ("vaUV0", "gl_MultiTexCoord0.xy", true),
    ("vaUV2", "ivec2(gl_MultiTexCoord1.xy)", true),
];

/// Rewrites [`CORE_NAMES`] a stage reads without declaring to their compatibility built-ins,
/// so a stage that uses both (`gl_Normal` and `vaNormal`) reads one input. A declared name
/// stays the pack's own variable, except that with `unbound_inputs` a declared vertex input
/// without an explicit location is dropped and reads [`unbound_value`]. Explicit locations
/// select vertex data even when Iris does not bind the input by name.
fn core_names(src: &[Tok], stage: StageKind, unbound_inputs: bool) -> Option<Vec<Tok>> {
    let attribute = |name: &str| {
        CORE_NAMES
            .iter()
            .any(|(n, _, attribute)| *attribute && *n == name)
    };
    let mut declared = HashSet::new();
    // Unbound input names with the value they read.
    let mut unbound: Vec<(String, String)> = Vec::new();
    // Token ranges of declarations that lose unbound inputs, with what remains of them.
    let mut dropped: Vec<(Range<usize>, Vec<Tok>)> = Vec::new();
    let bindings = binding_uses(src, CORE_NAMES.iter().map(|(name, _, _)| *name));
    let mut shadowed = HashSet::new();
    let mut offset = 0;
    for item in split_items(src) {
        if let Some(declaration) = parse_decl(&item) {
            let mut gone = Vec::new();
            if unbound_inputs
                && stage == StageKind::Vertex
                && declaration.block.is_none()
                && declaration.ty_arr.is_empty()
                && (declaration.has("in") || declaration.has("attribute"))
                && !declaration
                    .layout
                    .iter()
                    .any(|token| token.ident() == Some("location"))
                && let Some(value) = unbound_value(&declaration.ty)
            {
                for (name, array, _) in &declaration.decls {
                    if array.is_empty() && attribute(name) {
                        unbound.push((name.clone(), value.clone()));
                        gone.push(name.as_str());
                    }
                }
            }
            if !gone.is_empty() {
                let rest = if gone.len() == declaration.decls.len() {
                    vec![]
                } else {
                    drop_declarators(&item, &gone)
                };
                dropped.push((offset..offset + item.len(), rest));
            }
            let gone: HashSet<String> = gone.into_iter().map(str::to_string).collect();
            declared.extend(
                declaration
                    .decls
                    .into_iter()
                    .map(|(name, _, _)| name)
                    .filter(|name| !gone.contains(name)),
            );
            if let Some((name, members, instance)) = declaration.block {
                let open = item.iter().position(|token| token.is("{")).unwrap();
                shadowed.extend(offset + open + 1..offset + open + 1 + members.len());
                declared.insert(name.clone());
                let mut tokens = vec![id(&name)];
                tokens.extend(instance);
                tokens.push(p(";"));
                if let Some(instances) = parse_decl(&tokens) {
                    declared.extend(instances.decls.into_iter().map(|(name, _, _)| name));
                }
            }
        } else if let Some((lp, params)) = func_params(&item) {
            if let Some(name) = lp.checked_sub(1).and_then(|index| item[index].ident()) {
                declared.insert(name.to_string());
            }
            let names: HashSet<_> = params.into_iter().map(|param| param.name).collect();
            shadowed.extend(
                item.iter()
                    .enumerate()
                    .filter(|(_, token)| token.ident().is_some_and(|name| names.contains(name)))
                    .map(|(i, _)| offset + i),
            );
        }
        offset += item.len();
    }
    // Uses of a dropped input are not shadowed: they read its unbound value.
    shadowed.extend(
        bindings
            .into_iter()
            .filter(|(_, declarator)| !dropped.iter().any(|(range, _)| range.contains(declarator)))
            .map(|(token, _)| token),
    );
    let replace: Vec<(&str, &str)> = CORE_NAMES
        .iter()
        .filter(|(n, _, attribute)| {
            (!attribute || stage == StageKind::Vertex)
                && src.iter().any(|t| t.ident() == Some(n))
                && !declared.contains(*n)
                && !unbound.iter().any(|(name, _)| name == n)
        })
        .map(|(n, compat, _)| (*n, *compat))
        .chain(
            unbound
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str())),
        )
        .collect();
    if replace.is_empty() && dropped.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(src.len());
    let mut type_end = 0;
    let mut dropped = dropped.into_iter().peekable();
    let mut skip_until = 0;
    for (i, t) in src.iter().enumerate() {
        if i < skip_until {
            continue;
        }
        if let Some((range, rest)) = dropped.next_if(|(range, _)| range.start == i) {
            out.extend(rest);
            skip_until = range.end;
            continue;
        }
        if let Some(end) = struct_body_end(src, i) {
            type_end = type_end.max(end);
        }
        let member = i < type_end || i > 0 && src[i - 1].is(".");
        match replace
            .iter()
            .find(|(n, _)| !member && !shadowed.contains(&i) && t.ident() == Some(n))
        {
            Some((_, compat)) => {
                out.push(p("(").at(t.line));
                out.extend(lex(compat).into_iter().map(|c| c.at(t.line)));
                out.push(p(")").at(t.line));
            }
            None => out.push(t.clone()),
        }
    }
    Some(out)
}

/// What a vertex input of type `ty` reads when no vertex data is bound to it: GL's initial
/// current generic attribute `(0, 0, 0, 1)` cut to the declared components (OpenGL 4.6 core
/// specification, section 10.2). `None` for types an attribute cannot have.
fn unbound_value(ty: &str) -> Option<String> {
    let (scalar, size) = match ty {
        "float" | "int" | "uint" => (ty, 1),
        _ => {
            let size = ty
                .strip_prefix(['i', 'u'])
                .unwrap_or(ty)
                .strip_prefix("vec")?
                .parse::<usize>()
                .ok()
                .filter(|size| (2..=4).contains(size))?;
            let scalar = match ty.as_bytes()[0] {
                b'i' => "int",
                b'u' => "uint",
                _ => "float",
            };
            (scalar, size)
        }
    };
    let (zero, one) = match scalar {
        "float" => ("0.0", "1.0"),
        "int" => ("0", "1"),
        _ => ("0u", "1u"),
    };
    if size == 1 {
        return Some(zero.to_string());
    }
    let components: Vec<&str> = (0..size).map(|i| if i == 3 { one } else { zero }).collect();
    Some(format!("{ty}({})", components.join(", ")))
}

/// A declaration's tokens without the declarators named in `names` and their separating
/// commas. At least one declarator must remain.
fn drop_declarators(item: &[Tok], names: &[&str]) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::with_capacity(item.len());
    let mut skip_comma = false;
    for token in item {
        if token.ident().is_some_and(|name| names.contains(&name)) {
            if out.last().is_some_and(|last| last.is(",")) {
                out.pop();
            } else {
                skip_comma = true;
            }
            continue;
        }
        if std::mem::take(&mut skip_comma) && token.is(",") {
            continue;
        }
        out.push(token.clone());
    }
    out
}

/// GLSL shifts a signed literal into and past the sign bit (Rethinking Voxels marks texels
/// with `uvec4(1<<31)`); naga's constant evaluator follows WGSL and rejects the overflow.
/// A literal shift that overflows, between operators that bind more loosely than `<<`,
/// becomes its wrapped value.
fn fold_sign_shifts(src: &[Tok]) -> Option<Vec<Tok>> {
    let loose_before = |t: &Tok| {
        t.ident() == Some("return")
            || [
                "(", ",", "=", "{", "[", "?", ":", ";", "&", "|", "^", "&&", "||", "==", "!=", "<",
                ">", "<=", ">=",
            ]
            .iter()
            .any(|p| t.is(p))
    };
    let loose_after = |t: &Tok| {
        [
            ")", ",", ";", "]", "}", "?", ":", "&", "|", "^", "&&", "||", "==", "!=", "<", ">",
            "<=", ">=",
        ]
        .iter()
        .any(|p| t.is(p))
    };
    let signed = |t: &Tok| match &t.kind {
        TokKind::Int(s) => s.parse::<i64>().ok(),
        _ => None,
    };
    let fold = |i: usize| {
        (i > 0 && i + 3 < src.len())
            .then_some(())
            .filter(|()| src[i + 1].is("<<") && loose_before(&src[i - 1]))
            .filter(|()| loose_after(&src[i + 3]))
            .and_then(|()| Some((signed(&src[i])?, signed(&src[i + 2])?)))
            .filter(|&(value, shift)| (0..32).contains(&shift) && value >= 0)
            .filter(|&(value, shift)| value << shift > i64::from(i32::MAX))
            .map(|(value, shift)| (value as i32).wrapping_shl(shift as u32))
    };
    let first = (0..src.len()).find(|&i| fold(i).is_some())?;
    let mut out = src[..first].to_vec();
    let mut i = first;
    while i < src.len() {
        match fold(i) {
            Some(wrapped) => {
                // Large signed literals are spelled in hex, as the preprocessor does.
                out.push(int(format!("0x{:X}", wrapped as u32)).at(src[i].line));
                i += 3;
            }
            None => {
                out.push(src[i].clone());
                i += 1;
            }
        }
    }
    Some(out)
}

/// Whether the word at `src[i]` is an identifier that a `version` source may use but GLSL 4.50
/// reserves.
///
/// Below its version a word still keeps its keyword meaning where the grammar puts a keyword:
/// a qualifier is followed by another word (a qualifier, type or block name), and `layout` and
/// `subroutine` may be followed by `(`. Variable and function names are followed by punctuation,
/// so this keeps the keywords an `#extension` enables early, such as the `writeonly` images and
/// `readonly buffer` blocks in Complementary's `#version 130` programs. Declared struct names
/// stay identifiers at every use, including before another identifier or `(`.
fn reserved_identifier(src: &[Tok], i: usize, version: u32, struct_names: &HashSet<&str>) -> bool {
    let Some(name) = src[i].ident() else {
        return false;
    };
    let Some(&(_, since)) = RESERVED_SINCE.iter().find(|(word, _)| *word == name) else {
        return false;
    };
    version < since
        && (struct_names.contains(name)
            || match src.get(i + 1) {
                Some(next) if next.ident().is_some() => false,
                Some(next) if next.is("(") => !matches!(name, "layout" | "subroutine"),
                _ => true,
            })
}

/// Renames reserved identifiers, maps legacy built-ins and lookup functions, and gives
/// implicit-LOD sampling outside fragment shaders an explicit LOD. `unbound_core_inputs`
/// gives implicitly located core-profile vertex inputs GL's unbound value (see [`core_names`]).
pub(super) fn rewrite(
    src: &[Tok],
    stage: StageKind,
    version: u32,
    compatibility: bool,
    unbound_core_inputs: bool,
) -> Result<Legacy, TransformError> {
    let mut sized = size_unsized_arrays(src);
    if let Some(folded) = fold_array_sizes(&sized) {
        sized = folded;
    }
    if let Some(core) = core_names(&sized, stage, unbound_core_inputs) {
        sized = core;
    }
    if let Some(folded) = fold_sign_shifts(&sized) {
        sized = folded;
    }
    let src = &sized;
    let struct_names: HashSet<_> = src
        .windows(3)
        .filter(|tokens| tokens[0].ident() == Some("struct") && tokens[2].is("{"))
        .filter_map(|tokens| tokens[1].ident())
        .collect();
    let mut out = Legacy {
        toks: Vec::with_capacity(src.len()),
        builtins: BTreeSet::new(),
        frag_data: BTreeSet::new(),
        compatibility,
        tex_coords: BTreeSet::new(),
    };
    let toks = &mut out.toks;
    let mut pending_lod: Vec<usize> = vec![];
    let mut pending_close: Vec<usize> = vec![];
    // Layout qualifier names "are identifiers, not keywords" (GLSL 4.20 section 4.4), so
    // `layout(shared)` keeps its qualifier name.
    let mut layout_args = 0..0;
    let mut i = 0;
    while i < src.len() {
        let t = &src[i];
        let line = t.line;
        let TokKind::Ident(name) = &t.kind else {
            if let Some(pos) = pending_lod.iter().position(|c| *c == i) {
                pending_lod.swap_remove(pos);
                toks.extend([
                    p(",").at(line),
                    Tok {
                        kind: TokKind::Float("0.0".into()),
                        line,
                    },
                ]);
            }
            toks.push(t.clone());
            while let Some(pos) = pending_close.iter().position(|c| *c == i) {
                pending_close.swap_remove(pos);
                toks.push(p(")").at(line));
            }
            i += 1;
            continue;
        };
        let name = name.as_str();
        let called = src.get(i + 1).is_some_and(|n| n.is("("));
        // Keep sampler identifiers distinct from the lookup function until resolution.
        if name == "texture" && !called {
            toks.push(id(RENAMED_TEXTURE).at(line));
            i += 1;
            continue;
        }
        if name == "layout" && called && !struct_names.contains(name) {
            layout_args = i + 2..matching(src, i + 1, "(", ")");
        }
        if (!layout_args.contains(&i) && reserved_identifier(src, i, version, &struct_names))
            || RESERVED_VULKAN.contains(&name)
        {
            toks.push(id(&format!("{RESERVED_PREFIX}{name}")).at(line));
            i += 1;
            continue;
        }
        if i > 0 && src[i - 1].is(".") {
            toks.push(t.clone());
            i += 1;
            continue;
        }
        if called && let Some(f) = texture_function(name) {
            let close = matching(src, i + 1, "(", ")");
            // Implicit derivatives only exist in fragment shaders; GL samples LOD 0 elsewhere.
            if f == "texture"
                && stage != StageKind::Fragment
                && split_args(&src[i + 2..close]).len() == 2
            {
                pending_lod.push(close);
                toks.push(id("textureLod").at(line));
            } else {
                toks.push(id(f).at(line));
            }
            i += 1;
            continue;
        }
        if called
            && matches!(
                name,
                "shadow2D" | "shadow2DLod" | "shadow2DProj" | "shadow2DArray"
            )
        {
            let close = matching(src, i + 1, "(", ")");
            // As for `texture`: a compare sample needs an explicit LOD outside fragment
            // shaders (Rethinking Voxels' compute `deferred1` filters shadows).
            let explicit_lod = name == "shadow2D"
                && stage != StageKind::Fragment
                && split_args(&src[i + 2..close]).len() == 2;
            let f = match name {
                "shadow2DLod" => "textureLod",
                "shadow2DProj" => "textureProj",
                _ if explicit_lod => "textureLod",
                _ => "texture",
            };
            if explicit_lod {
                pending_lod.push(close);
            }
            // shadow2D returned vec4 in 1.20; the extra `)` follows the call's own.
            pending_close.push(close);
            toks.extend([id("vec4").at(line), p("(").at(line), id(f).at(line)]);
            i += 1;
            continue;
        }
        if name == "ftransform" && called {
            for b in ["gl_Vertex", "gl_ModelViewMatrix", "gl_ProjectionMatrix"] {
                out.builtins.insert(b.to_string());
            }
            toks.extend(lex(FTRANSFORM).into_iter().map(|t| t.at(line)));
            i += 3;
            continue;
        }
        if name == "gl_ModelViewProjectionMatrix" {
            for b in ["gl_ModelViewMatrix", "gl_ProjectionMatrix"] {
                out.builtins.insert(b.to_string());
            }
            toks.extend(
                lex("(iris_ProjMat * iris_ModelViewMat)")
                    .into_iter()
                    .map(|t| t.at(line)),
            );
            i += 1;
            continue;
        }
        if (name == "gl_FragData" || name == "gl_TexCoord")
            && src.get(i + 1).is_some_and(|n| n.is("["))
        {
            let idx = match (&src.get(i + 2).map(|t| &t.kind), src.get(i + 3)) {
                (Some(TokKind::Int(n)), Some(c)) if c.is("]") => {
                    n.trim_end_matches(['u', 'U']).parse::<u32>().ok()
                }
                _ => None,
            };
            let Some(idx) = idx else {
                return Err(TransformError::new(
                    format!("`{name}` indexed with a non-constant"),
                    line,
                ));
            };
            out.builtins.insert(name.to_string());
            if name == "gl_FragData" {
                out.frag_data.insert(idx);
                toks.push(id(&frag_data_output(idx, compatibility)).at(line));
            } else {
                out.tex_coords.insert(idx);
                toks.push(id(&format!("iris_TexCoord{idx}")).at(line));
            }
            i += 4;
            continue;
        }
        if name == "gl_FragColor" {
            out.builtins.insert(name.to_string());
            out.frag_data.insert(0);
            toks.push(id(&frag_data_output(0, compatibility)).at(line));
            i += 1;
            continue;
        }
        if let Some((_, naga_name)) = SIGNED_BUILTINS.iter().find(|(glsl, _)| *glsl == name) {
            toks.extend(
                [id("int"), p("("), id(naga_name), p(")")]
                    .into_iter()
                    .map(|t| t.at(line)),
            );
            i += 1;
            continue;
        }
        if let Some(r) = builtin_variable(name, stage) {
            out.builtins.insert(name.to_string());
            toks.push(id(r).at(line));
        } else {
            toks.push(t.clone());
        }
        i += 1;
    }
    Ok(out)
}

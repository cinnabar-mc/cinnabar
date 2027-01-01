//! Programs with tessellation stages, which naga cannot compile, draw without them.

use super::*;
use shaderpack::{PackSource, StageKind};

const CONTROL: &str = "#version 450 compatibility
layout(vertices = 3) out;
in vec4 tint[]; out vec4 tc_tint[];
void main() { tc_tint[gl_InvocationID] = tint[gl_InvocationID]; gl_TessLevelOuter[0] = 8.0; }";

/// Translates a terrain program whose stages surround the same tessellation stages.
fn terrain(vertex: &str, evaluation: &str, fragment: &str) -> ProgramTranslation {
    let translation = ShaderPack::new(PackSource::from_files([
        ("gbuffers_terrain.vsh", vertex),
        ("gbuffers_terrain.tcs", CONTROL),
        ("gbuffers_terrain.tes", evaluation),
        ("gbuffers_terrain.fsh", fragment),
    ]))
    .translate(&Default::default());
    program(&translation, "gbuffers_terrain").clone()
}

/// The evaluation stage adds `snow` to what the vertex stage already names for the fragment stage.
#[test]
fn a_program_draws_from_its_vertex_stage_without_tessellation() {
    let terrain = terrain(
        "#version 450 compatibility
out vec4 tint;
void main() { tint = gl_Color; gl_Position = ftransform(); }",
        "#version 450 compatibility
layout(triangles) in;
in vec4 tc_tint[]; out vec4 tint; out float snow;
void main() { tint = tc_tint[0]; snow = 1.0; gl_Position = vec4(gl_TessCoord, 1.0); }",
        "#version 450 compatibility
in vec4 tint; in float snow; out vec4 color;
void main() { color = tint + snow; }",
    );
    reflection(&terrain);
    assert!(terrain.untessellated());
    let stages: Vec<_> = terrain.stages.iter().map(|s| s.stage).collect();
    assert_eq!(stages, [StageKind::Vertex, StageKind::Fragment]);
}

/// Nothing here says which vertex output the fragment stage's `color_in` comes from.
#[test]
fn a_program_whose_tessellation_renames_varyings_reports_it() {
    let terrain = terrain(
        "#version 450 compatibility
out vec4 tint;
void main() { tint = gl_Color; gl_Position = ftransform(); }",
        "#version 450 compatibility
layout(triangles) in;
in vec4 tc_tint[]; out vec4 color_in;
void main() { color_in = tc_tint[0]; gl_Position = vec4(gl_TessCoord, 1.0); }",
        "#version 450 compatibility
in vec4 color_in; out vec4 color;
void main() { color = color_in; }",
    );
    assert!(!terrain.is_ok());
    assert!(
        terrain
            .all_diagnostics()
            .any(|d| d.message.contains("tessellation"))
    );
}

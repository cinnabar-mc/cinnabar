use super::*;

/// Startup accepts a selected shader pack; evidence runs stay Vanilla.
#[test]
fn shader_pack_startup_respects_selection_and_evidence_runs() {
    assert_eq!(
        startup_render_mode(Some(RenderMode::ShaderPack), None, None, true),
        RenderMode::ShaderPack
    );
    assert_eq!(
        startup_render_mode(None, Some(OsStr::new("shaderpack")), None, false),
        RenderMode::ShaderPack
    );
    assert_eq!(
        startup_render_mode(None, None, Some(RenderMode::ShaderPack), false),
        RenderMode::ShaderPack
    );
    assert_eq!(
        startup_render_mode(
            None,
            Some(OsStr::new("shaderpack")),
            Some(RenderMode::ShaderPack),
            true,
        ),
        RenderMode::Vanilla
    );
}

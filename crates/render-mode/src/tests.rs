use super::*;

/// Every startup source is forced to Vanilla while Enhanced is disabled.
#[test]
fn disabled_enhanced_ignores_cli_environment_and_saved_settings() {
    for cli in [None, Some(RenderMode::Vanilla), Some(RenderMode::Enhanced)] {
        for env in [
            None,
            Some(OsStr::new("enhanced")),
            Some(OsStr::new("vanilla")),
        ] {
            for saved in [None, Some(RenderMode::Vanilla), Some(RenderMode::Enhanced)] {
                for attributable in [false, true] {
                    assert_eq!(
                        startup_render_mode(cli, env, saved, attributable),
                        RenderMode::Vanilla,
                    );
                }
            }
        }
    }
}

/// Startup accepts a selected shader pack; evidence runs stay Vanilla.
#[test]
fn shader_pack_startup_respects_selection_and_evidence_runs() {
    let compiled = RenderMode::ShaderPack;
    assert_eq!(
        startup_render_mode(Some(RenderMode::ShaderPack), None, None, true),
        compiled
    );
    assert_eq!(
        startup_render_mode(None, Some(OsStr::new("shaderpack")), None, false),
        compiled
    );
    assert_eq!(
        startup_render_mode(None, None, Some(RenderMode::ShaderPack), false),
        compiled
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

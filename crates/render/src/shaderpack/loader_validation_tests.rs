//! Regressions for rejecting unsupported output destinations before mask construction.

use super::*;

#[test]
fn unsupported_outputs_fail_before_partial_write_masks() {
    for index in [MAX_COLOR_BUFFERS - 1, MAX_COLOR_BUFFERS, 32] {
        for (fragment, properties) in [
            ("if (gl_FragCoord.x < 0.0) discard;", ""),
            ("", "scale.composite=0.5\n"),
        ] {
            let fragment = format!(
                "#version 330 compatibility\n/* RENDERTARGETS:{index} */\n\
                 void main() {{ {fragment} gl_FragData[0] = vec4(1.0); }}"
            );
            let pack = ShaderPack::new(shaderpack::PackSource::from_files([
                (
                    "composite.vsh",
                    "#version 330 compatibility\nvoid main() { gl_Position = gl_Vertex; }",
                ),
                ("composite.fsh", fragment.as_str()),
                ("shaders.properties", properties),
            ]));
            let translation = pack.translate(&Default::default());
            let reflection = translation.programs[0]
                .reflection
                .as_ref()
                .expect("translated output fixture");
            assert_eq!(reflection.color_outputs[0].buffer, Some(index));
            assert_eq!(
                runnable_programs(&translation).is_ok(),
                index < MAX_COLOR_BUFFERS
            );
        }
    }
}

#[test]
fn only_opaque_unclipped_quad_outputs_replace_the_destination() {
    let pass = |vertex: &str, extra: &str, properties: &str| {
        let vertex = format!("#version 120\nvoid main() {{ {vertex} }}");
        let fragment = format!(
            "#version 120\n/* DRAWBUFFERS:31 */\nuniform sampler2D colortex3;\nvoid main() {{ {extra}
                gl_FragData[0] = texture2D(colortex3, vec2(0.5));
                gl_FragData[1] = vec4(1.0);
            }}"
        );
        let pack = ShaderPack::new(shaderpack::PackSource::from_files([
            ("composite.vsh", vertex.as_str()),
            ("composite.fsh", fragment.as_str()),
            ("shaders.properties", properties),
        ]));
        let translation = pack.translate(&Default::default());
        let (_, plans) = runnable_programs(&translation).unwrap();
        let frame = plan_frame(&plans, &translation.properties.flips).unwrap();
        frame.post[0].full_write
    };
    let standard = "gl_Position = ftransform();";
    assert_eq!(pass(standard, "", ""), 0b1010);
    assert_eq!(pass(standard, "", "flip.composite.colortex3=false\n"), 0b10);
    assert_eq!(pass(standard, "", "scale.composite=0.5\n"), 0);
    assert_eq!(
        pass(
            standard,
            "",
            "blend.composite.colortex1=SRC_ALPHA ONE_MINUS_SRC_ALPHA ONE ZERO\n"
        ),
        0b1000
    );
    assert_eq!(pass(standard, "if (gl_FragCoord.x < 2.0) discard;", ""), 0);
    assert_eq!(pass("gl_Position = gl_Vertex;", "", ""), 0);
    assert_eq!(
        pass("gl_Position = ftransform(); gl_Position.x *= 0.5;", "", ""),
        0
    );
}

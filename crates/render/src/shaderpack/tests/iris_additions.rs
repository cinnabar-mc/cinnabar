//! What Iris adds to OptiFine's pack format: `setup*` passes and `customTexture` samplers.

use super::*;

/// Adds a quarter to the red of a one-pixel custom image.
const INCREMENT: &str = "#version 430
layout(local_size_x = 1) in;
const ivec3 workGroups = ivec3(1, 1, 1);
layout(rgba8) uniform image2D counter;
void main() {
    vec4 count = imageLoad(counter, ivec2(0));
    imageStore(counter, ivec2(0), count + vec4(0.25, 0.0, 0.0, 0.0));
}
";

/// Fills `colortex0` with that image.
const SHOW_COUNTER: &str = "#version 430
uniform sampler2D counterSampler;
void main() {
    gl_FragData[0] = vec4(texelFetch(counterSampler, ivec2(0), 0).rgb, 1.0);
}
";

#[test]
fn setup_passes_run_once_before_the_first_frame() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    for frames in [1, 3] {
        let (_, bytes) = render_frames(
            &gpu,
            &[
                (
                    "shaders.properties",
                    "image.counter = counterSampler RGBA RGBA8 UNSIGNED_BYTE false false 1 1\n",
                ),
                ("setup.csh", INCREMENT),
                ("setup1.csh", INCREMENT),
                ("composite.vsh", PASS_VERTEX),
                ("composite.fsh", SHOW_COUNTER),
                ("final.vsh", PASS_VERTEX),
                ("final.fsh", FINAL),
            ],
            frames,
        );
        assert_pixels(&bytes, |_| [128, 0, 0]);
    }
}

/// Writes the volume's first texel to red.
const FIRST_TEXEL: &str = "#version 430
uniform sampler3D volume;
void main() {
    gl_FragData[0] = vec4(texelFetch(volume, ivec3(0), 0).r, 0.0, 0.0, 1.0);
}
";

/// Adds the volume's last texel to the screen as green.
const LAST_TEXEL: &str = "#version 430
uniform sampler2D colortex0;
uniform sampler3D volume;
void main() {
    float first = texelFetch(colortex0, ivec2(0), 0).r;
    gl_FragColor = vec4(first, texelFetch(volume, ivec3(1), 0).r, 0.0, 1.0);
}
";

#[test]
fn a_custom_texture_binds_its_sampler_in_every_stage() {
    let Some(gpu) = gpu() else {
        eprintln!("missing fixture: native GPU adapter for the shader pack frame");
        return;
    };
    let bytes = render(
        &gpu,
        &[
            (
                "shaders.properties",
                "customTexture.volume = /volume.dat TEXTURE_3D R8 2 2 2 RED UNSIGNED_BYTE\n",
            ),
            ("volume.dat", "ABCDEFGH"),
            ("deferred.vsh", PASS_VERTEX),
            ("deferred.fsh", FIRST_TEXEL),
            ("final.vsh", PASS_VERTEX),
            ("final.fsh", LAST_TEXEL),
        ],
    );
    assert_pixels(&bytes, |_| [b'A', b'H', 0]);
}

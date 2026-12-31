use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

use super::*;

const CODECS: [Codec; 2] = [Codec::H264, Codec::Hevc];
const ENCODERS: [Encoder; 4] = [
    Encoder::Software,
    Encoder::VideoToolbox,
    Encoder::Amf,
    Encoder::Nvenc,
];
const FPS: u32 = 60;
/// Small enough to encode instantly and large enough for hardware encoders' minimums.
pub(crate) const SIZE: [u32; 2] = [270, 480];
const FRAMES: usize = 6;

#[test]
fn macos_finds_homebrew_ffmpeg_outside_path() {
    let finder = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
    let executable = executable_fixture();
    for installed in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        let installed = Path::new(installed);
        let lookup = |path: Option<&OsStr>, macos| {
            find_tool_in("ffmpeg", path, macos, |candidate| {
                if candidate == installed {
                    executable.path().metadata()
                } else {
                    Err(std::io::ErrorKind::NotFound.into())
                }
            })
        };
        assert_eq!(lookup(Some(&finder), true).as_deref(), Some(installed));
        assert_eq!(lookup(None, true).as_deref(), Some(installed));
        assert_eq!(lookup(Some(&finder), false), None);
    }
}

#[test]
fn macos_prefers_ffmpeg_on_path_and_reports_a_missing_install() {
    let path = std::env::join_paths(["/custom/bin", "/usr/bin"]).unwrap();
    let executable = executable_fixture();
    let found = find_tool_in("ffmpeg", Some(&path), true, |_| {
        executable.path().metadata()
    });
    assert_eq!(found, Some(PathBuf::from("/custom/bin/ffmpeg")));
    assert_eq!(
        find_tool_in("ffmpeg", Some(&path), true, |_| Err(
            std::io::ErrorKind::NotFound.into()
        )),
        None
    );
}

#[cfg(unix)]
#[test]
fn macos_skips_homebrew_ffmpeg_without_execute_permission() {
    use std::{fs, os::unix::fs::PermissionsExt};

    let arm = tempfile::NamedTempFile::new().unwrap();
    fs::set_permissions(arm.path(), fs::Permissions::from_mode(0o644)).unwrap();
    let intel = executable_fixture();
    let intel_path = Path::new("/usr/local/bin/ffmpeg");
    let finder = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
    let found = find_tool_in("ffmpeg", Some(&finder), true, |candidate| {
        match candidate.to_str().unwrap() {
            "/opt/homebrew/bin/ffmpeg" => arm.path().metadata(),
            "/usr/local/bin/ffmpeg" => intel.path().metadata(),
            _ => Err(std::io::ErrorKind::NotFound.into()),
        }
    });
    assert_eq!(found.as_deref(), Some(intel_path));
}

/// Creates a regular file with execute permission for the lookup tests.
fn executable_fixture() -> tempfile::NamedTempFile {
    let fixture = tempfile::NamedTempFile::new().unwrap();
    #[cfg(unix)]
    {
        use std::{fs, os::unix::fs::PermissionsExt};

        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fixture
}

fn value_after<'a>(args: &'a [String], flag: &str) -> &'a str {
    let at = args.iter().rposition(|arg| arg == flag).expect(flag);
    &args[at + 1]
}

/// Every encoder must convert to BT.709 and say so, or players guess the matrix.
#[test]
fn every_encoder_converts_to_and_tags_bt709_limited_range() {
    for (encoder, codec) in ENCODERS.iter().flat_map(|e| CODECS.map(|c| (*e, c))) {
        let args = raw_video_arguments(encoder, codec, FPS, [1080, 1920], PixelLayout::Bgra);
        assert_eq!(value_after(&args, "-c:v"), encoder.ffmpeg_name(codec));
        for (flag, value) in [
            ("-colorspace", "bt709"),
            ("-color_primaries", "bt709"),
            ("-color_trc", "bt709"),
            ("-color_range", "tv"),
        ] {
            assert_eq!(value_after(&args, flag), value, "{encoder:?} {codec:?}");
        }
        assert_eq!(
            value_after(&args, "-vf"),
            "crop=trunc(iw/2)*2:trunc(ih/2)*2,\
             scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,\
             setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709"
        );
    }
}

#[test]
fn software_arguments_are_complete_and_in_order() {
    let args = raw_video_arguments(
        Encoder::Software,
        Codec::H264,
        FPS,
        [1080, 1920],
        PixelLayout::Bgra,
    );
    let expected = format!(
        "-hide_banner -loglevel error -y -f rawvideo -pix_fmt bgra -video_size 1080x1920 \
         -framerate 60 -i - -c:v libx264 -preset medium -crf 16 -vf {BT709_FILTER} \
         -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
         -movflags +faststart"
    );
    assert_eq!(args.join(" "), expected);
}

/// A probe that skipped an argument could pass for an encoder the recording then fails on.
#[test]
fn a_probe_encodes_with_the_recording_arguments() {
    for (encoder, codec) in ENCODERS.iter().flat_map(|e| CODECS.map(|c| (*e, c))) {
        let shared = encode_arguments(encoder, codec, FPS, SIZE);
        let contains = |args: Vec<String>| args.windows(shared.len()).any(|part| part == shared);
        assert!(contains(probe_arguments(encoder, codec, FPS, SIZE)));
        assert!(contains(raw_video_arguments(
            encoder,
            codec,
            FPS,
            SIZE,
            PixelLayout::Rgba
        )));
    }
}

#[test]
fn encoder_names_match_the_control_protocol() {
    for (name, choice) in [
        ("auto", EncoderChoice::Auto),
        ("libx264", EncoderChoice::Libx264),
        ("videotoolbox", EncoderChoice::VideoToolbox),
        ("amf", EncoderChoice::Amf),
        ("nvenc", EncoderChoice::Nvenc),
    ] {
        let json = format!("\"{name}\"");
        assert_eq!(
            serde_json::from_str::<EncoderChoice>(&json).unwrap(),
            choice
        );
    }
}

/// Encodes solid red with `encoder` and returns the finished file.
fn encode_red(ffmpeg: &Path, directory: &Path, encoder: Encoder, codec: Codec) -> PathBuf {
    let path = directory.join(format!("{}.mp4", encoder.ffmpeg_name(codec)));
    let mut child = Command::new(ffmpeg)
        .args(raw_video_arguments(
            encoder,
            codec,
            FPS,
            SIZE,
            PixelLayout::Rgba,
        ))
        .arg(&path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let pixels = (SIZE[0] * SIZE[1]) as usize * FRAMES;
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&[255, 0, 0, 255].repeat(pixels)).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success(), "{encoder:?} {codec:?}");
    path
}

fn output(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// The file's own tags and pixels, on software and on whichever hardware this machine has.
#[test]
fn encoded_files_carry_bt709_tags_and_pixels() {
    let Ok(ffmpeg) = find_ffmpeg() else {
        eprintln!("missing tool: ffmpeg");
        return;
    };
    let Some(ffprobe) = find_tool("ffprobe") else {
        eprintln!("missing tool: ffprobe");
        return;
    };
    let directory = tempfile::tempdir().unwrap();
    for codec in CODECS {
        let mut probe = EncoderProbe::start(ffmpeg.clone(), EncoderChoice::Auto, codec, FPS, SIZE);
        let mut hardware = Encoder::Software;
        test_time::eventually("the hardware probe", || {
            probe.poll().map(|encoder| hardware = encoder).is_some()
        });
        for encoder in [Encoder::Software, hardware] {
            let path = encode_red(&ffmpeg, directory.path(), encoder, codec);
            let probe = output(
                Command::new(&ffprobe)
                    .args(["-v", "error", "-select_streams", "v:0", "-show_entries"])
                    .arg("stream=color_range,color_space,color_transfer,color_primaries")
                    .args(["-of", "json"])
                    .arg(&path),
            );
            let probe: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
            assert_eq!(
                probe["streams"][0],
                serde_json::json!({
                    "color_range": "tv", "color_space": "bt709",
                    "color_transfer": "bt709", "color_primaries": "bt709",
                }),
                "{encoder:?} {codec:?}"
            );
            let raw = output(
                Command::new(&ffmpeg)
                    .args(["-v", "error", "-i"])
                    .arg(&path)
                    .args([
                        "-frames:v",
                        "1",
                        "-f",
                        "rawvideo",
                        "-pix_fmt",
                        "yuv420p",
                        "-",
                    ]),
            );
            let luma = (SIZE[0] * SIZE[1]) as usize;
            let pixel = [luma / 2, luma + luma / 8, luma + luma * 3 / 8].map(|at| raw.stdout[at]);
            // BT.709 red; the BT.601 matrix gives 81, 90, 240.
            for (actual, expected) in pixel.into_iter().zip([63_u8, 102, 240]) {
                assert!(
                    actual.abs_diff(expected) <= 2,
                    "{encoder:?} {codec:?}: {pixel:?}"
                );
            }
        }
    }
}

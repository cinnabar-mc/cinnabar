use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::{
    ffi::OsStr,
    fs::Metadata,
    path::{Path, PathBuf},
};

mod probe;
pub use probe::EncoderProbe;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    #[default]
    H264,
    Hevc,
}

/// Which encoder a recording asks for; anything but software falls back to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncoderChoice {
    /// The platform's hardware encoders in turn.
    Auto,
    /// Software: libx264, or libx265 for [`Codec::Hevc`].
    #[default]
    Libx264,
    VideoToolbox,
    Amf,
    Nvenc,
}

impl EncoderChoice {
    /// Hardware encoders to probe, best first; empty means software.
    fn hardware(self) -> &'static [Encoder] {
        match self {
            Self::Auto if cfg!(target_os = "macos") => &[Encoder::VideoToolbox],
            Self::Auto if cfg!(windows) => &[Encoder::Nvenc, Encoder::Amf],
            Self::Auto => &[Encoder::Nvenc],
            Self::Libx264 => &[],
            Self::VideoToolbox => &[Encoder::VideoToolbox],
            Self::Amf => &[Encoder::Amf],
            Self::Nvenc => &[Encoder::Nvenc],
        }
    }
}

/// An encoder known to work, or software, which every supported FFmpeg has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoder {
    #[default]
    Software,
    VideoToolbox,
    Amf,
    Nvenc,
}

impl Encoder {
    /// FFmpeg's name for this encoder producing `codec`.
    pub fn ffmpeg_name(self, codec: Codec) -> &'static str {
        match (self, codec) {
            (Self::Software, Codec::H264) => "libx264",
            (Self::Software, Codec::Hevc) => "libx265",
            (Self::VideoToolbox, Codec::H264) => "h264_videotoolbox",
            (Self::VideoToolbox, Codec::Hevc) => "hevc_videotoolbox",
            (Self::Amf, Codec::H264) => "h264_amf",
            (Self::Amf, Codec::Hevc) => "hevc_amf",
            (Self::Nvenc, Codec::H264) => "h264_nvenc",
            (Self::Nvenc, Codec::Hevc) => "hevc_nvenc",
        }
    }
}

/// Byte order of a captured 8-bit, 4-channel frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelLayout {
    Rgba,
    Bgra,
}

impl PixelLayout {
    fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Rgba => "rgba",
            Self::Bgra => "bgra",
        }
    }
}

/// Converts captured RGB to BT.709 limited range. yuv420p needs even dimensions, so a trailing
/// odd row or column is cropped. `setparams` tags the frames themselves: FFmpeg takes the
/// primaries and transfer from them and ignores the output flags.
const BT709_FILTER: &str = "crop=trunc(iw/2)*2:trunc(ih/2)*2,\
scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,\
setparams=range=tv:colorspace=bt709:color_primaries=bt709:color_trc=bt709";

const BT709_TAGS: [&str; 8] = [
    "-colorspace",
    "bt709",
    "-color_primaries",
    "bt709",
    "-color_trc",
    "bt709",
    "-color_range",
    "tv",
];

/// The size FFmpeg writes for captures of `size`, after [`BT709_FILTER`]'s crop.
pub fn encoded_size(size: [u32; 2]) -> [u32; 2] {
    size.map(|side| side & !1)
}

/// Locates `ffmpeg` on PATH, then in the standard Homebrew folders on macOS.
pub fn find_ffmpeg() -> Result<PathBuf, String> {
    find_tool("ffmpeg").ok_or_else(|| {
        "ffmpeg was not found on PATH; install it (e.g. `brew install ffmpeg`) to record video"
            .to_owned()
    })
}

/// Looks up an FFmpeg tool using the host's executable suffix and search path.
fn find_tool(name: &str) -> Option<PathBuf> {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH");
    find_tool_in(
        &name,
        path.as_deref(),
        cfg!(target_os = "macos"),
        |candidate| candidate.metadata(),
    )
}

/// Checks PATH first, then looks for a Homebrew copy with execute permission on macOS.
fn find_tool_in(
    name: &str,
    path: Option<&OsStr>,
    macos: bool,
    metadata: impl Fn(&Path) -> std::io::Result<Metadata>,
) -> Option<PathBuf> {
    // Finder can launch the client without Homebrew on PATH.
    let fallback: &[&str] = if macos {
        &["/opt/homebrew/bin", "/usr/local/bin"]
    } else {
        &[]
    };
    path.into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(name))
        .find(|candidate| metadata(candidate).is_ok_and(|entry| entry.is_file()))
        .or_else(|| {
            fallback
                .iter()
                .map(|dir| Path::new(dir).join(name))
                .find(|candidate| {
                    metadata(candidate).is_ok_and(|entry| {
                        #[cfg(unix)]
                        if entry.permissions().mode() & 0o111 == 0 {
                            return false;
                        }
                        entry.is_file()
                    })
                })
        })
}

/// Encodes one generated frame exactly as a recording would and discards it.
fn probe_arguments(encoder: Encoder, codec: Codec, fps: u32, size: [u32; 2]) -> Vec<String> {
    let [width, height] = size;
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i"]);
    args.push(format!("color=black:size={width}x{height}:rate={fps}"));
    args.extend(strings(&["-frames:v", "1"]));
    args.extend(encode_arguments(encoder, codec, fps, size));
    args.extend(strings(&["-f", "null", "-"]));
    args
}

/// Encoder arguments for raw frames of `size` and `layout` on stdin at a constant rate.
pub fn raw_video_arguments(
    encoder: Encoder,
    codec: Codec,
    fps: u32,
    size: [u32; 2],
    layout: PixelLayout,
) -> Vec<String> {
    let [width, height] = size;
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-y"]);
    args.extend(strings(&["-f", "rawvideo", "-pix_fmt"]));
    args.push(layout.ffmpeg_name().to_owned());
    args.extend(["-video_size".to_owned(), format!("{width}x{height}")]);
    args.extend(["-framerate".to_owned(), fps.to_string()]);
    args.extend(strings(&["-i", "-"]));
    args.extend(encode_arguments(encoder, codec, fps, size));
    args.extend(strings(&["-movflags", "+faststart"]));
    args
}

/// Codec, quality and color arguments, the same for a probe and a recording.
fn encode_arguments(encoder: Encoder, codec: Codec, fps: u32, size: [u32; 2]) -> Vec<String> {
    let mut args = strings(&["-c:v", encoder.ffmpeg_name(codec)]);
    match (encoder, codec) {
        (Encoder::Software, Codec::H264) => {
            args.extend(strings(&["-preset", "medium", "-crf", "16"]));
        }
        (Encoder::Software, Codec::Hevc) => {
            args.extend(strings(&["-preset", "medium", "-crf", "18"]));
        }
        // A bitrate is the one quality control every hardware encoder takes.
        _ => args.extend(["-b:v".to_owned(), hardware_bitrate(fps, size).to_string()]),
    }
    if codec == Codec::Hevc {
        args.extend(strings(&["-tag:v", "hvc1"]));
    }
    args.extend(strings(&["-vf", BT709_FILTER]));
    args.extend(strings(&BT709_TAGS));
    args
}

/// 0.3 bits per pixel: about 37 Mbps at 1080×1920 and 60 fps, well above upload bitrates.
fn hardware_bitrate(fps: u32, [width, height]: [u32; 2]) -> u64 {
    u64::from(width) * u64::from(height) * u64::from(fps) * 3 / 10
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

#[cfg(test)]
mod tests;

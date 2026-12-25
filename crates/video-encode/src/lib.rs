use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    #[default]
    H264,
    Hevc,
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

/// Locates `ffmpeg` on PATH.
pub fn find_ffmpeg() -> Result<PathBuf, String> {
    let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(&name))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            "ffmpeg was not found on PATH; install it (e.g. `brew install ffmpeg`) to record video"
                .to_owned()
        })
}

/// Encoder arguments for raw frames of `size` and `layout` on stdin at a constant rate.
pub fn raw_video_arguments(
    codec: Codec,
    fps: u32,
    size: [u32; 2],
    layout: PixelLayout,
) -> Vec<String> {
    let [width, height] = size;
    let mut args: Vec<String> = ["-hide_banner", "-loglevel", "error", "-y"]
        .map(str::to_owned)
        .into();
    args.extend(["-f", "rawvideo", "-pix_fmt", layout.ffmpeg_name()].map(str::to_owned));
    args.extend(["-video_size".to_owned(), format!("{width}x{height}")]);
    args.extend(["-framerate".to_owned(), fps.to_string()]);
    args.extend(["-i", "-"].map(str::to_owned));
    let codec: &[&str] = match codec {
        Codec::H264 => &["-c:v", "libx264", "-preset", "medium", "-crf", "16"],
        Codec::Hevc => &[
            "-c:v", "libx265", "-preset", "medium", "-crf", "18", "-tag:v", "hvc1",
        ],
    };
    args.extend(codec.iter().map(|arg| (*arg).to_owned()));
    // yuv420p needs even dimensions; crop a trailing odd row or column.
    args.extend(["-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2"].map(str::to_owned));
    args.extend(["-pix_fmt", "yuv420p", "-movflags", "+faststart"].map(str::to_owned));
    args
}

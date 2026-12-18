use developer_control::recorder::{
    Codec, Frame, PixelLayout, VideoSettings, ffmpeg_arguments, find_ffmpeg,
};
use std::path::{Path, PathBuf};

#[test]
fn recorder_callers_can_describe_a_frame_and_choose_the_encoder_output() {
    let _: fn() -> Result<PathBuf, String> = find_ffmpeg;
    let settings = VideoSettings {
        path: "final.mp4".into(),
        fps: 30,
        codec: Codec::H264,
    };
    let frame = Frame {
        index: 0,
        copies: 1,
        size: [2, 2],
        layout: PixelLayout::Rgba,
        data: [0; 16].into(),
    };
    let args = ffmpeg_arguments(
        &settings,
        frame.size,
        frame.layout,
        Path::new("pending.mp4"),
    );
    assert_eq!(args.last().unwrap(), "pending.mp4");
    assert!(args.iter().any(|arg| arg == "rgba"));
    assert!(args.iter().any(|arg| arg == "libx264"));
}

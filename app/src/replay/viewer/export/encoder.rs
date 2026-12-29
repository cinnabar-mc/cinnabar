use crossbeam_channel::{Receiver, Sender, bounded};
use launcher::replays::VideoOutput;
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use video_encode::{Codec, Encoder as VideoEncoder, PixelLayout, find_ffmpeg, raw_video_arguments};

pub(super) enum Progress {
    Written,
    Finished(Result<(), String>),
}

pub(super) struct Encoder {
    pub(super) frames: Sender<Result<Vec<u8>, String>>,
    pub(super) progress: Receiver<Progress>,
    process: Arc<Mutex<Child>>,
    pending: Option<tempfile::TempPath>,
    output: PathBuf,
}

impl Encoder {
    pub(super) fn start(directory: &Path, video: VideoOutput, count: u32) -> Result<Self, String> {
        let program = find_ffmpeg()?;
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        let pending = tempfile::Builder::new()
            .prefix(".encoding-")
            .suffix(".mp4")
            .tempfile_in(directory)
            .map_err(|error| error.to_string())?
            .into_temp_path();
        let suffix = pending
            .file_name()
            .expect("video staging file has a name")
            .to_string_lossy();
        let output = directory.join(suffix.replacen(".encoding-", "replay-", 1));
        let mut child = Command::new(program)
            .args(raw_video_arguments(
                VideoEncoder::Software,
                Codec::H264,
                video.fps,
                video.size,
                PixelLayout::Rgba,
            ))
            .arg(pending.as_os_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start FFmpeg: {error}"))?;
        let mut input = child.stdin.take().expect("piped FFmpeg stdin");
        let process = Arc::new(Mutex::new(child));
        let worker_process = Arc::clone(&process);
        let (frames, incoming) = bounded::<Result<Vec<u8>, String>>(1);
        let (report, progress) = bounded(1);
        let worker = thread::Builder::new()
            .name("replay-video".to_owned())
            .spawn(move || {
                let result = (|| {
                    for _ in 0..count {
                        let pixels = incoming
                            .recv()
                            .map_err(|_| "Video export was cancelled".to_owned())??;
                        input
                            .write_all(&pixels)
                            .map_err(|error| error.to_string())?;
                        report
                            .send(Progress::Written)
                            .map_err(|error| error.to_string())?;
                    }
                    drop(input);
                    let status = loop {
                        let status = worker_process
                            .lock()
                            .expect("replay encoder process")
                            .try_wait()
                            .map_err(|error| error.to_string())?;
                        if let Some(status) = status {
                            break status;
                        }
                        thread::park_timeout(Duration::from_millis(25));
                    };
                    if !status.success() {
                        return Err(format!("FFmpeg exited with {status}"));
                    }
                    Ok(())
                })();
                if result.is_err() {
                    let mut process = worker_process.lock().expect("replay encoder process");
                    let _ = process.kill();
                    let _ = process.wait();
                }
                let _ = report.send(Progress::Finished(result));
            });
        if let Err(error) = worker {
            let mut process = process.lock().expect("replay encoder process");
            let _ = process.kill();
            let _ = process.wait();
            return Err(error.to_string());
        }
        Ok(Self {
            frames,
            progress,
            process,
            pending: Some(pending),
            output,
        })
    }

    /// Moves the finished video from its staging file to its final name.
    pub(super) fn publish(&mut self) -> Result<PathBuf, String> {
        self.pending
            .take()
            .ok_or("The video was already published")?
            .persist_noclobber(&self.output)
            .map_err(|error| error.to_string())?;
        Ok(self.output.clone())
    }
}

impl Drop for Encoder {
    /// Stops FFmpeg before the staging file is deleted, so it cannot hold or recreate the file.
    fn drop(&mut self) {
        if let Ok(mut process) = self.process.lock() {
            let _ = process.kill();
            let _ = process.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_removes_the_staging_file_while_a_frame_capture_is_pending() {
        if find_ffmpeg().is_err() {
            eprintln!("missing fixture: FFmpeg");
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let encoder = Encoder::start(
            directory.path(),
            VideoOutput {
                size: [16, 16],
                fps: 30,
            },
            2,
        )
        .unwrap();
        let pending_capture = encoder.frames.clone();
        assert_eq!(directory.path().read_dir().unwrap().count(), 1);
        drop(encoder);
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
        drop(pending_capture);
    }
}

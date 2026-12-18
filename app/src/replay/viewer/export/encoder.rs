use super::FPS;
use crossbeam_channel::{Receiver, Sender, bounded};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
use video_encode::{Codec, PixelLayout, find_ffmpeg, raw_video_arguments};

pub(super) enum Progress {
    Written,
    Finished(Result<PathBuf, String>),
}

pub(super) struct Encoder {
    pub(super) frames: Sender<Result<Vec<u8>, String>>,
    pub(super) progress: Receiver<Progress>,
    process: Arc<Mutex<Process>>,
}

struct Process {
    child: Child,
    cancelled: bool,
}

impl Encoder {
    pub(super) fn start(directory: &Path, size: [u32; 2], count: u32) -> Result<Self, String> {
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
                Codec::H264,
                FPS,
                size,
                PixelLayout::Rgba,
            ))
            .arg(pending.as_os_str())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start FFmpeg: {error}"))?;
        let mut input = child.stdin.take().expect("piped FFmpeg stdin");
        let process = Arc::new(Mutex::new(Process {
            child,
            cancelled: false,
        }));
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
                            .child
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
                    let process = worker_process.lock().expect("replay encoder process");
                    if process.cancelled {
                        return Err("Video export was cancelled".into());
                    }
                    pending
                        .persist_noclobber(&output)
                        .map_err(|error| error.to_string())?;
                    Ok(output)
                })();
                if result.is_err() {
                    let mut process = worker_process.lock().expect("replay encoder process");
                    let _ = process.child.kill();
                    let _ = process.child.wait();
                }
                let _ = report.send(Progress::Finished(result));
            });
        if let Err(error) = worker {
            let mut process = process.lock().expect("replay encoder process");
            let _ = process.child.kill();
            let _ = process.child.wait();
            return Err(error.to_string());
        }
        Ok(Self {
            frames,
            progress,
            process,
        })
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Ok(mut process) = self.process.lock() {
            process.cancelled = true;
            let _ = process.child.kill();
        }
    }
}

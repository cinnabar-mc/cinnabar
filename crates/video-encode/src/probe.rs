//! Test-encodes hardware off the frame loop, never leaving FFmpeg running behind it.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{Codec, Encoder, EncoderChoice, probe_arguments};

/// Longest one test encode may take; working hardware needs about a tenth of a second.
const TIMEOUT: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(10);

/// An encoder being chosen. Dropping it kills the test encode and waits for it to be gone.
pub struct EncoderProbe {
    cancelled: Arc<AtomicBool>,
    worker: Option<JoinHandle<Encoder>>,
}

impl EncoderProbe {
    /// Tries each hardware encoder `choice` allows on one frame of `size`.
    pub fn start(
        ffmpeg: PathBuf,
        choice: EncoderChoice,
        codec: Codec,
        fps: u32,
        size: [u32; 2],
    ) -> Self {
        Self::spawn(move |cancelled| {
            select_encoder(&ffmpeg, choice, codec, fps, size, TIMEOUT, cancelled)
        })
    }

    fn spawn(choose: impl FnOnce(&AtomicBool) -> Encoder + Send + 'static) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        Self {
            cancelled,
            worker: Some(thread::spawn(move || choose(&flag))),
        }
    }

    /// The first encoder that worked, else software; `None` until the probe ends and after
    /// it has been taken.
    pub fn poll(&mut self) -> Option<Encoder> {
        self.worker
            .take_if(|worker| worker.is_finished())
            .map(|worker| worker.join().unwrap_or_default())
    }
}

impl Drop for EncoderProbe {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn select_encoder(
    ffmpeg: &Path,
    choice: EncoderChoice,
    codec: Codec,
    fps: u32,
    size: [u32; 2],
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Encoder {
    first_working(choice, |encoder| {
        let mut command = Command::new(ffmpeg);
        command.args(probe_arguments(encoder, codec, fps, size));
        succeeds_within(&mut command, timeout, cancelled)
    })
}

fn first_working(choice: EncoderChoice, mut works: impl FnMut(Encoder) -> bool) -> Encoder {
    choice
        .hardware()
        .iter()
        .copied()
        .find(|&encoder| works(encoder))
        .unwrap_or_default()
}

/// Whether `command` exits successfully in time; otherwise it is killed and reaped.
fn succeeds_within(command: &mut Command, timeout: Duration, cancelled: &AtomicBool) -> bool {
    if cancelled.load(Ordering::Acquire) {
        return false;
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if !cancelled.load(Ordering::Acquire) && Instant::now() < deadline => {
                thread::sleep(POLL);
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests;

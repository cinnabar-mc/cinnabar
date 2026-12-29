//! The ffmpeg child a recording streams into. Hardware can still fail after its probe, such as
//! when another program takes the last session, so its first frames are kept to start over.

use std::{
    io::{self, Write},
    process::{Child, ChildStdin, Command, Stdio},
};

use video_encode::Encoder;

/// Frames hardware must take before it is trusted; ffmpeg reports a failed start within two.
const REPLAY_FRAMES: usize = 8;
/// And at least this much, since pipes and ffmpeg's queues accept many small frames before the
/// encoder has seen one.
const MIN_REPLAY_BYTES: usize = 1 << 20;

/// Dropping it before [`EncoderInput::finish`] kills ffmpeg.
pub(super) struct EncoderInput<F> {
    command: F,
    encoder: Encoder,
    child: Child,
    stdin: Option<ChildStdin>,
    /// Every byte so far, while starting over in software is still possible.
    replay: Option<Vec<u8>>,
    replay_limit: usize,
}

impl<F: Fn(Encoder) -> Command> EncoderInput<F> {
    /// Runs `command`, which builds ffmpeg's command line for the encoder it is given.
    pub(super) fn start(encoder: Encoder, frame_bytes: usize, command: F) -> Result<Self, String> {
        let (child, stdin) =
            spawn(&command, encoder).map_err(|error| format!("start ffmpeg: {error}"))?;
        Ok(Self {
            command,
            encoder,
            child,
            stdin,
            replay: (encoder != Encoder::Software).then(Vec::new),
            replay_limit: (frame_bytes * REPLAY_FRAMES).max(MIN_REPLAY_BYTES),
        })
    }

    /// Ends the stream and waits for the file; returns the encoder that wrote it.
    pub(super) fn finish(mut self) -> Result<Encoder, String> {
        let mut status = self.close().map_err(|error| error.to_string())?;
        if !status.success() && self.replay.is_some() {
            self.start_over().map_err(|error| error.to_string())?;
            status = self.close().map_err(|error| error.to_string())?;
        }
        if !status.success() {
            return Err(format!("ffmpeg exited with {status}"));
        }
        Ok(self.encoder)
    }

    fn close(&mut self) -> io::Result<std::process::ExitStatus> {
        self.stdin = None;
        self.child.wait()
    }

    /// Replaces failed hardware with software and gives it every frame again.
    fn start_over(&mut self) -> io::Result<()> {
        let replay = self.replay.take().unwrap_or_default();
        self.close()?;
        self.encoder = Encoder::Software;
        (self.child, self.stdin) = spawn(&self.command, self.encoder)?;
        self.pipe()?.write_all(&replay)
    }

    fn pipe(&mut self) -> io::Result<&mut ChildStdin> {
        self.stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("ffmpeg stdin unavailable"))
    }
}

impl<F: Fn(Encoder) -> Command> Write for EncoderInput<F> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = match self.pipe()?.write(bytes) {
            Err(error) if error.kind() != io::ErrorKind::Interrupted && self.replay.is_some() => {
                self.start_over()?;
                self.pipe()?.write(bytes)?
            }
            outcome => outcome?,
        };
        if let Some(replay) = self.replay.as_mut() {
            replay.extend_from_slice(&bytes[..written]);
            if replay.len() > self.replay_limit {
                self.replay = None;
            }
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<F> Drop for EncoderInput<F> {
    fn drop(&mut self) {
        // Both are harmless once `finish` has reaped it.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn(
    command: &impl Fn(Encoder) -> Command,
    encoder: Encoder,
) -> io::Result<(Child, Option<ChildStdin>)> {
    let mut child = command(encoder)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdin = child.stdin.take();
    Ok((child, stdin))
}

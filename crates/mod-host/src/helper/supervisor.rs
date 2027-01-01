//! Prepares and launches helpers without holding the process lock during startup, and forwards
//! their stderr to the client's log.

use super::{
    Dispatch, MAX_DISPATCH_IPC, MAX_LOG_LINE_BYTES, MAX_LOG_LINES_PER_SECOND, MAX_REPLY_IPC,
    MAX_STARTUP_IPC, Reply, Start, read_frame, write_frame,
};
use anyhow::{Result, bail, ensure};
use server_experience::policy::*;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::{Duration, Instant},
};

/// How a helper process starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Launch {
    /// The developer helper: a cleared environment carrying only the developer switch.
    Developer,
    /// The restricted helper: contained before `exec` and locked down before it serves.
    Restricted,
    /// The same helper loop on a thread in this process, over in-memory pipes (Android
    /// cannot exec a helper binary); cancellation closes the pipes instead of killing.
    InProcess,
}

#[derive(Default)]
struct State {
    child: Option<Child>,
    /// The restricted child's containment, released only once the child has been reaped.
    containment: Option<super::restricted::Containment>,
    /// The in-process serve thread, joined on reap.
    thread: Option<std::thread::JoinHandle<()>>,
    /// A second handle to the client-to-guest pipe, dropped by `cancel` to hang up.
    pipe: Option<PipeWriter>,
    revoked: bool,
}

#[derive(Clone, Default)]
pub(super) struct Process(Arc<Mutex<State>>);

impl Process {
    /// Starts the supervisor and reports preparation, launch and IPC failures through polling.
    /// The helper's stderr goes to `log`, cut and rate-limited.
    pub(super) fn start(
        executable: Option<PathBuf>,
        launch: Launch,
        prepare: impl FnOnce() -> Result<Start> + Send + 'static,
        requests: mpsc::Receiver<Dispatch>,
        responses: mpsc::SyncSender<(Instant, Result<Reply>)>,
        log: mpsc::SyncSender<String>,
    ) -> Result<Self> {
        let process = Self::default();
        let worker = process.clone();
        std::thread::Builder::new()
            .name("experience-ipc".into())
            .spawn(move || {
                let startup = prepare().and_then(|startup| {
                    let (mut input, mut output, stderr) = worker.launch(executable, launch)?;
                    std::thread::Builder::new()
                        .name("experience-stderr".into())
                        .spawn(move || forward_stderr(stderr, &log))?;
                    write_frame(&mut input, &startup, MAX_STARTUP_IPC)?;
                    let reply = read_frame(&mut output, MAX_REPLY_IPC)?;
                    Ok((input, output, reply))
                });
                let (mut input, mut output, reply) = match startup {
                    Ok(startup) => startup,
                    Err(error) => {
                        let _ = responses.send((Instant::now(), Err(error)));
                        return;
                    }
                };
                // A failed start is the helper's last word.
                let started = matches!(reply, Reply::Committed { .. } | Reply::NotReady { .. });
                if responses.send((Instant::now(), Ok(reply))).is_err() || !started {
                    return;
                }
                while let Ok(request) = requests.recv() {
                    let result = write_frame(&mut input, &request, MAX_DISPATCH_IPC)
                        .and_then(|()| read_frame(&mut output, MAX_REPLY_IPC));
                    let failed = result.is_err();
                    if responses.send((Instant::now(), result)).is_err() || failed {
                        return;
                    }
                }
            })?;
        Ok(process)
    }

    /// Starts the helper loop on a thread in this process over in-memory pipes.
    fn launch_in_process(
        &self,
    ) -> Result<(
        Box<dyn Write + Send>,
        Box<dyn Read + Send>,
        Box<dyn Read + Send>,
    )> {
        ensure!(!self.0.lock().unwrap().revoked, "helper startup revoked");
        let (client_write, serve_read) = pipe_pair();
        let (serve_write, client_read) = pipe_pair();
        let thread = std::thread::Builder::new()
            .name("experience-guest".into())
            .spawn(move || {
                let _ = super::serve_over(serve_read, serve_write);
            })?;
        let mut state = self.0.lock().unwrap();
        if state.revoked {
            drop(state);
            drop(client_write);
            let _ = thread.join();
            bail!("helper startup revoked");
        }
        state.pipe = Some(client_write.clone());
        state.thread = Some(thread);
        Ok((
            Box::new(client_write) as Box<dyn Write + Send>,
            Box::new(client_read) as Box<dyn Read + Send>,
            Box::new(std::io::empty()) as Box<dyn Read + Send>,
        ))
    }

    /// Publishes a launched child only if cancellation has not revoked the pending helper.
    fn launch(
        &self,
        executable: Option<PathBuf>,
        launch: Launch,
    ) -> Result<(
        Box<dyn Write + Send>,
        Box<dyn Read + Send>,
        Box<dyn Read + Send>,
    )> {
        if launch == Launch::InProcess {
            return self.launch_in_process();
        }
        ensure!(!self.0.lock().unwrap().revoked, "helper startup revoked");
        let mut command =
            Command::new(executable.expect("process helpers carry their executable path"));
        #[cfg(all(windows, not(debug_assertions)))]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut containment = None;
        match launch {
            Launch::Developer => {
                command
                    .arg("server-helper")
                    .env_clear()
                    .env(DEVELOPER_ENV, "1");
                // The granted scope may name the developer loopback media origin, which
                // validates only with its CA variable present.
                if let Some(ca) = std::env::var_os(server_experience::fetch::DEVELOPER_MEDIA_CA_ENV)
                {
                    command.env(server_experience::fetch::DEVELOPER_MEDIA_CA_ENV, ca);
                }
            }
            Launch::Restricted => {
                command.arg(super::restricted::RESTRICTED_COMMAND);
                containment = Some(super::restricted::contain(&mut command)?);
            }
            Launch::InProcess => unreachable!("in-process helpers return above"),
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (Some(input), Some(output), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            let _ = child.wait();
            bail!("missing helper pipes");
        };
        let mut state = self.0.lock().unwrap();
        if state.revoked {
            drop(state);
            let _ = child.kill();
            let _ = child.wait();
            bail!("helper startup revoked");
        }
        state.child = Some(child);
        state.containment = containment;
        Ok((
            Box::new(input) as Box<dyn Write + Send>,
            Box::new(output) as Box<dyn Read + Send>,
            Box::new(stderr) as Box<dyn Read + Send>,
        ))
    }

    /// Cancels a pending launch or kills its published process without waiting for startup.
    pub(super) fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        state.revoked = true;
        // Dropping the held writer hangs up the in-process guest's input pipe.
        state.pipe.take();
        if let Some(child) = &mut state.child {
            let _ = child.kill();
        }
    }

    /// Takes the child under a short lock and waits for its exit on a separate thread, then
    /// releases its containment.
    pub(super) fn reap(&self) {
        let process = self.clone();
        let _ = std::thread::Builder::new()
            .name("experience-reap".into())
            .spawn(move || {
                // The containment drops at the end of this closure, after the child is reaped.
                let (child, _containment, thread) = {
                    let mut state = process.0.lock().unwrap();
                    (
                        state.child.take(),
                        state.containment.take(),
                        state.thread.take(),
                    )
                };
                if let Some(mut child) = child {
                    let _ = child.wait();
                }
                if let Some(thread) = thread {
                    let _ = thread.join();
                }
            });
    }
}

/// One direction of an in-memory byte pipe shared between supervisor and guest threads.
struct PipeShared {
    state: Mutex<PipeState>,
    ready: Condvar,
}

#[derive(Default)]
struct PipeState {
    buffer: VecDeque<u8>,
    writers: usize,
    closed: bool,
}

/// The writing end of a [`pipe_pair`]; dropping the last writer closes the pipe.
pub(super) struct PipeWriter {
    shared: Arc<PipeShared>,
}

/// The reading end of a [`pipe_pair`]; reads block until data or the last writer drops.
pub(super) struct PipeReader {
    shared: Arc<PipeShared>,
}

/// Creates a connected writer/reader pair with an unbounded buffer: IPC frames are
/// length-bounded by the supervisor's frame limits, so writers never block.
fn pipe_pair() -> (PipeWriter, PipeReader) {
    let shared = Arc::new(PipeShared {
        state: Mutex::new(PipeState {
            buffer: VecDeque::new(),
            writers: 1,
            closed: false,
        }),
        ready: Condvar::new(),
    });
    (
        PipeWriter {
            shared: Arc::clone(&shared),
        },
        PipeReader { shared },
    )
}

impl Clone for PipeWriter {
    fn clone(&self) -> Self {
        self.shared.state.lock().unwrap().writers += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().unwrap();
        state.writers -= 1;
        if state.writers == 0 {
            state.closed = true;
            self.shared.ready.notify_all();
        }
    }
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut state = self.shared.state.lock().unwrap();
        if state.closed {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        state.buffer.extend(buf.iter().copied());
        drop(state);
        self.shared.ready.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut state = self.shared.state.lock().unwrap();
        loop {
            if !state.buffer.is_empty() {
                let count = state.buffer.len().min(buf.len());
                for slot in &mut buf[..count] {
                    *slot = state.buffer.pop_front().expect("counted bytes");
                }
                return Ok(count);
            }
            if state.closed {
                return Ok(0);
            }
            state = self.shared.ready.wait(state).unwrap();
        }
    }
}

/// Sends each line of a helper's stderr to `lines` until it ends: each cut to
/// [`MAX_LOG_LINE_BYTES`], at most [`MAX_LOG_LINES_PER_SECOND`] a second, the others counted in a
/// line of their own. A full channel drops the line.
pub(super) fn forward_stderr(stderr: impl Read, lines: &mpsc::SyncSender<String>) {
    let mut reader = BufReader::new(stderr);
    let mut window = Instant::now();
    let (mut sent, mut dropped) = (0, 0);
    let summary = |dropped: usize| format!("{dropped} more helper stderr lines dropped");
    loop {
        let mut line = Vec::new();
        let limit = MAX_LOG_LINE_BYTES as u64 + 1;
        match (&mut reader).take(limit).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.last() != Some(&b'\n') && line.len() > MAX_LOG_LINE_BYTES {
            skip_line(&mut reader);
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        let mut text = String::from_utf8_lossy(&line).into_owned();
        text.truncate(text.floor_char_boundary(MAX_LOG_LINE_BYTES));
        if window.elapsed() >= Duration::from_secs(1) {
            if dropped > 0 {
                let _ = lines.try_send(summary(dropped));
            }
            (window, sent, dropped) = (Instant::now(), 0, 0);
        }
        if sent < MAX_LOG_LINES_PER_SECOND {
            let _ = lines.try_send(text);
            sent += 1;
        } else {
            dropped += 1;
        }
    }
    if dropped > 0 {
        let _ = lines.try_send(summary(dropped));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    /// Bytes round-trip, and the reader sees EOF only once every writer clone drops.
    #[test]
    fn pipe_delivers_until_the_last_writer_drops() {
        let (mut writer, mut reader) = pipe_pair();
        let mut clone = writer.clone();
        writer.write_all(b"hello").unwrap();
        let mut buf = [0u8; 5];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hello");
        drop(writer);
        clone.write_all(b"lo").unwrap();
        let mut rest = Vec::new();
        let reading = std::thread::spawn(move || {
            reader.read_to_end(&mut rest).unwrap();
            rest
        });
        drop(clone);
        assert_eq!(reading.join().unwrap(), b"lo");
    }
}

/// Reads past the rest of the current line.
fn skip_line(reader: &mut impl BufRead) {
    let mut rest = Vec::new();
    loop {
        rest.clear();
        match reader.take(4096).read_until(b'\n', &mut rest) {
            Ok(0) | Err(_) => return,
            Ok(_) if rest.last() == Some(&b'\n') => return,
            Ok(_) => {}
        }
    }
}

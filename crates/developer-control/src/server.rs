//! The loopback listener: authenticates each request line and queues it for the game loop.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};

use crate::{
    endpoint::{Endpoint, random_token, token_matches},
    protocol::{Command, Request},
};

/// Longest accepted request line; commands are small JSON objects.
const MAX_LINE_BYTES: usize = 1 << 20;

/// One authenticated command awaiting the game loop's reply.
pub struct Pending {
    pub command: Command,
    pub reply: Reply,
}

/// Answers one request; dropping it unanswered tells the caller the command was dropped.
pub struct Reply(Sender<Result<Value, String>>, Option<Receiver<()>>);

impl Reply {
    /// A reply and the receiver its outcome arrives on, for callers outside a connection.
    pub fn channel() -> (Self, Receiver<Result<Value, String>>) {
        let (sender, receiver) = crossbeam_channel::bounded(1);
        (Self(sender, None), receiver)
    }

    pub fn send(self, outcome: Result<Value, String>) {
        if self.0.send(outcome).is_ok()
            && let Some(written) = self.1
        {
            let _ = written.recv_timeout(std::time::Duration::from_secs(1));
        }
    }
}

/// Owns the listener thread and the endpoint file, which it removes on drop.
pub struct ControlServer {
    endpoint_path: PathBuf,
    pending: Receiver<Pending>,
    _listener: listener::ListenerWorker,
}

mod listener;

impl ControlServer {
    /// Binds 127.0.0.1 on an OS-chosen port and publishes a fresh token at `endpoint_path`.
    pub fn start(endpoint_path: &Path) -> io::Result<Self> {
        Self::start_with(endpoint_path, |job| {
            thread::Builder::new()
                .name("developer-control".into())
                .spawn(job)
        })
    }

    /// Publishes only after the listener worker owns a wakeable shutdown path.
    fn start_with(
        endpoint_path: &Path,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<thread::JoinHandle<()>>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let token: Arc<str> = random_token().into();
        let (sender, pending) = crossbeam_channel::unbounded();
        let worker = listener::ListenerWorker::start(listener, Arc::clone(&token), sender, spawn)?;
        Endpoint {
            port,
            token: token.to_string(),
            pid: std::process::id(),
        }
        .write(endpoint_path)?;
        Ok(Self {
            endpoint_path: endpoint_path.to_owned(),
            pending,
            _listener: worker,
        })
    }

    /// Commands received since the last drain, in arrival order.
    pub fn drain(&self) -> impl Iterator<Item = Pending> + '_ {
        self.pending.try_iter()
    }
}

impl Drop for ControlServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.endpoint_path);
    }
}

fn is_loopback(peer: &SocketAddr) -> bool {
    peer.ip().is_loopback()
}

fn serve(stream: TcpStream, token: &str, sender: &Sender<Pending>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_LINE_BYTES as u64 + 1)
            .read_line(&mut line)
        {
            Ok(0) | Err(_) => return,
            Ok(read) if read > MAX_LINE_BYTES => {
                let _ = respond(&mut writer, &Value::Null, Err("request too long".into()));
                return;
            }
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let mut written = None;
        let (id, outcome, close) = handle_line(&line, token, sender, &mut written);
        if respond(&mut writer, &id, outcome).is_err() || close {
            return;
        }
        if let Some(sent) = written {
            let _ = sent.send(());
        }
    }
}

/// The request id, its outcome, and whether to drop the connection.
pub(crate) fn handle_line(
    line: &str,
    token: &str,
    sender: &Sender<Pending>,
    written: &mut Option<Sender<()>>,
) -> (Value, Result<Value, String>, bool) {
    let request = match Request::parse(line) {
        Ok(request) => request,
        Err(error) => return (error.id, Err(error.message), error.unauthenticated),
    };
    if !token_matches(token, &request.token) {
        return (request.id, Err("unauthorized".into()), true);
    }
    let id = request.id.clone();
    let command = match request.command() {
        Ok(command) => command,
        Err(message) => return (id, Err(message), false),
    };
    let (mut reply, outcome) = Reply::channel();
    if matches!(command, Command::Quit) {
        let (sent, received) = crossbeam_channel::bounded(1);
        *written = Some(sent);
        reply.1 = Some(received);
    }
    if sender.send(Pending { command, reply }).is_err() {
        return (id, Err("client is shutting down".into()), true);
    }
    let outcome = outcome
        .recv()
        .unwrap_or_else(|_| Err("client dropped the command".into()));
    (id, outcome, false)
}

fn respond(writer: &mut TcpStream, id: &Value, outcome: Result<Value, String>) -> io::Result<()> {
    let reply = match outcome {
        Ok(result) => json!({ "id": id, "ok": true, "result": result }),
        Err(error) => json!({ "id": id, "ok": false, "error": error }),
    };
    writeln!(writer, "{reply}")?;
    writer.flush()
}

#[cfg(test)]
mod tests;

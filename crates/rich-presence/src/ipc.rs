pub(crate) mod codec;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub(crate) mod windows;

use std::{
    collections::HashSet,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use serde_json::{Value, json};

use self::codec::{
    FrameReader, OP_CLOSE, OP_FRAME, OP_PING, OP_PONG, Transport, encode_frame, send_json,
};
use crate::{JoinRequest, join, launch};

const CONNECT_RETRY_DELAY: Duration = Duration::from_secs(3);
const CONNECTED_POLL_INTERVAL: Duration = Duration::from_millis(100);
const ACTIVITY_RATE_LIMIT: Duration = Duration::from_secs(4);

#[cfg(unix)]
use self::unix as platform;
#[cfg(windows)]
use self::windows as platform;

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::codec::Transport;
    use std::io;
    pub(crate) struct PlatformTransport;
    impl Transport for PlatformTransport {
        fn try_read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Ok(0)
        }
        fn write_all(&mut self, _: &[u8]) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Discord IPC unsupported",
            ))
        }
    }
    pub(crate) fn connect_first_ready(_: u64, _: &str) -> io::Result<PlatformTransport> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Discord IPC unsupported",
        ))
    }
}
use self::platform::PlatformTransport;

pub(crate) enum WorkerMessage {
    SetActivity(Value),
    Reply { user_id: u64, accept: bool },
    Shutdown,
}

pub(crate) struct WorkerShared {
    pub application_id: u64,
    pub connection: Arc<AtomicU64>,
    pub joins_enabled: Arc<AtomicBool>,
    pub joins: Sender<String>,
    pub requests: Sender<JoinRequest>,
}

pub(crate) fn run_worker(shared: WorkerShared, commands: Receiver<WorkerMessage>) {
    if let Err(error) = launch::register(shared.application_id) {
        tracing::warn!(%error, "discord invites cannot start the game while it is closed");
    }

    let mut state = WorkerState {
        shared,
        transport: None,
        reader: FrameReader::default(),
        desired_activity: None,
        dirty_activity: false,
        last_activity_sent: None,
        nonce_seq: 1,
        subscribe_nonces: HashSet::new(),
        unreachable_logged: false,
    };
    loop {
        if state.transport.is_none() {
            if !state.connect(&commands) {
                return;
            }
            continue;
        }

        if let Err(err) = state.pump_incoming() {
            tracing::info!(error = %err, "discord IPC disconnected; retrying");
            state.transport = None;
            continue;
        }

        if state.dirty_activity
            && state
                .last_activity_sent
                .is_none_or(|sent| sent.elapsed() >= ACTIVITY_RATE_LIMIT)
            && let Err(err) = state.flush_activity()
        {
            tracing::info!(error = %err, "discord IPC activity write failed; reconnecting");
            state.transport = None;
            continue;
        }

        if !state.drain_messages(&commands, CONNECTED_POLL_INTERVAL) {
            return;
        }
    }
}

struct WorkerState {
    shared: WorkerShared,
    transport: Option<PlatformTransport>,
    reader: FrameReader,
    desired_activity: Option<Value>,
    dirty_activity: bool,
    last_activity_sent: Option<Instant>,
    nonce_seq: u64,
    subscribe_nonces: HashSet<String>,
    unreachable_logged: bool,
}

impl WorkerState {
    fn next_nonce(&mut self) -> String {
        let id = self.nonce_seq;
        self.nonce_seq += 1;
        format!("cinnabar-{id}")
    }

    fn connect(&mut self, commands: &Receiver<WorkerMessage>) -> bool {
        let nonce = self.next_nonce();
        let mut transport = match platform::connect_first_ready(self.shared.application_id, &nonce)
        {
            Ok(transport) => transport,
            Err(err) => {
                if !self.unreachable_logged {
                    self.unreachable_logged = true;
                    tracing::info!(error = %err, "discord is not reachable; rich presence connects when it starts");
                }
                return self.drain_messages(commands, CONNECT_RETRY_DELAY);
            }
        };
        self.unreachable_logged = false;
        self.subscribe_nonces.clear();
        self.reader = FrameReader::default();
        self.last_activity_sent = None;
        self.dirty_activity |= self.desired_activity.is_some();
        for evt in ["ACTIVITY_JOIN", "ACTIVITY_JOIN_REQUEST"] {
            let sub_nonce = self.next_nonce();
            let payload = json!({"cmd": "SUBSCRIBE", "evt": evt, "args": {}, "nonce": sub_nonce});
            if send_json(&mut transport, OP_FRAME, &payload).is_ok() {
                self.subscribe_nonces.insert(sub_nonce);
            }
        }
        self.transport = Some(transport);
        self.shared.connection.fetch_add(1, Ordering::Relaxed);
        if self.dirty_activity
            && let Err(err) = self.flush_activity()
        {
            tracing::info!(error = %err, "discord IPC initial activity write failed");
            self.transport = None;
        }
        true
    }

    fn drain_messages(&mut self, commands: &Receiver<WorkerMessage>, wait: Duration) -> bool {
        let deadline = Instant::now() + wait;
        while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
            match commands.recv_timeout(remaining) {
                Ok(msg) => {
                    if !self.handle_message(msg) {
                        return false;
                    }
                    while let Ok(queued) = commands.try_recv() {
                        if !self.handle_message(queued) {
                            return false;
                        }
                    }
                    if self.transport.is_some() {
                        return true;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return false,
                Err(RecvTimeoutError::Timeout) => return true,
            }
        }
        true
    }

    fn handle_message(&mut self, msg: WorkerMessage) -> bool {
        match msg {
            WorkerMessage::SetActivity(activity) => {
                self.desired_activity = Some(activity);
                self.dirty_activity = true;
                true
            }
            WorkerMessage::Reply { user_id, accept } => {
                let cmd = if accept {
                    "SEND_ACTIVITY_JOIN_INVITE"
                } else {
                    "CLOSE_ACTIVITY_REQUEST"
                };
                let nonce = self.next_nonce();
                let payload =
                    json!({"cmd": cmd, "args": {"user_id": user_id.to_string()}, "nonce": nonce});
                if let Some(transport) = self.transport.as_mut()
                    && let Err(err) = send_json(transport, OP_FRAME, &payload)
                {
                    tracing::debug!(error = %err, "discord command failed");
                }
                true
            }
            WorkerMessage::Shutdown => {
                if let Some(mut transport) = self.transport.take() {
                    let _ = send_json(&mut transport, OP_CLOSE, &json!({}));
                }
                false
            }
        }
    }

    fn flush_activity(&mut self) -> io::Result<()> {
        let Some(activity) = self.desired_activity.clone() else {
            self.dirty_activity = false;
            return Ok(());
        };
        let nonce = self.next_nonce();
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": {"pid": std::process::id(), "activity": activity},
            "nonce": nonce,
        });
        let Some(transport) = self.transport.as_mut() else {
            return Ok(());
        };
        send_json(transport, OP_FRAME, &payload)?;
        self.dirty_activity = false;
        self.last_activity_sent = Some(Instant::now());
        Ok(())
    }

    fn pump_incoming(&mut self) -> io::Result<()> {
        while let Some(transport) = self.transport.as_mut()
            && let Some((opcode, payload)) = self.reader.try_read_frame(transport)?
        {
            match opcode {
                OP_PING => transport.write_all(&encode_frame(OP_PONG, &payload)?)?,
                OP_PONG => {}
                OP_CLOSE => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionReset,
                        format!("Discord closed IPC connection: {payload}"),
                    ));
                }
                OP_FRAME => self.handle_frame(&payload),
                _ => {}
            }
        }
        Ok(())
    }

    fn handle_frame(&mut self, raw: &str) {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        let evt = value.get("evt").and_then(Value::as_str);
        let nonce = value.get("nonce").and_then(Value::as_str);
        let joins_enabled = self.shared.joins_enabled.load(Ordering::Relaxed);
        match evt {
            Some("ERROR") => {
                let data = value.get("data").unwrap_or(&value);
                let code = data.get("code").and_then(Value::as_u64);
                let message = data.get("message").and_then(Value::as_str).unwrap_or("");
                if nonce.is_some_and(|n| self.subscribe_nonces.remove(n)) {
                    tracing::debug!(?code, %message, "discord ignored event subscription");
                } else {
                    tracing::warn!(?code, %message, "discord rich presence rejected command");
                }
            }
            Some("ACTIVITY_JOIN") if joins_enabled => {
                if let Some(addr) = value
                    .pointer("/data/secret")
                    .and_then(Value::as_str)
                    .and_then(join::join_address)
                {
                    let _ = self.shared.joins.send(addr.to_owned());
                }
            }
            Some("ACTIVITY_JOIN_REQUEST") if joins_enabled => {
                let user = value.pointer("/data/user");
                if let Some(uid) = user.and_then(|u| u.get("id")?.as_str()?.parse().ok()) {
                    let name = user
                        .and_then(|u| u.get("username")?.as_str())
                        .unwrap_or_default()
                        .to_owned();
                    let _ = self
                        .shared
                        .requests
                        .send(JoinRequest { user_id: uid, name });
                }
            }
            _ => {}
        }
    }
}

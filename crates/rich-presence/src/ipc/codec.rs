use std::{
    io,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

pub(crate) const OP_HANDSHAKE: u32 = 0;
pub(crate) const OP_FRAME: u32 = 1;
pub(crate) const OP_CLOSE: u32 = 2;
pub(crate) const OP_PING: u32 = 3;
pub(crate) const OP_PONG: u32 = 4;

const MAX_FRAME_LEN: usize = 256 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) trait Transport {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;
}

/// Incremental frame decoder keeping partial headers and payloads across `WouldBlock` reads.
#[derive(Default)]
pub(crate) struct FrameReader {
    header: [u8; 8],
    header_len: usize,
    expected: Option<(u32, usize)>,
    payload: Vec<u8>,
}

fn invalid(msg: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

fn refused(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionRefused, msg)
}

fn read_some(
    transport: &mut impl Transport,
    buf: &mut [u8],
    eof_msg: &str,
) -> io::Result<Option<usize>> {
    match transport.try_read(buf) {
        Ok(0) => Err(io::Error::new(io::ErrorKind::UnexpectedEof, eof_msg)),
        Ok(n) => Ok(Some(n)),
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(err) => Err(err),
    }
}

impl FrameReader {
    pub(crate) fn try_read_frame<T: Transport>(
        &mut self,
        transport: &mut T,
    ) -> io::Result<Option<(u32, String)>> {
        while self.expected.is_none() {
            let Some(n) = read_some(
                transport,
                &mut self.header[self.header_len..],
                "Discord IPC closed while reading frame header",
            )?
            else {
                return Ok(None);
            };
            self.header_len += n;
            if self.header_len == self.header.len() {
                let opcode = u32::from_le_bytes(self.header[0..4].try_into().unwrap_or([0; 4]));
                let len =
                    u32::from_le_bytes(self.header[4..8].try_into().unwrap_or([0; 4])) as usize;
                if len > MAX_FRAME_LEN {
                    return Err(invalid(format!(
                        "Discord IPC frame exceeds {MAX_FRAME_LEN} bytes: {len}"
                    )));
                }
                self.payload.clear();
                self.payload.reserve(len);
                self.expected = Some((opcode, len));
            }
        }

        let (opcode, expected_len) = self.expected.unwrap_or((OP_FRAME, 0));
        let mut chunk = [0_u8; 4096];
        while self.payload.len() < expected_len {
            let need = (expected_len - self.payload.len()).min(chunk.len());
            let Some(n) = read_some(
                transport,
                &mut chunk[..need],
                "Discord IPC closed while reading frame payload",
            )?
            else {
                return Ok(None);
            };
            self.payload.extend_from_slice(&chunk[..n]);
        }

        let raw = std::mem::take(&mut self.payload);
        self.header_len = 0;
        self.expected = None;
        Ok(Some((opcode, String::from_utf8(raw).map_err(invalid)?)))
    }
}

pub(crate) fn encode_frame(opcode: u32, payload: &str) -> io::Result<Vec<u8>> {
    let bytes = payload.as_bytes();
    if bytes.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Discord IPC payload too large",
        ));
    }
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(out)
}

pub(crate) fn send_json<T: Transport>(
    transport: &mut T,
    opcode: u32,
    value: &Value,
) -> io::Result<()> {
    let payload = serde_json::to_string(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let frame = encode_frame(opcode, &payload)?;
    transport.write_all(&frame)
}

pub(crate) fn perform_handshake<T: Transport>(
    transport: &mut T,
    app_id: u64,
    nonce: &str,
) -> io::Result<()> {
    send_json(
        transport,
        OP_HANDSHAKE,
        &json!({ "v": 1, "client_id": app_id.to_string(), "nonce": nonce }),
    )?;
    let mut reader = FrameReader::default();
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        match reader.try_read_frame(transport)? {
            Some((OP_PING, payload)) => transport.write_all(&encode_frame(OP_PONG, &payload)?)?,
            Some((OP_CLOSE, payload)) => {
                return Err(refused(format!("Discord closed IPC handshake: {payload}")));
            }
            Some((OP_FRAME, payload)) => {
                let parsed: Value = serde_json::from_str(&payload).map_err(invalid)?;
                if parsed.get("evt").and_then(Value::as_str) == Some("ERROR") {
                    return Err(refused(format!(
                        "Discord rejected IPC handshake: {payload}"
                    )));
                }
                return Ok(());
            }
            Some((op, _)) => {
                return Err(invalid(format!(
                    "unexpected Discord IPC handshake opcode {op}"
                )));
            }
            None if Instant::now() >= deadline => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Discord IPC handshake timed out",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// Opens the first reachable IPC endpoint from `candidates` that completes a READY handshake.
pub(crate) fn connect_candidates<T: Transport>(
    candidates: impl IntoIterator<Item = std::path::PathBuf>,
    open: fn(&std::path::Path) -> io::Result<T>,
    is_absent: fn(&io::Error) -> bool,
    empty_err: &'static str,
    app_id: u64,
    nonce: &str,
) -> io::Result<T> {
    let mut last_err = io::Error::new(io::ErrorKind::NotFound, empty_err);
    for path in candidates {
        let mut transport = match open(&path) {
            Ok(transport) => transport,
            Err(err) => {
                if !is_absent(&err) {
                    last_err = err;
                }
                continue;
            }
        };
        match perform_handshake(&mut transport, app_id, nonce) {
            Ok(()) => {
                tracing::debug!(path = %path.display(), "connected to Discord IPC");
                return Ok(transport);
            }
            Err(err) => {
                tracing::debug!(path = %path.display(), error = %err, "Discord IPC handshake failed");
                last_err = err;
            }
        }
    }
    Err(last_err)
}

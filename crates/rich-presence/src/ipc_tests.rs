use std::{collections::VecDeque, io};

use crate::ipc::codec::{
    FrameReader, OP_CLOSE, OP_FRAME, OP_HANDSHAKE, OP_PING, OP_PONG, Transport, encode_frame,
    perform_handshake,
};

struct ChunkedTransport {
    reads: VecDeque<io::Result<Vec<u8>>>,
    written: Vec<u8>,
}

impl ChunkedTransport {
    fn new(chunks: impl IntoIterator<Item = io::Result<Vec<u8>>>) -> Self {
        Self {
            reads: chunks.into_iter().collect(),
            written: Vec::new(),
        }
    }
}

impl Transport for ChunkedTransport {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.reads.front_mut() {
            Some(Ok(chunk)) => {
                let n = buf.len().min(chunk.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                chunk.drain(..n);
                if chunk.is_empty() {
                    self.reads.pop_front();
                }
                Ok(n)
            }
            Some(Err(_)) => Err(self
                .reads
                .pop_front()
                .expect("front existed")
                .expect_err("was Err")),
            None => Err(io::Error::from(io::ErrorKind::WouldBlock)),
        }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.written.extend_from_slice(buf);
        Ok(())
    }
}

fn would_block() -> io::Result<Vec<u8>> {
    Err(io::Error::from(io::ErrorKind::WouldBlock))
}

#[test]
fn frame_reader_preserves_partial_header_and_payload_across_would_block() {
    let body = r#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#;
    let encoded = encode_frame(OP_FRAME, body).unwrap();
    let mut transport = ChunkedTransport::new([
        Ok(encoded[0..3].to_vec()),
        would_block(),
        Ok(encoded[3..8].to_vec()),
        would_block(),
        Ok(encoded[8..18].to_vec()),
        would_block(),
        Ok(encoded[18..].to_vec()),
    ]);
    let mut reader = FrameReader::default();

    assert_eq!(reader.try_read_frame(&mut transport).unwrap(), None);
    assert_eq!(reader.try_read_frame(&mut transport).unwrap(), None);
    assert_eq!(reader.try_read_frame(&mut transport).unwrap(), None);
    let frame = reader.try_read_frame(&mut transport).unwrap();
    assert_eq!(frame, Some((OP_FRAME, body.to_owned())));
}

#[test]
fn perform_handshake_replies_to_ping_and_accepts_ready() {
    let ping = encode_frame(OP_PING, "hello").unwrap();
    let ready = encode_frame(OP_FRAME, r#"{"cmd":"DISPATCH","evt":"READY"}"#).unwrap();
    let mut transport = ChunkedTransport::new([Ok(ping), would_block(), Ok(ready)]);

    perform_handshake(&mut transport, 123456, "nonce-1").unwrap();

    let mut out = ChunkedTransport::new([Ok(transport.written)]);
    let mut reader = FrameReader::default();
    let (op1, hs) = reader.try_read_frame(&mut out).unwrap().unwrap();
    assert_eq!(op1, OP_HANDSHAKE);
    let parsed: serde_json::Value = serde_json::from_str(&hs).unwrap();
    assert_eq!(parsed["client_id"], "123456");
    assert_eq!(parsed["v"], 1);
    let (op2, pong) = reader.try_read_frame(&mut out).unwrap().unwrap();
    assert_eq!(op2, OP_PONG);
    assert_eq!(pong, "hello");
}

#[test]
fn perform_handshake_rejects_error_or_close() {
    let err_frame = encode_frame(
        OP_FRAME,
        r#"{"evt":"ERROR","data":{"code":4000,"message":"Invalid Client ID"}}"#,
    )
    .unwrap();
    let mut err_transport = ChunkedTransport::new([Ok(err_frame)]);
    let err = perform_handshake(&mut err_transport, 99, "n1").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);

    let close_frame = encode_frame(OP_CLOSE, r#"{"code":4000,"message":"closed"}"#).unwrap();
    let mut close_transport = ChunkedTransport::new([Ok(close_frame)]);
    let err = perform_handshake(&mut close_transport, 99, "n2").unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionRefused);
}

#[cfg(windows)]
#[test]
fn windows_named_pipe_handles_split_frames() {
    use std::{
        fs::File,
        io::{Read, Write},
        os::windows::io::{AsRawHandle, FromRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::INVALID_HANDLE_VALUE,
        Storage::FileSystem::PIPE_ACCESS_DUPLEX,
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
    };

    let pipe_name = format!(r"\\.\pipe\cinnabar-test-rpc-{}", std::process::id());
    let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();

    // SAFETY: `wide` is NUL-terminated UTF-16 and no security descriptor pointer is provided.
    let server_handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            1,
            64 * 1024,
            64 * 1024,
            250,
            ptr::null(),
        )
    };
    assert_ne!(server_handle, INVALID_HANDLE_VALUE);
    // SAFETY: `server_handle` was just created and is uniquely owned by `pipe`.
    let mut pipe = unsafe { File::from_raw_handle(server_handle) };

    let server = std::thread::spawn(move || {
        // SAFETY: `pipe` holds the valid named pipe handle created above and `overlapped` is null.
        let connected = unsafe { ConnectNamedPipe(pipe.as_raw_handle(), ptr::null_mut()) };
        if connected == 0 && std::io::Error::last_os_error().raw_os_error() != Some(535) {
            panic!(
                "ConnectNamedPipe failed: {:?}",
                std::io::Error::last_os_error()
            );
        }
        let mut header = [0_u8; 8];
        pipe.read_exact(&mut header).unwrap();
        let len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
        let mut body = vec![0_u8; len];
        pipe.read_exact(&mut body).unwrap();

        let ready = encode_frame(OP_FRAME, r#"{"cmd":"DISPATCH","evt":"READY"}"#).unwrap();
        pipe.write_all(&ready[..8]).unwrap();
        pipe.flush().unwrap();
        std::thread::yield_now();
        pipe.write_all(&ready[8..]).unwrap();
        pipe.flush().unwrap();
    });

    let mut client =
        crate::ipc::windows::PlatformTransport::open_path(std::path::Path::new(&pipe_name))
            .unwrap();
    perform_handshake(&mut client, 42, "win-nonce").unwrap();
    server.join().unwrap();
}

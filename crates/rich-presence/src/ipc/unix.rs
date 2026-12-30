use std::{
    collections::HashSet,
    env,
    io::{self, Read, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use super::codec::{Transport, connect_candidates};

const SOCKET_SLOTS: u8 = 10;
const UNIX_IO_TIMEOUT: Duration = Duration::from_secs(16);
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) struct PlatformTransport {
    stream: UnixStream,
}

impl PlatformTransport {
    fn open_path(path: &Path) -> io::Result<Self> {
        let stream = UnixStream::connect(path)?;
        stream.set_nonblocking(true)?;
        stream.set_read_timeout(Some(UNIX_IO_TIMEOUT))?;
        stream.set_write_timeout(Some(UNIX_IO_TIMEOUT))?;
        Ok(Self { stream })
    }
}

impl Transport for PlatformTransport {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        let mut offset = 0;
        let deadline = Instant::now() + WRITE_TIMEOUT;
        while offset < buf.len() {
            match self.stream.write(&buf[offset..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "Discord IPC Unix socket closed during write",
                    ));
                }
                Ok(n) => offset += n,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "Discord IPC Unix socket write timed out",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(err) => return Err(err),
            }
        }
        Ok(())
    }
}

pub(crate) fn connect_first_ready(app_id: u64, nonce: &str) -> io::Result<PlatformTransport> {
    const SUBDIRS: [&str; 4] = [
        "",
        "app/com.discordapp.Discord",
        "snap.discord",
        "snap.discord-canary",
    ];
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for root in [
        env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        env::var_os("TMPDIR").map(PathBuf::from),
        Some(env::temp_dir()),
        Some(PathBuf::from("/tmp")),
    ]
    .into_iter()
    .flatten()
    {
        if !seen.insert(root.clone()) {
            continue;
        }
        for slot in 0..SOCKET_SLOTS {
            let name = format!("discord-ipc-{slot}");
            for sub in SUBDIRS {
                candidates.push(if sub.is_empty() {
                    root.join(&name)
                } else {
                    root.join(sub).join(&name)
                });
            }
        }
    }
    connect_candidates(
        candidates,
        PlatformTransport::open_path,
        |err| err.kind() == io::ErrorKind::NotFound,
        "no Discord IPC socket available",
        app_id,
        nonce,
    )
}

use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::ffi::OsStrExt,
    os::windows::io::{AsRawHandle, FromRawHandle, RawHandle},
    path::{Path, PathBuf},
    ptr,
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ,
        GENERIC_WRITE, GetLastError, INVALID_HANDLE_VALUE,
    },
    Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING},
    System::Pipes::{PeekNamedPipe, WaitNamedPipeW},
};

use super::codec::{Transport, connect_candidates};

const PIPE_SLOTS: u8 = 10;
const PIPE_BUSY_WAIT_MS: u32 = 250;

pub(crate) struct PlatformTransport {
    file: File,
}

impl PlatformTransport {
    pub(crate) fn open_path(path: &Path) -> io::Result<Self> {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut handle = open_raw(&wide);
        if handle == INVALID_HANDLE_VALUE {
            // SAFETY: Thread-local Win32 error query immediately after `CreateFileW` failure.
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                // SAFETY: `wide` is NUL-terminated UTF-16 and lives for the duration of the wait.
                let waited = unsafe { WaitNamedPipeW(wide.as_ptr(), PIPE_BUSY_WAIT_MS) };
                if waited != 0 {
                    handle = open_raw(&wide);
                }
            }
            if handle == INVALID_HANDLE_VALUE {
                // SAFETY: Thread-local Win32 error query after the final open attempt failed.
                let final_err = unsafe { GetLastError() };
                #[allow(clippy::cast_possible_wrap)]
                return Err(io::Error::from_raw_os_error(final_err as i32));
            }
        }
        // SAFETY: `CreateFileW` just returned a newly opened valid handle not equal to
        // `INVALID_HANDLE_VALUE`, and this `File` owns it exclusively without `try_clone()`.
        let file = unsafe { File::from_raw_handle(handle as RawHandle) };
        Ok(Self { file })
    }
}

fn open_raw(wide: &[u16]) -> *mut core::ffi::c_void {
    // SAFETY: `wide` is NUL-terminated UTF-16 and all other pointer arguments are null.
    unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    }
}

impl Transport for PlatformTransport {
    fn try_read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut available: u32 = 0;
        // SAFETY: `self.file` holds an open pipe handle and `available` is a valid stack out-param.
        let ok = unsafe {
            PeekNamedPipe(
                self.file.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &raw mut available,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            // SAFETY: Thread-local Win32 error query immediately after `PeekNamedPipe` failure.
            let err = unsafe { GetLastError() };
            if matches!(
                err,
                ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED | ERROR_NO_DATA
            ) {
                return Ok(0);
            }
            #[allow(clippy::cast_possible_wrap)]
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        if available == 0 {
            return Err(io::Error::from(io::ErrorKind::WouldBlock));
        }
        let max_read = buf.len().min(available as usize);
        if max_read == 0 {
            return Ok(0);
        }
        self.file.read(&mut buf[..max_read])
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.file.write_all(buf)?;
        self.file.flush()
    }
}

pub(crate) fn connect_first_ready(app_id: u64, nonce: &str) -> io::Result<PlatformTransport> {
    let candidates =
        (0..PIPE_SLOTS).map(|slot| PathBuf::from(format!(r"\\.\pipe\discord-ipc-{slot}")));
    connect_candidates(
        candidates,
        PlatformTransport::open_path,
        |err| err.raw_os_error() == Some(2),
        "no Discord IPC pipe available",
        app_id,
        nonce,
    )
}

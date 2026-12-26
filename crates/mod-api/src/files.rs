//! Limits of the `files` interface.

/// Longest folder or file path, in bytes.
pub const MAX_PATH_BYTES: usize = 128;
/// Folders one mod instance may open.
pub const MAX_OPEN_FOLDERS: usize = 4;
/// `files` calls one callback may make; one more traps it.
pub const MAX_FILE_CALLS: usize = 16;
/// Bytes one write may carry; split longer data over several appends. It leaves room for the
/// call's paths within what one call may copy to the host.
pub const MAX_FILE_WRITE_BYTES: usize = 1024 * 1024 - 4096;
/// Requests one mod may have waiting for the disk, including the running callback's.
pub const MAX_PENDING_FILE_REQUESTS: usize = 256;
/// Bytes one mod may have waiting for the disk, including the running callback's.
pub const MAX_PENDING_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Free bytes every new folder and write leaves on the disk; one that cannot fails its folder.
pub const MIN_FREE_DISK_BYTES: u64 = 512 * 1024 * 1024;

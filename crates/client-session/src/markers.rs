//! Environment variables this crate defines.

/// Opts a session into full packet capture: `1` writes `packets-<start unix ms>.cnbrcap` in
/// the log directory, any other non-empty value except `0` names the capture file.
pub const PACKET_CAPTURE: &str = "CINNABAR_PACKET_CAPTURE";

/// Set to `1`, keeps sessions from negotiating the chunk blob cache, so servers send complete
/// chunks.
pub const DISABLE_CHUNK_CACHE: &str = "CINNABAR_DISABLE_CHUNK_CACHE";

//! Limits for private byte documents and their companion file.

/// Longest portable name in bytes.
pub const MAX_DOCUMENT_NAME_BYTES: usize = 128;
/// Largest individual value.
pub const MAX_DOCUMENT_BYTES: usize = 512 * 1024;
/// Maximum distinct names per component.
pub const MAX_DOCUMENTS: usize = 128;
/// Maximum sum of value lengths per component.
pub const MAX_STORAGE_BYTES: usize = 8 * 1024 * 1024;
/// Outstanding requests per guest, including unconsumed completions.
pub const MAX_STORAGE_REQUESTS: usize = 8;
/// Requests and polls per callback, including refusals.
pub const MAX_STORAGE_CALLS: usize = 32;
/// File signature followed by rows with a byte name length and little-endian u32 value length.
pub const STORAGE_MAGIC: &[u8] = b"CB-DOCS\x01";
/// Largest encoded companion including row headers.
pub const MAX_STORAGE_FILE_BYTES: usize = STORAGE_MAGIC.len()
    + MAX_STORAGE_BYTES
    + MAX_DOCUMENTS * (1 + MAX_DOCUMENT_NAME_BYTES + size_of::<u32>());

/// The document file beside a component or a package's settings anchor. Keeping the whole file
/// name separates components that differ only by extension and so share a settings file.
pub fn companion(component: &std::path::Path) -> std::path::PathBuf {
    let mut name = component.file_name().unwrap_or_default().to_owned();
    name.push(".documents");
    component.with_file_name(name)
}

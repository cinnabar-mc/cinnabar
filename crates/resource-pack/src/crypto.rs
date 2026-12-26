//! Resource-pack content encryption: AES-CFB8 whose IV is the key's first
//! 16 bytes, a `contents.json` index behind a 256-byte header, and per-file keys.

use std::collections::{BTreeMap, HashMap};

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use serde::{Deserialize, de::Error};
use serde_json::value::RawValue;
use zeroize::{Zeroize, Zeroizing};

use pack_json::parse_jsonc;

use crate::{AdmissionError, MAX_ENTRIES_PER_PACK, parser::canonical_path};

const CONTENTS_HEADER_BYTES: usize = 256;
const CONTENTS_PREFIX: &[u8] = b"\0\0\0\0\xfc\xb9\xcf\x9b";

/// A content key retained only in memory and zeroed on drop.
pub(crate) struct ContentKey(Box<[u8]>);

impl ContentKey {
    /// Bedrock uses the first 32 bytes verbatim. Keep shorter AES keys for legacy packs.
    pub(crate) fn new(bytes: &[u8]) -> Option<Self> {
        if let Some(key) = bytes.get(..32) {
            return Some(Self(key.into()));
        }
        Self::from_trimmed(bytes)
    }

    /// Plaintext indexes accept only complete AES keys after trimming ASCII whitespace.
    fn from_trimmed(bytes: &[u8]) -> Option<Self> {
        Self::valid_legacy_length(bytes).then(|| Self(bytes.trim_ascii().into()))
    }

    /// Returns the legacy interpretation only when it uses a different AES key.
    #[cfg(feature = "handoff")]
    pub(crate) fn legacy_fallback(&self, bytes: &[u8]) -> Option<Self> {
        if bytes.trim_ascii() == self.0.as_ref() {
            return None;
        }
        Self::from_trimmed(bytes)
    }

    /// Plaintext packs require a full advertised AES key even when they have no index.
    pub(crate) fn valid_legacy_length(bytes: &[u8]) -> bool {
        matches!(bytes.trim_ascii().len(), 16 | 24 | 32)
    }

    /// Whether both keys decrypt identically; used only to compare admitted packs in memory.
    pub(crate) fn same_key(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    /// Identifies a decryption binding without exposing its key bytes to cache callers.
    pub(crate) fn digest(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(&self.0).into()
    }

    /// Decrypts `data` in place.
    pub(crate) fn decrypt(&self, data: &mut [u8]) {
        match self.0.len() {
            16 => decrypt_chunk(
                &aes::Aes128::new_from_slice(&self.0).expect("len"),
                &self.0,
                data,
            ),
            24 => decrypt_chunk(
                &aes::Aes192::new_from_slice(&self.0).expect("len"),
                &self.0,
                data,
            ),
            _ => decrypt_chunk(
                &aes::Aes256::new_from_slice(&self.0).expect("len"),
                &self.0,
                data,
            ),
        }
    }
}

impl Drop for ContentKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Batches CFB8 feedback blocks locally. Yielding to Rayon under the file lock can reenter a read.
fn decrypt_chunk<C: BlockCipherEncrypt<BlockSize = aes::cipher::consts::U16>>(
    cipher: &C,
    iv: &[u8],
    data: &mut [u8],
) {
    let mut window = [0; 32];
    window[..16].copy_from_slice(&iv[..16]);
    let mut blocks = [aes::Block::default(); 16];
    for chunk in data.chunks_mut(16) {
        window[16..16 + chunk.len()].copy_from_slice(chunk);
        let batch = &mut blocks[..chunk.len()];
        for (block, input) in batch.iter_mut().zip(window.windows(16)) {
            block.copy_from_slice(input);
        }
        cipher.encrypt_blocks(batch);
        for (out, block) in chunk.iter_mut().zip(batch) {
            *out ^= block[0];
        }
        window.copy_within(16.., 0);
    }
}

#[derive(Deserialize)]
struct Contents {
    #[serde(default)]
    content: Vec<ContentsEntry>,
}

#[derive(Default, Deserialize)]
struct ContentsEntry {
    #[serde(default)]
    path: String,
    #[serde(default, deserialize_with = "deserialize_key")]
    key: Option<Zeroizing<String>>,
}

/// Arms wiping when a parsed key string is returned, including partially built entries.
/// Serde's temporary buffers before string ownership transfers are outside this boundary.
fn deserialize_key<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Zeroizing<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(|key| key.map(Zeroizing::new))
}

/// Finds the first complete object without interpreting braces in strings or comments.
/// The pack parser still checks the syntax of the entire prefix.
fn index_object(bytes: &[u8]) -> Option<&[u8]> {
    let mut depth = 0usize;
    let mut string = false;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        i += 1;
        match byte {
            b'\\' if string => i += 1,
            b'"' => string = !string,
            _ if string => {}
            b'/' if bytes.get(i) == Some(&b'/') => {
                while i < bytes.len() && !matches!(bytes[i], b'\n' | b'\r') {
                    i += 1;
                }
            }
            b'/' if bytes.get(i) == Some(&b'*') => {
                i += 1;
                i += bytes[i..].windows(2).position(|pair| pair == b"*/")? + 2;
            }
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&bytes[..i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Repeated fields replace earlier values without copying the discarded keys.
type Fields<'a> = BTreeMap<String, &'a RawValue>;

struct EncryptedContents(Contents);

impl<'de> Deserialize<'de> for EncryptedContents {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let root = Fields::deserialize(deserializer)?;
        let rows = match root.get("content").map(|value| value.get()) {
            Some(array) if array.starts_with('[') => {
                serde_json::from_str::<Vec<&RawValue>>(array).map_err(D::Error::custom)?
            }
            Some(object) if object.starts_with('{') => serde_json::from_str::<Fields>(object)
                .map_err(D::Error::custom)?
                .into_values()
                .collect(),
            _ => Vec::new(),
        };
        // Keep one excess row so the caller can report the same limit as plaintext indexes.
        let content = rows
            .into_iter()
            .take(MAX_ENTRIES_PER_PACK + 1)
            .map(encrypted_entry)
            .collect();
        Ok(Self(Contents { content }))
    }
}

/// Only irregular objects need a field map. A positional array is never a file entry.
fn encrypted_entry(row: &RawValue) -> ContentsEntry {
    let json = row.get();
    if !json.starts_with('{') {
        return ContentsEntry::default();
    }
    if let Ok(entry) = serde_json::from_str(json) {
        return entry;
    }
    let fields = serde_json::from_str::<Fields>(json).unwrap_or_default();
    let string = |name: &str| serde_json::from_str::<String>(fields.get(name)?.get()).ok();
    ContentsEntry {
        path: string("path").unwrap_or_default(),
        key: string("key").map(Zeroizing::new),
    }
}

/// Returns the payload of a version-zero index with a valid content ID length.
fn encrypted_payload(raw: &[u8]) -> Option<&[u8]> {
    let (header, payload) = raw.split_at_checked(CONTENTS_HEADER_BYTES)?;
    let id = &header[17..];
    (id.iter().position(|&byte| byte == 0).unwrap_or(id.len()) == usize::from(header[16]))
        .then_some(payload)
}

/// Opens one encrypted index object, tolerating padding after it.
fn decrypt_contents(payload: &[u8], pack_key: &ContentKey) -> Option<Contents> {
    let mut body = Zeroizing::new(payload.to_vec());
    pack_key.decrypt(&mut body);
    parse_decrypted_contents(&body)
}

/// Applies the encrypted schema to bytes already decrypted by the caller.
fn parse_decrypted_contents(body: &[u8]) -> Option<Contents> {
    parse_jsonc::<EncryptedContents>(index_object(body)?)
        .ok()
        .map(|index| index.0)
}

pub(crate) type FileKeys = HashMap<Box<str>, ContentKey>;

/// Uses the trimmed cipher only if the advertised cipher cannot open the envelope.
pub(crate) fn contents_file_keys(
    raw: &[u8],
    pack_key: &ContentKey,
    legacy: Option<&ContentKey>,
) -> Result<FileKeys, AdmissionError> {
    if !is_encrypted_index(raw) {
        let contents =
            parse_jsonc::<Contents>(raw).map_err(|_| AdmissionError::MalformedContentsIndex)?;
        return file_keys(contents, false, ContentKey::from_trimmed);
    }
    let payload = encrypted_payload(raw).ok_or(AdmissionError::MalformedContentsIndex)?;
    if let Some(contents) = decrypt_contents(payload, pack_key) {
        return encrypted_file_keys(contents, pack_key.0.len() < 32);
    }
    let contents = legacy
        .and_then(|key| decrypt_contents(payload, key))
        .ok_or(AdmissionError::MalformedContentsIndex)?;
    encrypted_file_keys(contents, true)
}

/// Headerless indexes retain ordinary duplicate precedence and accept byte-exact file keys.
pub(crate) fn decrypted_file_keys(body: &[u8]) -> Result<FileKeys, AdmissionError> {
    let contents = parse_decrypted_contents(body).ok_or(AdmissionError::MalformedContentsIndex)?;
    file_keys(contents, false, |bytes| {
        if bytes.len() == 32 {
            ContentKey::new(bytes)
        } else {
            legacy_file_key(bytes)
        }
    })
}

/// In a short-key envelope a space-padded short key is indistinguishable from a full-width key.
fn legacy_file_key(bytes: &[u8]) -> Option<ContentKey> {
    ContentKey::from_trimmed(bytes).or_else(|| ContentKey::new(bytes))
}

/// Bedrock envelopes preserve the first 32 bytes, including leading and trailing whitespace.
fn encrypted_file_keys(contents: Contents, legacy: bool) -> Result<FileKeys, AdmissionError> {
    let parse_key = if legacy {
        legacy_file_key
    } else {
        ContentKey::new
    };
    file_keys(contents, true, parse_key)
}

/// Retains usable file keys even when other entries have no usable key or path.
fn file_keys(
    contents: Contents,
    keep_first: bool,
    parse_key: fn(&[u8]) -> Option<ContentKey>,
) -> Result<FileKeys, AdmissionError> {
    if contents.content.len() > MAX_ENTRIES_PER_PACK {
        return Err(AdmissionError::TooManyEntries);
    }
    let mut keys = HashMap::with_capacity(contents.content.len());
    for entry in contents.content {
        let Some(key) = entry
            .key
            .as_deref()
            .and_then(|key| parse_key(key.as_bytes()))
        else {
            continue;
        };
        if let Some(path) = canonical_path(entry.path.as_bytes()) {
            if keep_first {
                keys.entry(path).or_insert(key);
            } else {
                keys.insert(path, key);
            }
        }
    }
    Ok(keys)
}

/// Identifies the encrypted envelope before reading its payload.
pub(crate) fn is_encrypted_index(raw: &[u8]) -> bool {
    raw.starts_with(CONTENTS_PREFIX)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Opens a fixture with one supplied cipher.
    fn contents_file_keys(raw: &[u8], key: &ContentKey) -> Result<FileKeys, AdmissionError> {
        super::contents_file_keys(raw, key, None)
    }

    /// CFB8 encryption, the inverse of `ContentKey::decrypt`.
    pub(crate) fn encrypt(key: &[u8], data: &mut [u8]) {
        match key.len() {
            16 => encrypt_with(&aes::Aes128::new_from_slice(key).unwrap(), key, data),
            24 => encrypt_with(&aes::Aes192::new_from_slice(key).unwrap(), key, data),
            _ => encrypt_with(&aes::Aes256::new_from_slice(key).unwrap(), key, data),
        }
    }

    /// Encrypts test bytes serially to verify the batched reader.
    fn encrypt_with<C: BlockCipherEncrypt<BlockSize = aes::cipher::consts::U16>>(
        cipher: &C,
        key: &[u8],
        data: &mut [u8],
    ) {
        let mut register = [0u8; 16];
        register.copy_from_slice(&key[..16]);
        let mut block = aes::Block::default();
        for byte in data {
            block.copy_from_slice(&register);
            cipher.encrypt_block(&mut block);
            *byte ^= block[0];
            register.copy_within(1.., 0);
            register[15] = *byte;
        }
    }

    const KEY: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";

    /// Builds a version-zero index with a length-prefixed, NUL-padded content ID.
    pub(crate) fn encrypted_index(key: &[u8], body: &[u8]) -> Vec<u8> {
        let mut raw = vec![0; CONTENTS_HEADER_BYTES];
        raw[..CONTENTS_PREFIX.len()].copy_from_slice(CONTENTS_PREFIX);
        let id = b"11111111-2222-3333-4444-555555555555";
        raw[16] = id.len() as u8;
        raw[17..17 + id.len()].copy_from_slice(id);
        raw.extend_from_slice(body);
        encrypt(key, &mut raw[CONTENTS_HEADER_BYTES..]);
        raw
    }

    #[test]
    fn batched_decryption_matches_serial_feedback_across_block_boundaries() {
        let mut state = 0x5a713951_u32;
        let plain: Vec<_> = (0..131_105)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 24) as u8
            })
            .collect();
        let mut encrypted = plain.clone();
        encrypt(KEY, &mut encrypted);
        let key = ContentKey::new(KEY).unwrap();
        for length in (0..34).chain([65535, 65536, 65537, 65551, 131072, plain.len()]) {
            let mut actual = encrypted[..length].to_vec();
            key.decrypt(&mut actual);
            assert_eq!(actual, &plain[..length]);
        }
    }

    #[test]
    fn cfb8_round_trips_with_key_prefix_iv() {
        let plain = b"{\"format_version\": 2}".to_vec();
        let mut data = plain.clone();
        encrypt(KEY, &mut data);
        assert_ne!(data, plain);
        ContentKey::new(KEY).unwrap().decrypt(&mut data);
        assert_eq!(data, plain);
    }

    /// Converts a public known-answer fixture into bytes without a parsing dependency.
    fn hex(text: &str) -> Vec<u8> {
        text.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn cfb8_matches_nist_decryption_vectors_for_every_key_size() {
        // NIST SP 800-38A, F.3.8, F.3.10 and F.3.12 (CFB8 decryption).
        let iv = hex("000102030405060708090a0b0c0d0e0f");
        let plain = hex("6bc1bee22e409f96e93d7e117393172aae2d");
        for (key, encrypted) in [
            (
                "2b7e151628aed2a6abf7158809cf4f3c",
                "3b79424c9c0dd436bace9e0ed4586a4f32b9",
            ),
            (
                "8e73b0f7da0e6452c810f32b809079e562f8ead2522c6b7b",
                "cda2521ef0a905ca44cd057cbf0d47a0678a",
            ),
            (
                "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
                "dc1f1a8520a64db55fcc8ac554844e889700",
            ),
        ] {
            let key = hex(key);
            let mut actual = hex(encrypted);
            match key.len() {
                16 => decrypt_chunk(
                    &aes::Aes128::new_from_slice(&key).unwrap(),
                    &iv,
                    &mut actual,
                ),
                24 => decrypt_chunk(
                    &aes::Aes192::new_from_slice(&key).unwrap(),
                    &iv,
                    &mut actual,
                ),
                _ => decrypt_chunk(
                    &aes::Aes256::new_from_slice(&key).unwrap(),
                    &iv,
                    &mut actual,
                ),
            }
            assert_eq!(actual, plain);
        }
    }

    #[test]
    fn contents_index_accepts_encrypted_or_plaintext_bodies() {
        let body = br#"{"content":[{"path":"a.json","key":"abcdefghijklmnopqrstuvwxyz012345"},{"path":"b.png"},{"path":"c","key":"short"}]}"#;
        let encrypted = encrypted_index(KEY, body);
        let pack_key = ContentKey::new(KEY).unwrap();
        for raw in [encrypted.as_slice(), body.as_slice()] {
            let keys = contents_file_keys(raw, &pack_key).expect("index");
            assert_eq!(keys.len(), 1);
            assert!(keys.contains_key("a.json"));
        }
        assert_eq!(
            contents_file_keys(&[1; 64], &pack_key).err(),
            Some(AdmissionError::MalformedContentsIndex)
        );
        assert!(ContentKey::new(b"not-a-key").is_none());
    }

    #[test]
    fn encrypted_index_ends_at_the_first_complete_object() {
        let key = ContentKey::new(KEY).unwrap();
        let body = br#"/* } */ {"ignored":[{"s":"\"} // \\ {"}], // }
            "content":[{"path":"a","key":"0123456789abcdefghijklmnopqrstuv",},],}"#;
        for suffix in [b"\0\0".as_slice(), b"\x04\x04\x04\x04", b"\xff\"/*", b"{}"] {
            let bytes = [b"\xef\xbb\xbf".as_slice(), body, suffix].concat();
            let keys = contents_file_keys(&encrypted_index(KEY, &bytes), &key).unwrap();
            assert!(keys["a"].same_key(&key));
        }
    }

    #[test]
    fn encrypted_index_keeps_valid_keys_among_irregular_entries() {
        let key = ContentKey::new(KEY).unwrap();
        let raw = encrypted_index(
            KEY,
            br#"{
            "content":[], "content":[
                null, 3, false, ["not", "an object"], {},
                {"path":null,"key":"0123456789abcdefghijklmnopqrstuv"},
                {"path":"plain"}, {"path":"plain","key":null}, {"path":"plain","key":""},
                {"path":"plain","key":{}}, {"path":"plain","key":42},
                {"path":"../outside","key":"0123456789abcdefghijklmnopqrstuv"},
                {"path":"old","path":"a","key":"short","key":"0123456789abcdefghijklmnopqrstuv"},
                {"path":"a","key":"abcdefghijklmnopqrstuvwxyz012345"},
                {"path":"b","key":"0123456789abcdefghijklmnopqrstuv","ignored":1e309}
            ]
        }"#,
        );
        let keys = contents_file_keys(&raw, &key).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys["a"].same_key(&key));
        assert!(keys["b"].same_key(&key));
    }

    #[test]
    fn encrypted_index_iterates_object_values_and_ignores_empty_content() {
        let key = ContentKey::new(KEY).unwrap();
        let raw = encrypted_index(
            KEY,
            br#"{"content":{"row":{"path":"a","key":"0123456789abcdefghijklmnopqrstuv"}}}"#,
        );
        assert!(contents_file_keys(&raw, &key).unwrap()["a"].same_key(&key));
        for body in [
            b"{}".as_slice(),
            br#"{"content":null}"#,
            br#"{"Content":[]}"#,
        ] {
            assert!(
                contents_file_keys(&encrypted_index(KEY, body), &key)
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn encrypted_index_rejects_incomplete_or_non_object_roots() {
        let key = ContentKey::new(KEY).unwrap();
        for body in [
            b"".as_slice(),
            b"[]",
            b"null",
            b"\0{}",
            b"{",
            br#"{"content":[{}]"#,
            br#"{"content":}"#,
            br#"{"text":"}""#,
            b"{/* } */",
            b"{\"content\":[\0]}",
            b"not json {}",
        ] {
            assert_eq!(
                contents_file_keys(&encrypted_index(KEY, body), &key).err(),
                Some(AdmissionError::MalformedContentsIndex)
            );
        }
    }

    #[test]
    fn encrypted_header_checks_version_magic_and_id_byte_count() {
        let key = ContentKey::new(KEY).unwrap();
        let mut raw = encrypted_index(KEY, b"{}");
        raw[17..53].copy_from_slice(b"ABCDEF01-ABCD-ABCD-ABCD-ABCDEF012345");
        assert!(contents_file_keys(&raw, &key).is_ok());
        for index in [0, 4, 16, 53] {
            raw[index] ^= 1;
            assert_eq!(
                contents_file_keys(&raw, &key).err(),
                Some(AdmissionError::MalformedContentsIndex)
            );
            raw[index] ^= 1;
        }
        for len in [0, 7, 17, 255, 256] {
            assert_eq!(
                contents_file_keys(&raw[..len], &key).err(),
                Some(AdmissionError::MalformedContentsIndex)
            );
        }
    }

    #[test]
    fn pack_and_file_keys_preserve_whitespace_and_use_the_cipher_key_width() {
        let key = b" 123456789abcdefghijklmnopqrstu ";
        let raw = encrypted_index(
            key,
            br#"{"content":[{"path":"a","key":" 123456789abcdefghijklmnopqrstu extra"}]}"#,
        );
        let advertised = ContentKey::new(&[key.as_slice(), b"extra"].concat()).unwrap();
        let keys = contents_file_keys(&raw, &advertised).unwrap();
        assert!(keys["a"].same_key(&ContentKey::new(key).unwrap()));
        assert!(ContentKey::new(&key[..31]).is_none());
    }

    #[test]
    fn encrypted_and_headerless_indexes_keep_full_width_file_keys() {
        let key = ContentKey::new(KEY).unwrap();
        for exact in [
            "0123456789abcdefghijklmnopqrstu ",
            "        abcdefghijklmnopqrstuvwx",
        ] {
            let json = format!(r#"{{"content":[{{"path":"file","key":"{exact}"}}]}}"#);
            let body = json.as_bytes();
            let expected = ContentKey::new(exact.as_bytes()).unwrap();
            for keys in [
                contents_file_keys(&encrypted_index(KEY, body), &key).unwrap(),
                decrypted_file_keys(body).unwrap(),
            ] {
                assert!(keys["file"].same_key(&expected));
            }
        }
    }

    #[test]
    fn encrypted_index_counts_unusable_rows_against_the_entry_limit() {
        let rows = "null,".repeat(MAX_ENTRIES_PER_PACK);
        let body = format!(r#"{{"content":[{rows}null]}}"#);
        let raw = encrypted_index(KEY, body.as_bytes());
        assert_eq!(
            contents_file_keys(&raw, &ContentKey::new(KEY).unwrap()).err(),
            Some(AdmissionError::TooManyEntries)
        );
    }

    #[test]
    fn plaintext_index_still_requires_one_complete_document() {
        let key = ContentKey::new(KEY).unwrap();
        let body = b"\xef\xbb\xbf{/* index */\"content\":[{\"path\":\"caf\xe9.json\",\"key\":\"abcdefghijklmnopqrstuvwxyz012345\",},],}";
        for raw in [body.as_slice(), encrypted_index(KEY, body).as_slice()] {
            let keys = contents_file_keys(raw, &key).unwrap();
            assert_eq!(keys.len(), 1);
            assert!(
                keys["café.json"]
                    .same_key(&ContentKey::new(b"abcdefghijklmnopqrstuvwxyz012345").unwrap())
            );
        }
        assert!(
            contents_file_keys(br#"{"content":[],"ignored":1e309}"#, &key)
                .unwrap()
                .is_empty()
        );
        for body in [
            br#"{"content":[],"content":[]}"#.as_slice(),
            br#"{"content":[{"path":"a","path":"b"}]}"#,
            br#"{"content":[{"key":"abcdefghijklmnopqrstuvwxyz012345","key":"abcdefghijklmnopqrstuvwxyz012345"}]}"#,
            br#"{"content":false}"#,
            br#"{"content":false,"truncated":}"#,
            b"{} {}",
            b"{}\0",
        ] {
            assert_eq!(contents_file_keys(body, &key).err(), Some(AdmissionError::MalformedContentsIndex));
        }
    }
}

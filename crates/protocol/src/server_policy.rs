//! The client features and mods a server turns off, carried by a ScriptMessage.
//!
//! The payload is a UTF-8 JSON object holding one complete snapshot:
//!
//! ```json
//! {
//!   "revision": 1,
//!   "disabled_features": ["cinnabar:freelook"],
//!   "disabled_modules": {"example.mod": ["zoom"]},
//!   "disabled_mods": ["other.mod"],
//!   "reason": "Not allowed in ranked"
//! }
//! ```
//!
//! `revision` is required and positive, but does not order snapshots: the last one received
//! applies, because servers behind one proxy number theirs separately. An absent list
//! disables nothing. Keys this client does not know are ignored, and `null` is not a value.

use std::collections::{BTreeMap, BTreeSet};

use bedrock_protocol_1_26_70::{fields, packets::ScriptMessage, wire};
use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Deserializer};

use crate::WorldPacketError;

/// The ScriptMessage identifier that carries a policy snapshot.
pub(crate) const SERVER_POLICY_CHANNEL: &str = "cinnabar:policy/v1";
const MAX_PAYLOAD_BYTES: usize = 16 * 1024;
const MAX_ID_BYTES: usize = 128;
const MAX_REASON_BYTES: usize = 256;

/// What the connected server disables. A snapshot can only turn things off, and identifiers this
/// client does not know have no effect. The default, revision 0, disables nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct ServerPolicy {
    /// The sender's own number, at least 1. The world authority replaces it with a count of the
    /// snapshots received on the connection.
    pub revision: u64,
    #[serde(default)]
    pub disabled_features: BTreeSet<String>,
    /// Module IDs local to each mod, by mod ID.
    #[serde(default)]
    pub disabled_modules: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    pub disabled_mods: BTreeSet<String>,
    /// Untrusted server-written plain text explaining the policy, logged and passed to mods.
    #[serde(default, deserialize_with = "present_string")]
    pub reason: Option<String>,
}

/// Reads a key that is present, so `null` fails instead of reading as an absent key.
fn present_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

impl ServerPolicy {
    /// Parses one bounded payload whole; a malformed snapshot is never partly applied.
    pub(crate) fn parse(payload: &[u8]) -> Result<Self, WorldPacketError> {
        Self::parse_valid(payload).ok_or(WorldPacketError::InvalidServerPolicy)
    }

    /// The snapshot, or `None` when it breaks the format or any bound.
    fn parse_valid(payload: &[u8]) -> Option<Self> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let json = std::str::from_utf8(payload).ok()?;
        // serde also reads a struct from a JSON array of its fields.
        if !json.trim_start().starts_with('{') {
            return None;
        }
        let policy: Self = serde_json::from_str(json).ok()?;
        let ids_valid = policy
            .disabled_features
            .iter()
            .chain(&policy.disabled_mods)
            .chain(policy.disabled_modules.keys())
            .chain(policy.disabled_modules.values().flatten())
            .all(|id| is_server_policy_id(id));
        let reason_fits = policy
            .reason
            .as_ref()
            .is_none_or(|reason| reason.len() <= MAX_REASON_BYTES);
        (policy.revision > 0 && ids_valid && reason_fits).then_some(policy)
    }
}

/// Whether a policy may name `id`: 1 to 128 ASCII letters, digits and `_.:-`.
pub fn is_server_policy_id(id: &str) -> bool {
    (1..=MAX_ID_BYTES).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
}

/// Keeps policy packets under the server's control when a relay rewrites a batch body: the
/// relay's own are removed, and those in the `server` body it replaced come first. When the
/// result would exceed `max_bytes`, the original `server` body is kept instead.
///
/// Neither body is salvaged when its framing is malformed: such a `server` body contributes no
/// policy, and such a `relayed` body is returned unchanged for the session to reject whole.
pub(crate) fn keep_server_policy(server: Bytes, relayed: Bytes, max_bytes: usize) -> Bytes {
    let Ok(forged_bytes) = policy_bytes(&relayed) else {
        return relayed;
    };
    let kept_bytes = policy_bytes(&server).unwrap_or(0);
    if kept_bytes == 0 && forged_bytes == 0 {
        return relayed;
    }
    let len = relayed.len() - forged_bytes + kept_bytes;
    if kept_bytes > 0 && len > max_bytes {
        tracing::warn!(
            len,
            max_bytes,
            "keeping the server batch: its policy does not fit the relayed one"
        );
        return server;
    }
    let mut body = BytesMut::with_capacity(len);
    if kept_bytes > 0 {
        extend_matching(&mut body, server, carries_policy);
    }
    extend_matching(&mut body, relayed, |entry| !carries_policy(entry));
    body.freeze()
}

/// The encoded size of the policy packets in a batch body, or the framing error found anywhere
/// in it.
fn policy_bytes(body: &Bytes) -> Result<usize, wire::DecodeError> {
    wire::Frames::new(body.clone(), usize::MAX).try_fold(0, |bytes, entry| {
        let entry = entry?;
        Ok(if carries_policy(&entry) {
            bytes + entry.frame().len()
        } else {
            bytes
        })
    })
}

/// Appends the entries of a well-formed batch body that `keep` accepts, in order.
fn extend_matching(out: &mut BytesMut, body: Bytes, keep: impl Fn(&wire::RawFrame) -> bool) {
    for entry in wire::Frames::new(body, usize::MAX).flatten().filter(keep) {
        out.extend_from_slice(entry.frame());
    }
}

/// Whether an entry is a ScriptMessage on the policy channel, whatever its payload holds.
fn carries_policy(entry: &wire::RawFrame) -> bool {
    entry.id() == ScriptMessage::ID
        && wire::Reader::new(&entry.body())
            .read_str(fields::SCRIPT_MESSAGE_MESSAGE_ID)
            .is_ok_and(|id| id == SERVER_POLICY_CHANNEL)
}

#[cfg(test)]
mod tests;

//! Protect Windows account links independently of the published loopback address.
use base64::{Engine, engine::general_purpose::STANDARD};
use bridge::WebsiteLinkStatus;
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use std::{
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

/// Use each sequence once. The first byte separates the request and response.
fn nonce(seq: u64, reply: bool) -> Nonce {
    let mut bytes = [0; 12];
    bytes[0] = u8::from(reply);
    bytes[4..].copy_from_slice(&seq.to_be_bytes());
    Nonce::assume_unique_for_key(bytes)
}

/// Only trust the core's answer to this attempt. On Unix the private socket
/// authenticates the peer. Windows uses the key inherited at core startup.
pub(super) async fn submit(dir: &Path, xuid: &str, code: &str) -> Option<WebsiteLinkStatus> {
    let request = serde_json::json!({"xuid":xuid,"code":code});
    if !cfg!(windows) {
        let reply = bridge::link_website(dir, request).await.ok()?;
        return serde_json::from_value(reply.get("status")?.clone()).ok();
    }
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .ok()?;
    let secret = crate::launcher_core::website_link_key(dir)?;
    let key = LessSafeKey::new(UnboundKey::new(&aead::AES_256_GCM, secret.as_ref()).ok()?);
    let mut body = serde_json::to_vec(&request).ok()?;
    key.seal_in_place_append_tag(nonce(seq, false), Aad::empty(), &mut body)
        .ok()?;
    let frame = serde_json::json!({"seq":seq,"sealed":STANDARD.encode(body)});
    let reply = bridge::link_website(dir, frame).await.ok()?;
    open_reply(&key, seq, &reply)
}

/// Never treat an unauthenticated status or a different attempt's reply as success.
fn open_reply(key: &LessSafeKey, seq: u64, reply: &serde_json::Value) -> Option<WebsiteLinkStatus> {
    let mut sealed = STANDARD.decode(reply.get("sealed")?.as_str()?).ok()?;
    let status = key
        .open_in_place(nonce(seq, true), Aad::empty(), &mut sealed)
        .ok()?;
    serde_json::from_value(serde_json::Value::String(
        std::str::from_utf8(status).ok()?.into(),
    ))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_the_core_reply_for_this_attempt() {
        let key = LessSafeKey::new(
            UnboundKey::new(&aead::AES_256_GCM, b"0123456789abcdef0123456789abcdef").unwrap(),
        );
        // Go control fixture's "linked" response for the first attempt.
        let reply = serde_json::json!({"sealed":"Mt4K4fGxgSJoAilymO1TNSKlaAQ/8w=="});
        assert_eq!(open_reply(&key, 1, &reply), Some(WebsiteLinkStatus::Linked));
        assert_eq!(open_reply(&key, 2, &reply), None);
        assert_eq!(
            open_reply(&key, 1, &serde_json::json!({"status":"linked"})),
            None
        );
        let first = crate::launcher_core::website_link_key(Path::new("one")).unwrap();
        let next = crate::launcher_core::website_link_key(Path::new("two")).unwrap();
        assert_ne!(first.as_ref(), next.as_ref());
    }
}

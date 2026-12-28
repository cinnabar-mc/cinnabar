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

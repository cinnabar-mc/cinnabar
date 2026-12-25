use super::*;
use crate::{Packet, WorldEvent, into_world_event};

fn packet(channel: &str, payload: &[u8]) -> Packet {
    Packet::new(ScriptMessage {
        message_id: channel.into(),
        message_value: payload.to_vec().into(),
    })
}

fn parse(payload: impl AsRef<[u8]>) -> Option<ServerPolicy> {
    ServerPolicy::parse(payload.as_ref()).ok()
}

fn ids<const N: usize>(ids: [&str; N]) -> BTreeSet<String> {
    ids.map(str::to_owned).into()
}

/// The same message as the Go server SDK's golden file, so both ends agree on the format.
#[test]
fn a_full_snapshot_becomes_a_world_event() {
    let payload = br#"{
  "revision": 12,
  "disabled_features": ["cinnabar:freelook", "cinnabar:snaplook"],
  "disabled_modules": {"cinnabar-client-mod": ["zoom"]},
  "disabled_mods": ["example:replay"],
  "reason": "Ranked match"
}"#;
    let event = into_world_event(packet("cinnabar:policy/v1", payload), 0).unwrap();
    let expected = ServerPolicy {
        revision: 12,
        disabled_features: ids(["cinnabar:freelook", "cinnabar:snaplook"]),
        disabled_modules: [("cinnabar-client-mod".to_owned(), ids(["zoom"]))].into(),
        disabled_mods: ids(["example:replay"]),
        reason: Some("Ranked match".to_owned()),
    };
    assert_eq!(event, Some(WorldEvent::ServerPolicy(expected)));
}

#[test]
fn repeated_ids_collapse_and_unknown_keys_are_ignored() {
    let expected = ServerPolicy {
        revision: 2,
        disabled_mods: ids(["other-mod_2"]),
        ..Default::default()
    };
    let payload =
        r#"{"revision":2,"disabled_mods":["other-mod_2","other-mod_2"],"added_later":null}"#;
    assert_eq!(parse(payload), Some(expected));
}

#[test]
fn a_revision_alone_disables_nothing() {
    let expected = ServerPolicy {
        revision: 2,
        ..Default::default()
    };
    assert_eq!(parse(r#" {"revision":2}"#), Some(expected));
}

#[test]
fn malformed_snapshots_are_rejected_whole() {
    for payload in [
        "",
        "{}",
        "null",
        "[1]",
        "[1,[],{},[],\"reason\"]",
        "{\"revision\":0}",
        "{\"revision\":-1}",
        "{\"revision\":1.0}",
        "{\"revision\":\"1\"}",
        "{\"revision\":18446744073709551616}",
        "{\"revision\":1,\"revision\":2}",
        "{\"revision\":1} trailing",
        "{\"revision\":1,\"disabled_features\":null}",
        "{\"revision\":1,\"disabled_features\":\"zoom\"}",
        "{\"revision\":1,\"disabled_features\":[null]}",
        "{\"revision\":1,\"disabled_features\":[\"ok\",\"\"]}",
        "{\"revision\":1,\"disabled_features\":[\"has space\"]}",
        "{\"revision\":1,\"disabled_modules\":null}",
        "{\"revision\":1,\"disabled_modules\":[]}",
        "{\"revision\":1,\"disabled_modules\":{\"mod\":null}}",
        "{\"revision\":1,\"disabled_modules\":{\"bad/mod\":[]}}",
        "{\"revision\":1,\"disabled_modules\":{\"mod\":[\"\u{e9}\"]}}",
        "{\"revision\":1,\"disabled_mods\":null}",
        "{\"revision\":1,\"reason\":null}",
        "{\"revision\":1,\"reason\":{\"text\":\"no\"}}",
    ] {
        assert_eq!(parse(payload), None, "{payload}");
    }
    assert_eq!(parse(b"{\"revision\":1,\"unknown\":\"\xff\"}"), None);
}

#[test]
fn sizes_are_accepted_up_to_their_bounds() {
    let id = |len| {
        format!(
            r#"{{"revision":1,"disabled_mods":["{}"]}}"#,
            "a".repeat(len)
        )
    };
    assert!(parse(id(MAX_ID_BYTES)).is_some());
    assert!(parse(id(MAX_ID_BYTES + 1)).is_none());

    let reason = |text: String| parse(format!(r#"{{"revision":1,"reason":"{text}"}}"#));
    assert!(reason("\u{e9}".repeat(MAX_REASON_BYTES / 2)).is_some());
    assert!(reason("\u{e9}".repeat(MAX_REASON_BYTES / 2 + 1)).is_none());

    let padded = |len| format!("{:<len$}", r#"{"revision":1}"#);
    assert!(parse(padded(MAX_PAYLOAD_BYTES)).is_some());
    assert!(parse(padded(MAX_PAYLOAD_BYTES + 1)).is_none());
}

#[test]
fn malformed_snapshots_are_semantic_skips_and_other_routes_are_inert() {
    assert_eq!(
        into_world_event(packet(SERVER_POLICY_CHANNEL, b"{}"), 0),
        Err(WorldPacketError::InvalidServerPolicy)
    );
    let valid = br#"{"revision":1}"#;
    assert_eq!(
        into_world_event(packet("cinnabar:policy/v2", valid), 0),
        Ok(None)
    );
    let mut other_player = packet(SERVER_POLICY_CHANNEL, valid);
    other_player.header.to_subclient = 1;
    assert_eq!(into_world_event(other_player, 0), Ok(None));
}

fn body(packets: &[Packet]) -> Bytes {
    crate::session_transport::batch_frame(packets)
        .unwrap()
        .slice(1..)
}

/// `body` followed by an entry that declares more bytes than remain.
fn truncated(body: &Bytes) -> Bytes {
    [&body[..], &[5]].concat().into()
}

/// Rewrites under the session's own batch limit.
fn keep(server: Bytes, relayed: Bytes) -> Bytes {
    let max_bytes = crate::session_transport::MAX_SESSION_BATCH_BYTES;
    keep_server_policy(server, relayed, max_bytes)
}

#[test]
fn a_relayed_body_carries_the_servers_policy_and_none_of_its_own() {
    let server_policy = packet(SERVER_POLICY_CHANNEL, br#"{"revision":1}"#);
    let forged = packet(SERVER_POLICY_CHANNEL, br#"{"revision":9}"#);
    let [dropped, kept] = ["dropped", "kept"].map(|channel| packet(channel, b""));
    let server = body(&[dropped.clone(), server_policy.clone()]);

    assert_eq!(
        keep(server.clone(), body(&[forged.clone(), kept.clone()])),
        body(&[server_policy.clone(), kept.clone()])
    );
    assert_eq!(keep(server, Bytes::new()), body(&[server_policy]));
    assert!(keep(Bytes::new(), body(&[forged])).is_empty());
    let plain = body(&[kept]);
    assert_eq!(keep(body(&[dropped]), plain.clone()), plain);
}

#[test]
fn malformed_bodies_are_never_salvaged() {
    let policy = body(&[packet(SERVER_POLICY_CHANNEL, br#"{"revision":1}"#)]);
    let plain = body(&[packet("other", b"")]);
    assert_eq!(keep(truncated(&policy), plain.clone()), plain);
    for relayed in [truncated(&policy), truncated(&plain)] {
        assert_eq!(keep(policy.clone(), relayed.clone()), relayed);
    }
}

#[test]
fn a_relayed_body_without_room_for_the_policy_yields_the_server_body() {
    let server_policy = packet(SERVER_POLICY_CHANNEL, br#"{"revision":1}"#);
    let forged = packet(SERVER_POLICY_CHANNEL, br#"{"revision":9}"#);
    let kept = packet("kept", b"");
    let server = body(&[packet("dropped", b""), server_policy.clone()]);
    let relayed = body(&[forged, kept.clone()]);
    let combined = body(&[server_policy, kept.clone()]);
    let limit = combined.len();

    assert_eq!(
        keep_server_policy(server.clone(), relayed.clone(), limit),
        combined
    );
    assert_eq!(
        keep_server_policy(server.clone(), relayed, limit - 1),
        server
    );

    let plain = body(&[kept]);
    let unusable = truncated(&server);
    assert_eq!(
        keep_server_policy(unusable, plain.clone(), plain.len()),
        plain
    );
    let malformed = truncated(&plain);
    assert_eq!(
        keep_server_policy(server, malformed.clone(), malformed.len()),
        malformed
    );
}

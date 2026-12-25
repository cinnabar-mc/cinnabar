use bedrock_protocol_1_26_70::packets::PlayerFog;
use bedrock_protocol_1_26_70::wire;
use protocol::{WorldEvent, into_world_event};

/// Normalizes one fog stack packet into its world event.
fn server_fog(stack: Vec<wire::Str>) -> Vec<String> {
    let Some(WorldEvent::ServerFog(identifiers)) =
        into_world_event(protocol::Packet::new(PlayerFog { fog_stack: stack }), 0).unwrap()
    else {
        panic!("server fog event");
    };
    identifiers.iter().map(|id| id.to_string()).collect()
}

#[test]
fn fog_stack_keeps_its_order_and_skips_identifiers_that_are_not_text() {
    assert_eq!(
        server_fog(vec![
            wire::Str::from_static("minecraft:fog_hell"),
            wire::Str::from(bytes::Bytes::from_static(&[0xff, 0xfe])),
            wire::Str::from_static("lunar:no_fog"),
        ]),
        ["minecraft:fog_hell", "lunar:no_fog"],
    );
    assert!(server_fog(Vec::new()).is_empty());
}

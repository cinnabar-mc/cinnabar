use super::*;
use bedrock_protocol_1_26_70::packets;
use bedrock_protocol_1_26_70::wire::{Decode, Encode};

/// Produces a created-output consumption with a current or earlier request ID.
fn consume(id: i32) -> [StackRequestAction; 1] {
    [StackRequestAction::Consume {
        amount: 1,
        source: StackRequestSlot {
            container: StackRequestContainer::CreatedOutput,
            slot: u16::from(CREATED_OUTPUT_SLOT),
            stack_network_id: id,
        },
    }]
}

#[test]
fn batched_requests_keep_ids_actions_and_filter_origins_separate_on_wire() {
    let first = consume(-3);
    let second = consume(-5);
    let strings = [String::from("renamed")];
    let packet = item_stack_request_batch([
        (
            -3,
            first.as_slice(),
            strings.as_slice(),
            FilterTextOrigin::AnvilText,
        ),
        (-5, second.as_slice(), &[], FilterTextOrigin::AnvilText),
    ])
    .unwrap()
    .unwrap();
    let packets::Packet::ItemStackRequest(request) = *packet.data else {
        panic!("request packet");
    };
    let bytes = request.encode_to_vec().unwrap();
    let decoded = ItemStackRequest::decode_exact(&bytes).unwrap();
    assert_eq!(decoded.requests.len(), 2);
    assert_eq!(
        decoded
            .requests
            .iter()
            .map(|r| r.client_request_id.0)
            .collect::<Vec<_>>(),
        [-3, -5]
    );
    assert!(decoded.requests.iter().all(|r| r.actions.len() == 1));
    assert_eq!(
        decoded.requests[0].strings_to_filter,
        [wire::Str::from("renamed")]
    );
    assert_eq!(
        decoded.requests[0].strings_to_filter_origin,
        TextProcessingEventOrigin::AnvilText
    );
    assert!(decoded.requests[1].strings_to_filter.is_empty());
    assert_eq!(
        decoded.requests[1].strings_to_filter_origin,
        TextProcessingEventOrigin::Unknown
    );
}

#[test]
fn batch_preserves_prior_sparse_ids_without_admitting_future_ids() {
    let first = consume(-3);
    let packet = item_stack_request_batch([
        (-3, first.as_slice(), &[][..], FilterTextOrigin::AnvilText),
        (-5, first.as_slice(), &[][..], FilterTextOrigin::AnvilText),
    ])
    .unwrap()
    .unwrap();
    let packets::Packet::ItemStackRequest(request) = *packet.data else {
        panic!("request packet");
    };
    let bytes = request.encode_to_vec().unwrap();
    let decoded = ItemStackRequest::decode_exact(&bytes).unwrap();
    assert_eq!(decoded, request);
    assert_eq!(decoded.requests[0].client_request_id.0, -3);
    assert_eq!(decoded.requests[1].client_request_id.0, -5);
    let future = consume(-5);
    assert!(
        item_stack_request_batch([
            (-3, future.as_slice(), &[][..], FilterTextOrigin::AnvilText),
            (-5, future.as_slice(), &[][..], FilterTextOrigin::AnvilText)
        ])
        .is_err()
    );
}

#[test]
fn empty_batch_does_not_emit_a_packet() {
    assert!(item_stack_request_batch([]).unwrap().is_none());
}

#[test]
fn cartography_text_origin_encodes_on_its_own_request() {
    let actions = consume(-3);
    let strings = [String::from("Map")];
    let packet = item_stack_request_batch([
        (
            -3,
            actions.as_slice(),
            strings.as_slice(),
            FilterTextOrigin::CartographyText,
        ),
        (
            -5,
            actions.as_slice(),
            &[],
            FilterTextOrigin::CartographyText,
        ),
    ])
    .unwrap()
    .unwrap();
    let packets::Packet::ItemStackRequest(request) = *packet.data else {
        panic!("request packet");
    };
    let decoded = ItemStackRequest::decode_exact(&request.encode_to_vec().unwrap()).unwrap();
    assert_eq!(
        decoded.requests[0].strings_to_filter_origin,
        TextProcessingEventOrigin::CartographyText
    );
    assert_eq!(
        decoded.requests[1].strings_to_filter_origin,
        TextProcessingEventOrigin::Unknown
    );
}

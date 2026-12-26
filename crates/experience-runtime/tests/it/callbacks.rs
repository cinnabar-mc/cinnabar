//! Callbacks on the probe guest: what each behavior stages and how each call ends. The probe
//! selects a behavior by the interacted block's x; `p(x)` is that block and `up(x)` the one above.

use crate::common;

use common::{
    ACTOR, AIR, COUNTER, callback, cell, client_message, epoch, focused, interact, items, outcome,
    p, send, tell, up,
};
use experience_runtime::limits::{MAX_REASON_BYTES, MAX_VALUE_DEPTH};
use experience_runtime::protocol::{
    BlockState, Call, Cause, Cell, Change, Face, FailKind, ItemStack, Network, NewStack, Op,
    Outcome, Request, Scalar, StateValue,
};

/// `request` with its snapshot cell at `new.pos` replaced by `new`.
fn with_cell(mut request: Request, new: Cell) -> Request {
    let Request::Callback { snapshot, .. } = &mut request else {
        unreachable!("a callback request");
    };
    let old = snapshot
        .iter_mut()
        .find(|cell| cell.pos == new.pos)
        .expect("the cell is in the snapshot");
    *old = new;
    request
}

fn committed(ops: Vec<Op>) -> Outcome {
    Outcome::Committed { ops }
}

#[test]
fn counter_commits_data_then_tell() {
    assert_eq!(
        outcome(&interact(0)),
        committed(vec![
            Op::SetBlockData {
                pos: p(0),
                data: Some("01000000".to_owned()),
            },
            tell("count 1"),
        ])
    );
}

#[test]
fn trap_after_staging_commits_nothing() {
    let outcome = outcome(&interact(1));
    assert!(
        matches!(
            outcome,
            Outcome::Failed {
                kind: FailKind::Trap,
                ..
            }
        ),
        "{outcome:?}"
    );
}

#[test]
fn guest_error_commits_nothing() {
    assert_eq!(
        outcome(&interact(10)),
        Outcome::Rejected {
            reason: "nope".to_owned()
        }
    );
}

/// The probe's reason is about 2 MiB of the 3-byte `€`. It is cut at the last char boundary
/// within the limit, so the result still fits in a frame.
#[test]
fn oversized_rejection_reason_is_cut_at_a_char_boundary() {
    let outcome = outcome(&interact(18));
    let Outcome::Rejected { reason } = &outcome else {
        panic!("{outcome:?}");
    };
    let expected = "€".repeat(MAX_REASON_BYTES / 3);
    // Lengths first, so a failure does not print megabytes.
    assert_eq!(reason.len(), expected.len());
    assert_eq!(*reason, expected);
}

#[test]
fn reads_see_staged_writes() {
    assert_eq!(
        outcome(&interact(5)),
        committed(vec![
            Op::SetBlock {
                pos: up(5),
                id: COUNTER.to_owned(),
            },
            tell(COUNTER),
        ])
    );
}

#[test]
fn read_outside_snapshot_is_denied() {
    assert_eq!(outcome(&interact(6)), committed(vec![tell("denied")]));
}

fn state(name: &str, value: StateValue) -> BlockState {
    BlockState {
        name: name.to_owned(),
        value,
    }
}

/// Server WIT 0.5's calls work: a lamp set above the counter starts with its default states, and
/// a lit lamp stages one state op after its placement; `network` answers, none off a member; the
/// inventory reads, and a slot and a drop are staged.
#[test]
fn wit_0_5_calls_work() {
    let stone = NewStack {
        id: "minecraft:stone".to_owned(),
        metadata: 0,
        count: 1,
        data: None,
    };
    let lamp = |lit: bool| format!("minecraft:facing_direction=down,probe:on={lit}");
    assert_eq!(
        outcome(&interact(24)),
        committed(vec![
            Op::SetBlock {
                pos: up(24),
                id: "probe:lamp".to_owned(),
            },
            Op::SetBlockState {
                pos: up(24),
                states: vec![state("probe:on", StateValue::Bool(true))],
            },
            Op::SetSlot {
                slot: 0,
                stack: Some(stone.clone()),
            },
            Op::DropItem {
                pos: p(24),
                stack: stone,
            },
            tell(&format!(
                "states {} set ok states {} network ok inventory ok set-slot ok drop-item ok",
                lamp(false),
                lamp(true),
            )),
        ])
    );
}

/// A state change of an existing lamp keeps its data: the op names the state alone. The counter
/// has no states, so it takes none.
#[test]
fn set_block_state_changes_states_alone() {
    let facing = state(
        "minecraft:facing_direction",
        StateValue::Choice("north".to_owned()),
    );
    let mut lamp = cell(p(25), "probe:lamp", true, Some("01"));
    lamp.states = vec![facing, state("probe:on", StateValue::Bool(false))];
    assert_eq!(
        outcome(&with_cell(interact(25), lamp)),
        committed(vec![
            Op::SetBlockState {
                pos: p(25),
                states: vec![state("probe:on", StateValue::Bool(true))],
            },
            tell("lamp minecraft:facing_direction=north,probe:on=true"),
        ])
    );
    assert_eq!(
        outcome(&interact(25)),
        committed(vec![tell("error unsupported-state")])
    );
}

/// The probe's `set-block(up)` fails too, so nothing but the tell is staged.
#[test]
fn unloaded_cell_is_unavailable() {
    let unloaded = Cell {
        pos: up(5),
        loaded: false,
        id: String::new(),
        owned: false,
        data: None,
        states: Vec::new(),
        overlays: Vec::new(),
        power: 0,
    };
    assert_eq!(
        outcome(&with_cell(interact(5), unloaded)),
        committed(vec![tell("unavailable")])
    );
}

#[test]
fn data_over_cap_is_too_large() {
    assert_eq!(outcome(&interact(7)), committed(vec![tell("too-large")]));
}

#[test]
fn data_over_budget_is_quota_exceeded() {
    let mut request = interact(0);
    let Request::Callback { data_budget, .. } = &mut request else {
        unreachable!("a callback request");
    };
    *data_budget = 0;
    assert_eq!(
        outcome(&request),
        committed(vec![tell("error quota-exceeded")])
    );
}

#[test]
fn vanilla_target_is_unknown_block() {
    assert_eq!(
        outcome(&interact(8)),
        committed(vec![tell("unknown-block")])
    );
}

#[test]
fn tell_to_non_actor_is_denied() {
    assert_eq!(outcome(&interact(9)), committed(vec![tell("denied")]));
}

/// `p` starts with data, so each write must replace it to be read back.
#[test]
fn none_and_empty_data_differ() {
    let request = |x| with_cell(interact(x), cell(p(x), COUNTER, true, Some("0a")));
    assert_eq!(
        outcome(&request(13)),
        committed(vec![
            Op::SetBlockData {
                pos: p(13),
                data: None,
            },
            tell("absent"),
        ])
    );
    assert_eq!(
        outcome(&request(14)),
        committed(vec![
            Op::SetBlockData {
                pos: p(14),
                data: Some(String::new()),
            },
            tell("empty"),
        ])
    );
}

#[test]
fn info_is_passed_through() {
    let mut request = interact(15);
    let Request::Callback { info, .. } = &mut request else {
        unreachable!("a callback request");
    };
    info.tick = 77;
    info.event_sequence = 5;
    assert_eq!(outcome(&request), committed(vec![tell("tick 77 seq 5")]));
}

#[test]
fn place_break_neighbor_reach_guest() {
    let change = |before_id: &str, after_id: &str, previous_data: Option<&str>| Change {
        pos: p(0),
        actor: Some(ACTOR.to_owned()),
        cause: Cause::Player,
        before_id: before_id.to_owned(),
        after_id: after_id.to_owned(),
        previous_data: previous_data.map(str::to_owned),
    };
    let place = callback(
        p(0),
        Call::Place {
            change: change(AIR, COUNTER, None),
        },
    );
    assert_eq!(outcome(&place), committed(vec![tell("placed")]));
    for (harvest, told) in [(false, "broke 1"), (true, "broke 1 harvested")] {
        let broken = callback(
            p(0),
            Call::Break {
                change: change(COUNTER, AIR, Some("0a")),
                harvest,
            },
        );
        let broken = with_cell(broken, cell(p(0), AIR, false, None));
        assert_eq!(outcome(&broken), committed(vec![tell(told)]));
    }
    let neighbor = callback(
        p(0),
        Call::Neighbor {
            pos: p(0),
            neighbor: up(0),
        },
    );
    assert_eq!(outcome(&neighbor), committed(vec![]));
}

/// x=36 passes its interaction's click on.
#[test]
fn an_interaction_passes_its_click_on() {
    assert_eq!(
        outcome(&interact(36)),
        committed(vec![Op::PassInteraction {}, tell("ok")])
    );
}

/// x=17 replaces the owned `up`, which holds data, with the same block, then reads its data.
#[test]
fn replacing_block_clears_its_data_in_overlay() {
    let request = with_cell(interact(17), cell(up(17), COUNTER, true, Some("0a")));
    assert_eq!(
        outcome(&request),
        committed(vec![
            Op::SetBlock {
                pos: up(17),
                id: COUNTER.to_owned(),
            },
            tell("absent"),
        ])
    );
}

/// Snapshot data that is not hex runs nothing: the guest would have committed.
#[test]
fn malformed_request_is_rejected_unrun() {
    let request = with_cell(interact(0), cell(p(0), COUNTER, true, Some("zz")));
    let outcome = outcome(&request);
    assert!(matches!(outcome, Outcome::Rejected { .. }), "{outcome:?}");
}

/// A player id must be a canonical lowercase hyphenated UUID wherever it appears, or nothing runs:
/// each of these callbacks would commit if it ran. An absent actor is fine.
#[test]
fn non_canonical_player_ids_are_rejected_unrun() {
    let shouted = ACTOR.to_uppercase();
    let place = |actor: Option<String>| {
        callback(
            p(0),
            Call::Place {
                change: Change {
                    pos: p(0),
                    actor,
                    cause: Cause::Player,
                    before_id: AIR.to_owned(),
                    after_id: COUNTER.to_owned(),
                    previous_data: None,
                },
            },
        )
    };
    let with_actor = |mut request: Request, id: Option<String>| {
        let Request::Callback {
            actor, inventory, ..
        } = &mut request
        else {
            unreachable!("a callback request");
        };
        // The adapter snapshots an inventory only for an actor.
        if id.is_none() {
            *inventory = None;
        }
        *actor = id;
        request
    };
    let player = callback(
        p(0),
        Call::Interact {
            player: shouted.clone(),
            pos: p(0),
            face: Face::Up,
            hit: None,
        },
    );
    let malformed = [
        with_actor(interact(0), Some(shouted.clone())),
        player,
        place(Some(shouted)),
    ];
    for request in malformed {
        let outcome = outcome(&request);
        assert!(matches!(outcome, Outcome::Rejected { .. }), "{outcome:?}");
    }
    assert_eq!(outcome(&with_actor(place(None), None)), committed(vec![]));
}

/// A staged client message commits with the result, in the order it was staged.
#[test]
fn staged_send_commits_with_the_result() {
    assert_eq!(
        outcome(&interact(19)),
        committed(vec![
            Op::SetBlockData {
                pos: p(19),
                data: Some("01000000".to_owned()),
            },
            send("probe.counter", 1, vec![Scalar::Integer(1)]),
            tell("count 1 ok"),
        ])
    );
}

#[test]
fn send_to_non_actor_is_denied() {
    assert_eq!(outcome(&interact(20)), committed(vec![tell("denied")]));
}

#[test]
fn oversized_send_is_too_large() {
    assert_eq!(outcome(&interact(21)), committed(vec![tell("too-large")]));
}

/// Lists and records stage like scalars: x=22 sends its item list, 400 records whose JSON is
/// more than twice the original wire's inline limit, in one message.
#[test]
fn staged_send_carries_lists_and_records() {
    assert_eq!(
        outcome(&interact(22)),
        committed(vec![send("probe.items", 1, items(400)), tell("items ok")])
    );
}

/// A client message reaches the guest with its fields in order. Without a focus its callback has
/// no snapshot, so the block read and write are refused, while the echo to the sender is staged.
#[test]
fn client_message_reaches_guest_without_world_access() {
    let payload = vec![
        Scalar::Bool(true),
        Scalar::Integer(-42),
        Scalar::Text("ack".to_owned()),
        Scalar::Choice(3),
    ];
    assert_eq!(
        outcome(&client_message("probe.echo", 7, payload.clone())),
        committed(vec![
            send("probe.echo", 7, payload),
            tell("client probe.echo 7 4 focus none read denied write denied echo ok"),
        ])
    );
}

/// A reply through `send-control` commits like an ordinary send, marked for retained delivery.
#[test]
fn control_reply_commits_as_retained() {
    let payload = vec![Scalar::Text("registry fingerprint".to_owned())];
    let reply = Op::SendClient {
        control: true,
        player: ACTOR.to_owned(),
        channel: "probe.control".to_owned(),
        schema: 1,
        payload: payload.clone(),
    };
    assert_eq!(
        outcome(&client_message("probe.control", 1, payload)),
        committed(vec![
            reply,
            tell("client probe.control 1 1 focus none read denied write denied echo ok"),
        ])
    );
}

/// Lists and records in a client message reach the guest whole and in order, nested as deep as
/// a payload may be, and come back the same in its echo.
#[test]
fn client_message_lists_and_records_reach_guest() {
    let mut deep = Scalar::Choice(1);
    for level in 0..MAX_VALUE_DEPTH {
        deep = if level % 2 == 0 {
            Scalar::List(vec![deep, Scalar::Text(format!("{level}"))])
        } else {
            Scalar::Record(vec![Scalar::Bool(false), deep])
        };
    }
    let payload = [
        items(3),
        vec![Scalar::List(Vec::new()), deep, Scalar::Integer(7)],
    ]
    .concat();
    assert_eq!(
        outcome(&client_message("probe.echo", 2, payload.clone())),
        committed(vec![
            send("probe.echo", 2, payload),
            tell("client probe.echo 2 4 focus none read denied write denied echo ok"),
        ])
    );
}

/// `epoch` tells the guest that its player's client part moved to a new world epoch. Like a
/// client message without a focus it has no snapshot, so the block read and write are refused,
/// while what it resends to the player is staged.
#[test]
fn epoch_reaches_guest_without_world_access() {
    assert_eq!(
        outcome(&epoch()),
        committed(vec![
            send("probe.items", 1, items(2)),
            tell("epoch focus none read denied write denied send ok"),
        ])
    );
}

/// With its player's focus, a client message gets that block's snapshot: the guest sees which
/// block it is, reads it and writes its data, and the write commits before the echo.
#[test]
fn client_message_with_focus_reads_and_writes_it() {
    assert_eq!(
        outcome(&focused(client_message("probe.echo", 7, vec![]), p(0))),
        committed(vec![
            Op::SetBlockData {
                pos: p(0),
                data: Some("01".to_owned()),
            },
            send("probe.echo", 7, vec![]),
            tell("client probe.echo 7 0 focus 0 64 0 read probe:counter write ok echo ok"),
        ])
    );
}

/// An epoch with its player's focus gets that block's snapshot like a client message does.
#[test]
fn epoch_with_focus_reads_and_writes_it() {
    assert_eq!(
        outcome(&focused(epoch(), p(0))),
        committed(vec![
            Op::SetBlockData {
                pos: p(0),
                data: Some("01".to_owned()),
            },
            send("probe.items", 1, items(2)),
            tell("epoch focus 0 64 0 read probe:counter write ok send ok"),
        ])
    );
}

/// Only a client message or an epoch has a focus; x=23 tells what `focus` returns in an
/// `on-interact`.
#[test]
fn block_callbacks_have_no_focus() {
    assert_eq!(outcome(&interact(23)), committed(vec![tell("focus none")]));
}

/// A client message or an epoch comes from its player, who is the callback's actor, carries a
/// snapshot only with a focus, and a client message's values nest at most `MAX_VALUE_DEPTH`
/// deep; otherwise nothing runs, though each of these would commit if it ran.
#[test]
fn malformed_client_message_or_epoch_is_rejected_unrun() {
    let mut too_deep = Scalar::Bool(true);
    for _ in 0..=MAX_VALUE_DEPTH {
        too_deep = Scalar::List(vec![too_deep]);
    }
    let edited = |mut request: Request, edit: fn(&mut Option<String>, &mut Vec<Cell>)| {
        let Request::Callback {
            actor, snapshot, ..
        } = &mut request
        else {
            unreachable!("a callback request");
        };
        edit(actor, snapshot);
        request
    };
    for base in [client_message("probe.echo", 1, vec![]), epoch()] {
        let with = |edit| edited(base.clone(), edit);
        let mut unattributed = focused(base.clone(), p(0));
        if let Request::Callback { actor, .. } = &mut unattributed {
            *actor = None;
        }
        let malformed = [
            unattributed,
            with(|actor, _| *actor = None),
            with(|actor, _| *actor = Some("00000000-0000-0000-0000-000000000000".to_owned())),
            with(|_, snapshot| snapshot.push(cell(p(0), COUNTER, true, None))),
        ];
        for request in malformed {
            let outcome = outcome(&request);
            assert!(matches!(outcome, Outcome::Rejected { .. }), "{outcome:?}");
        }
        assert!(matches!(
            outcome(&with(|_, _| {})),
            Outcome::Committed { .. }
        ));
    }
    let outcome = outcome(&client_message("probe.echo", 1, vec![too_deep]));
    assert!(matches!(outcome, Outcome::Rejected { .. }), "{outcome:?}");
}

/// A node's network reaches past the anchor's chunk column: the probe writes the member count to
/// every member, the far one included, and reads `network` as the adapter snapshotted it.
#[test]
fn network_members_take_data_beyond_the_column() {
    let far = p(40);
    let mut request = with_cell(interact(26), cell(p(26), "probe:node", true, None));
    if let Request::Callback {
        snapshot, network, ..
    } = &mut request
    {
        snapshot.push(cell(far, "probe:node", true, Some("ff")));
        *network = Some(Network {
            blocks: vec![p(26), far],
            truncated: false,
        });
    }
    let mark = |pos| Op::SetBlockData {
        pos,
        data: Some("02".to_owned()),
    };
    assert_eq!(
        outcome(&request),
        committed(vec![
            mark(p(26)),
            mark(far),
            tell("network 2 truncated false wrote 2")
        ])
    );
    assert_eq!(
        outcome(&interact(26)),
        committed(vec![tell("network none")])
    );
}

/// The probe reads the held stack, as plain with its most, and makes its own cell with data and a
/// drop of stone; both are staged as made.
#[test]
fn stacks_are_read_and_made() {
    let mut request = interact(27);
    if let Request::Callback { inventory, .. } = &mut request {
        inventory.as_mut().unwrap().slots[0] = Some(ItemStack {
            id: "minecraft:stone".to_owned(),
            metadata: 0,
            count: 32,
            max_count: 64,
            data: None,
            plain: true,
        });
    }
    let stack = |id: &str, count, data: Option<&str>| NewStack {
        id: id.to_owned(),
        metadata: 0,
        count,
        data: data.map(str::to_owned),
    };
    assert_eq!(
        outcome(&request),
        committed(vec![
            Op::SetSlot {
                slot: 0,
                stack: Some(stack("probe:cell", 1, Some("07"))),
            },
            Op::DropItem {
                pos: up(27),
                stack: stack("minecraft:stone", 2, None),
            },
            tell("held minecraft:stone 32/64 plain true cell ok drop ok"),
        ])
    );
}

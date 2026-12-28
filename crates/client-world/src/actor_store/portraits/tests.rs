use super::*;
use protocol::PackedSkinId;

fn portraits() -> Portraits {
    Portraits {
        spawn: held::spawn,
        ..Default::default()
    }
}

fn id(skin: &PlayerSkin) -> PackedSkinId {
    let PlayerSkin::Packed(skin) = skin else {
        panic!("a packed skin")
    };
    skin.id()
}

/// A server changing one skin faster than heads are drawn leaves one job and one waiting skin.
#[test]
fn replacing_a_waiting_skin_frees_it_and_queues_no_more_work() {
    let mut portraits = portraits();
    let mut replaced = Vec::new();
    for shade in 0..100 {
        let skin = packed_skin(64, shade);
        portraits.draw([1; 16], &skin);
        replaced.push(id(&skin));
    }
    let last = replaced.pop().unwrap();
    assert!(replaced.iter().all(|skin| !skin.is_held()));
    assert!(last.is_held());
    assert_eq!(held::len(), 1);
    assert_eq!(lock(&portraits.queue).waiting.len(), 1);
    held::run_all();
    assert!(!last.is_held());
    assert!(portraits.get(&[1; 16]).unwrap().page().is_some());
}

/// Leaving, clearing the list and dropping the roster each free skins that were still waiting.
#[test]
fn waiting_skins_go_with_their_player_and_roster() {
    let end: [fn(Portraits) -> Option<Portraits>; 3] = [
        |mut portraits| {
            portraits.remove(&[1; 16]);
            Some(portraits)
        },
        |mut portraits| {
            portraits.clear();
            Some(portraits)
        },
        |portraits| {
            drop(portraits);
            None
        },
    ];
    for end in end {
        let mut portraits = portraits();
        let skin = packed_skin(64, 5);
        portraits.draw([1; 16], &skin);
        let waiting = id(&skin);
        drop(skin);
        assert!(waiting.is_held());
        let mut kept = end(portraits);
        assert!(!waiting.is_held(), "the queued job kept the skin");
        held::run_all();
        // The worker that found nothing left starts again for the next skin.
        if let Some(portraits) = &mut kept {
            portraits.draw([2; 16], &packed_skin(64, 6));
            held::run_all();
            assert!(portraits.get(&[2; 16]).unwrap().finished());
        }
    }
}

/// Heads are drawn in turn, and a player who keeps changing neither jumps nor loses their place.
#[test]
fn heads_are_drawn_one_at_a_time_in_order() {
    let mut portraits = portraits();
    for player in 1..=3 {
        portraits.draw([player; 16], &packed_skin(64, player));
    }
    portraits.draw([1; 16], &packed_skin(64, 9));
    let finished = |portraits: &Portraits| {
        (1..=3)
            .filter(|player| portraits.get(&[*player; 16]).unwrap().finished())
            .collect::<Vec<u8>>()
    };
    for drawn in 1..=3 {
        assert_eq!(held::len(), 1);
        held::run_next();
        assert_eq!(finished(&portraits), Vec::from_iter(1..=drawn));
    }
}

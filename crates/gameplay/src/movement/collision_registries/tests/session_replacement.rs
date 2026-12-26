//! A join over any previous session's tables ends like a join over the untouched carrier.

use super::*;

/// The custom blocks and id mode one server sends at StartGame.
struct Session {
    custom: protocol::CustomBlocks,
    hashed: bool,
}

/// One id mode's block count, session blocks and defaults, plus a sample of its collision
/// shapes that ends at the highest id.
fn contents(
    registries: &PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
    session_ids: &[u32],
) -> String {
    let (blocks, defaults) = match mode {
        assets::NetworkIdMode::Sequential => {
            (&registries.interaction_blocks, &registries.session_defaults)
        }
        assets::NetworkIdMode::Hashed => (
            &registries.hashed_interaction_blocks,
            &registries.hashed_session_defaults,
        ),
    };
    let registry = registries.registry(mode);
    let mut ids: Vec<_> = match &blocks.hashes {
        Some(hashes) => hashes.entries().map(|(hash, _)| hash).collect(),
        None => (0..blocks.carrier.len() as u32).collect(),
    };
    ids.extend(blocks.custom.keys().copied());
    ids.sort_unstable();
    let shapes: Vec<_> = ids
        .iter()
        .rev()
        .step_by(64)
        .chain(session_ids)
        .map(|&id| (id, registry.collision_shapes(id)))
        .collect();
    let added: Vec<_> = session_ids.iter().map(|id| blocks.get(id)).collect();
    format!("{} {shapes:?} {added:?} {defaults:?}", ids.len())
}

/// Tables built for one id mode join like full ones and hold nothing for the other mode.
#[test]
fn single_mode_tables_match_the_carrier_and_leave_the_other_mode_empty() {
    use assets::NetworkIdMode::{Hashed, Sequential};
    let version = active_content_registry_protocol();
    let preg = include_bytes!("../../../../../assets/data/block-physics-v2259.bin");
    let records = assets::read_registry_for_protocol(BREG_V2259, version).unwrap();
    let carrier = bind(BREG_V2259, preg, version).unwrap();
    assert!(Arc::ptr_eq(
        &carrier.interaction_blocks.carrier,
        &carrier.hashed_interaction_blocks.carrier
    ));
    assert!(Arc::ptr_eq(
        &carrier.canonical_states.carrier,
        &carrier.hashed_canonical_states.carrier
    ));
    for record in &records {
        let seq = record.sequential_id;
        let hash = record.network_hash;
        assert!(std::ptr::eq(
            carrier.interaction_blocks.get(&seq).unwrap(),
            carrier.hashed_interaction_blocks.get(&hash).unwrap()
        ));
        assert_eq!(
            carrier.registry(Sequential).movement_facts(seq),
            carrier.registry(Hashed).movement_facts(hash)
        );
    }
    let custom = protocol::CustomBlocks {
        blocks: Arc::from([custom_block("test:cube", 3)]),
        ..Default::default()
    };
    for (mode, other) in [(Sequential, Hashed), (Hashed, Sequential)] {
        let mut alone = PhysicsCollisionRegistries::from_assets_for_mode(
            BREG_V2259, &records, preg, version, mode,
        )
        .unwrap();
        assert!(alone.is_complete());
        assert!(alone.has_mode(mode));
        assert!(!alone.has_mode(other));

        let mut full = carrier.clone();
        let expected = full.begin_session_blocks(&custom, mode == Hashed);
        let registration = alone.begin_session_blocks(&custom, mode == Hashed);
        assert!(registration.supported);
        assert_eq!(format!("{registration:?}"), format!("{expected:?}"));
        assert!(contents(&alone, mode, &[]) == contents(&full, mode, &[]));

        let (blocks, states) = match other {
            Sequential => (&alone.interaction_blocks, &alone.canonical_states),
            Hashed => (
                &alone.hashed_interaction_blocks,
                &alone.hashed_canonical_states,
            ),
        };
        assert!(blocks.carrier.is_empty() && states.carrier.is_empty() && blocks.custom.is_empty());
        assert!(records.iter().all(|record| {
            let id = match other {
                Sequential => record.sequential_id,
                Hashed => record.network_hash,
            };
            !alone.registry(other).contains_runtime_id(id)
        }));
        let unbuilt = alone.begin_session_blocks(&Default::default(), other == Hashed);
        assert!(!unbuilt.supported);
    }
}

#[test]
fn a_join_replaces_any_previous_session_like_a_join_over_the_carrier() {
    let version = active_content_registry_protocol();
    let carrier = bind(
        BREG_V2259,
        include_bytes!("../../../../../assets/data/block-physics-v2259.bin"),
        version,
    )
    .unwrap();
    let mut partial_box = custom_block("test:slab", 2);
    partial_box.collision_boxes = Some(Arc::from([protocol::CustomBox {
        min: [0.0; 3],
        max: [1.0, 0.5, 1.0],
    }]));
    let mut clashing = [
        custom_block("test:cube", 1),
        custom_block("minecraft:stone", 1),
    ];
    clashing.sort_by_key(protocol::CustomBlock::sort_key);
    let palettes = [
        Vec::new(),
        vec![custom_block("test:cube", 3)],
        vec![partial_box],
        clashing.to_vec(),
    ];
    let first = carrier.sequential_count as u32;
    let sequential_ids: Vec<u32> = (first..first + 4).collect();
    let hashes: Vec<u32> = palettes
        .iter()
        .flatten()
        .flat_map(protocol::CustomBlock::hashed_states)
        .map(|state| state.hash)
        .collect();
    let sessions: Vec<Session> = palettes
        .into_iter()
        .flat_map(|blocks| {
            let custom = protocol::CustomBlocks {
                blocks: blocks.into(),
                ..Default::default()
            };
            [false, true].map(|hashed| Session {
                custom: custom.clone(),
                hashed,
            })
        })
        .collect();
    let snapshot = |registries: &PhysicsCollisionRegistries| {
        [
            contents(
                registries,
                assets::NetworkIdMode::Sequential,
                &sequential_ids,
            ),
            contents(registries, assets::NetworkIdMode::Hashed, &hashes),
        ]
    };
    let join = |base: &PhysicsCollisionRegistries, session: &Session| {
        let mut joined = base.clone();
        let registration = joined.begin_session_blocks(&session.custom, session.hashed);
        (joined, format!("{registration:?}"))
    };
    let untouched = snapshot(&carrier);
    let fresh: Vec<_> = sessions
        .iter()
        .map(|session| {
            let (joined, registration) = join(&carrier, session);
            (snapshot(&joined), registration)
        })
        .collect();

    for (previous, (previous_contents, _)) in sessions.iter().zip(&fresh) {
        let (base, _) = join(&carrier, previous);
        for (next, (next_contents, next_registration)) in sessions.iter().zip(&fresh) {
            let (joined, registration) = join(&base, next);
            let [sequential, hashed] = snapshot(&joined);
            // A sequential join leaves the hashed table as the previous session built it.
            let expected_hashed = if next.hashed {
                next_contents
            } else {
                previous_contents
            };
            assert!(sequential == next_contents[0]);
            assert!(hashed == expected_hashed[1]);
            assert_eq!(&registration, next_registration);
        }
        assert!(snapshot(&base) == *previous_contents);
    }
    assert!(snapshot(&carrier) == untouched);
}

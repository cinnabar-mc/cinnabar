//! Remote assembly admission on the isolated held-block fixture.
use super::*;
use crate::presentation::equipment::tests::held_animation_tests::{owner, owner_rig};

/// Draws one player with advancing owner metadata, then compares with a fresh evaluation.
fn draw(
    runtime: &mut EquipmentRuntime,
    body: &ActorRigSubmission,
    item: &WornItem,
    retained: &mut RemoteLayers,
    frame: u64,
) -> bool {
    let mut owner = owner();
    owner.kind = protocol::ActorKind::Player {
        uuid: [2; 16],
        username: "fixture".into(),
    };
    let names = [Box::<str>::from("rightItem")];
    let mut rig = owner_rig(&owner, &names);
    rig.completed_tick = frame;
    let mut body = body.clone();
    body.input.completed_tick = frame;
    body.input.reset_generation = frame;
    body.input.identity.movement_revision = frame;
    body.world_from_actor[0][3] += frame as f32;
    body.position_remainder[0] = frame as f32 * 0.0001;
    body.light = render_model::pack_actor_light(frame as u8, 12);
    let input = ActorEquipmentInput {
        main: Some(item.clone()),
        ..Default::default()
    };
    let animation = EquipmentAnimation {
        owner: &owner,
        rig: &rig,
        frame_alpha: frame as f32 * 0.1,
        delta_seconds: 0.01,
    };
    runtime.begin_frame();
    let ((hit, actual), allocations) = test_alloc::count(|| {
        let (wings, replay) = runtime.remote_layers(
            &body,
            &input,
            render_api::DEFAULT_COMBAT_VISUALS,
            animation,
            retained,
            (frame, true),
        );
        assert!(!wings);
        if let Some(mut draws) = replay {
            let draw = draws.next().unwrap();
            assert!(draws.next().is_none());
            assert!(runtime.layers.is_empty());
            (true, draw)
        } else {
            (false, runtime.drain_layers().next().unwrap())
        }
    });
    if hit {
        assert_eq!(allocations, 0);
    }
    let fresh = &runtime.layers_for(&body, &input, Some(animation))[0];
    assert_eq!(actual.location, fresh.location);
    assert_eq!(actual.submission, fresh.submission);
    assert!(crate::reuse_check::same_debug(
        &actual.submission,
        &fresh.submission
    ));
    runtime.layers.clear();
    hit
}

#[test]
fn ordinary_and_retained_blocks_replay_until_terrain_or_session_replacement() {
    for retained_state in [false, true] {
        let (mut runtime, body, mut item) = block_fixture();
        item.enchanted = true;
        if retained_state {
            let HeldKind::Block(visual) = item.kind else {
                unreachable!()
            };
            item.kind = HeldKind::RetainedBlock {
                state: Some(visual),
                item: None,
            };
        }
        let mut retained = RemoteLayers::default();
        let mut sample = |runtime: &mut EquipmentRuntime, frame| {
            draw(runtime, &body, &item, &mut retained, frame)
        };
        assert!(!sample(&mut runtime, 1));
        assert!(sample(&mut runtime, 2));
        let mut changed = runtime.artwork.blocks.clone();
        Arc::make_mut(&mut changed.source).models.clear();
        runtime.set_block_items(Some(&changed));
        assert!(!sample(&mut runtime, 3));
        assert!(sample(&mut runtime, 4));
        runtime.set_session_items(None, None, Vec::new());
        assert!(!sample(&mut runtime, 5));
        assert!(sample(&mut runtime, 6));
        let mut entities = runtime.block_entities.held.clone();
        entities.identity = Some([3; 32]);
        runtime.set_block_entity_artwork(Some(&entities));
        assert!(!sample(&mut runtime, 7));
        assert!(sample(&mut runtime, 8));
        assert!(
            !sample(&mut runtime, 10),
            "a missed dressing invalidates the pose proof"
        );
    }
}

#[test]
fn dials_block_entities_and_flipbooks_cannot_replay_even_with_a_drawable_cube() {
    for identifier in [
        "minecraft:clock",
        "minecraft:compass",
        "minecraft:chest",
        "minecraft:conduit",
        "test:flipbook",
    ] {
        let (mut runtime, body, mut item) = block_fixture();
        item.identifier = identifier.into();
        if identifier == "test:flipbook" {
            Arc::make_mut(&mut runtime.artwork.blocks.source)
                .animations
                .insert(
                    0,
                    Arc::new(render_model::equipment::blocks::SheetAnimation {
                        tracks: Vec::new(),
                    }),
                );
        }
        let mut retained = RemoteLayers::default();
        for frame in 1..=2 {
            assert!(
                !draw(&mut runtime, &body, &item, &mut retained, frame),
                "{identifier}"
            );
        }
    }
}

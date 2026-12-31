use super::*;

#[test]
fn remote_player_at_twenty_four_blocks_keeps_high_cadence() {
    let lobby = Lobby::new(1, |_| 24.0);
    assert_eq!(lobby.paced(1, 0.2).animation_work().high, 1);
}

#[test]
fn pack_pose_and_retained_scene_wake_within_a_half_refresh() {
    let assets = layered_mob(MolangQuery::LifeTime, MolangOp::LoadVariable(SWAY));
    let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
    store.set_pack(Some((assets, vec![0])));
    let actor = TestActor::default();
    store.insert(1, 0, &actor);
    let lobby = Lobby::settle(store, HashMap::from([(1, actor)]), 0.0, |_| 24.0);
    assert!(lobby.store.rigs.values().next().unwrap().pack);
    // Draws 2 through 5 share actor 1's slot. Keep frame numbers consecutive
    // so only elapsed time distinguishes a quarter refresh from a half.
    let lod = |frame, draw| AnimationLod {
        frame,
        refresh: FrameRate::from_hz(75),
        ..AnimationLod::at_fps(draw, 1, 300)
    };
    let start = lod(1, 2);
    let quarter = lod(2, 3);
    let half_later = lod(3, 5);
    assert_eq!(
        AnimationTier::High.slot(1, &start),
        AnimationTier::High.slot(1, &half_later)
    );
    let first = lobby.frame(Some(start), 0.1);
    assert_eq!(first.animation_work().high, 1);
    assert!(first.next_animation_wakeup().unwrap() > quarter.now);
    let held = lobby.frame(Some(quarter), 0.25);
    assert_eq!(held.animation_work().held, 1);
    let wake = held.next_animation_wakeup().unwrap();
    assert!(lod(3, 4).now < wake && wake <= half_later.now);
    assert_eq!(lobby.frame(Some(half_later), 0.4).animation_work().held, 0);
}

#[test]
fn sixty_fps_draws_sample_medium_each_frame_and_low_every_other_frame() {
    let lobby = Lobby::new(3, |id| match id {
        1 => 24.0,
        2 => 60.0,
        _ => 90.0,
    });
    let sample = |index| {
        lobby
            .frame(Some(AnimationLod::at_fps(index, 3, 60)), index as f32 / 3.0)
            .animation_work()
    };
    let first = sample(0);
    assert_eq!((first.high, first.medium, first.low_frequency), (1, 1, 1));
    assert_eq!(sample(1).held + sample(2).held, 1);
}

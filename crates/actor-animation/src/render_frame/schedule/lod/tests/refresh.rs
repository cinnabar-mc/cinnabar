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
    let lod = |frame| AnimationLod {
        refresh: FrameRate::from_hz(75),
        ..AnimationLod::at_fps(frame, 1, 300)
    };
    assert_eq!(
        AnimationTier::High.slot(1, &lod(1)),
        AnimationTier::High.slot(1, &lod(2))
    );
    let first = lobby.frame(Some(lod(1)), 0.1);
    assert_eq!(first.animation_work().high, 1);
    assert!(first.next_animation_wakeup().unwrap() <= lod(2).now);
    let next = lobby.frame(Some(lod(2)), 0.25);
    assert_eq!(next.animation_work().held, 0);
    let following = lobby.frame(Some(lod(3)), 0.4);
    assert_eq!(following.animation_work().held, 0);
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

use super::*;

#[test]
fn projection_limits_extraction_to_the_nearest_tags_and_reuses_their_text() {
    let count = MAX_PRESENTED_NAMETAGS * 3;
    let score = "A\n"
        .repeat(protocol::MAX_ACTOR_METADATA_STRING_BYTES / "A\n".len())
        .into();
    let stream = actor_stream(count, Some(score), 0);
    let mut cache = NametagTextCache::default();
    let boards = ui::ScoreboardStore::default();
    let project = |cache: &mut NametagTextCache, show_players| {
        project_nametags(
            cache,
            &boards,
            stream.authority().nametag_ui(),
            view(Vec3::new(0.0, 1.62, 5.0)),
            None,
            0.5,
            show_players,
            |_| true,
        )
    };
    let (first, cold_allocations) = test_alloc::count(|| project(&mut cache, true));
    assert_eq!(first.len(), MAX_PRESENTED_NAMETAGS);
    assert_eq!(
        first.iter().map(|tag| tag.runtime_id).collect::<Vec<_>>(),
        (count - MAX_PRESENTED_NAMETAGS + 1..=count)
            .rev()
            .map(|id| id as u64)
            .collect::<Vec<_>>()
    );
    assert!(cold_allocations <= MAX_PRESENTED_NAMETAGS * MAX_NAMETAG_LINES * 2);
    let (second, warm_allocations) = test_alloc::count(|| project(&mut cache, true));
    assert_eq!(second.len(), MAX_PRESENTED_NAMETAGS);
    assert!(warm_allocations < MAX_PRESENTED_NAMETAGS);
    assert!(
        first
            .iter()
            .zip(&second)
            .all(|(first, second)| Arc::ptr_eq(&first.lines, &second.lines))
    );
    assert!(project(&mut cache, false).is_empty());
    assert!(cache.entries.is_empty());
}

#[test]
fn cached_text_refreshes_pose_visibility_name_score_and_score_distance() {
    let mut actor = actor();
    actor
        .metadata
        .insert(METADATA_SCORE, ActorMetadataValue::String("7 wins".into()));
    let boards = ui::ScoreboardStore::default();
    let name = Arc::from("Name");
    let eye = Vec3::new(0.0, 1.62, 5.0);
    let mut cache = NametagTextCache::default();
    let first = cache
        .extract(
            &actor,
            view(eye),
            None,
            Arc::clone(&name),
            Some(&boards),
            0.5,
        )
        .unwrap();
    actor.position[0] = 1.0;
    actor.metadata.insert(
        0,
        ActorMetadataValue::Flags(
            (1 << ActorFlag::Sneaking.wire_value()) | (1 << ActorFlag::ShowName.wire_value()),
        ),
    );
    actor.metadata.insert(38, ActorMetadataValue::Float(2.0));
    let (moved, allocations) = test_alloc::count(|| {
        cache
            .extract(
                &actor,
                view(eye),
                None,
                Arc::clone(&name),
                Some(&boards),
                0.5,
            )
            .unwrap()
    });
    assert_eq!(allocations, 0);
    assert!(Arc::ptr_eq(&first.lines, &moved.lines));
    assert_ne!(first.position, moved.position);
    assert_eq!(
        moved.position.y,
        2.0 * DEFAULT_HEIGHT + HEAD_CLEARANCE - SNEAK_PLAYER_Y_OFFSET
    );
    assert!(moved.depth_tested);
    assert_eq!(moved.text_alpha, DIM_TEXT_ALPHA);
    actor.metadata.insert(
        0,
        ActorMetadataValue::Flags(1 << ActorFlag::Invisible.wire_value()),
    );
    assert!(
        cache
            .extract(
                &actor,
                view(eye),
                None,
                Arc::clone(&name),
                Some(&boards),
                0.5
            )
            .is_none()
    );
    actor.metadata.remove(&0);
    actor
        .metadata
        .insert(METADATA_SCORE, ActorMetadataValue::String("8 wins".into()));
    let changed = cache
        .extract(
            &actor,
            view(eye),
            None,
            Arc::clone(&name),
            Some(&boards),
            0.5,
        )
        .unwrap();
    assert_eq!(changed.lines[1].as_ref(), "8 wins");
    let far = cache
        .extract(
            &actor,
            view(Vec3::new(0.0, 1.62, 20.0)),
            None,
            Arc::clone(&name),
            Some(&boards),
            0.5,
        )
        .unwrap();
    assert_eq!(far.lines.len(), 1);
    let renamed = cache
        .extract(&actor, view(eye), None, "Other".into(), Some(&boards), 0.5)
        .unwrap();
    assert_eq!(renamed.lines[0].as_ref(), "Other");
    actor
        .metadata
        .insert(METADATA_SCORE, ActorMetadataValue::String("".into()));
    assert_eq!(
        cache
            .extract(&actor, view(eye), None, name, Some(&boards), 0.5)
            .unwrap()
            .lines
            .len(),
        1
    );
}

#[test]
fn cached_below_name_scores_follow_scoreboard_updates_and_clears() {
    let actor = actor();
    let mut boards = ui::ScoreboardStore::default();
    boards
        .apply(
            1,
            ui::ScoreboardEvent::DisplayObjective {
                display_slot: "belowname".into(),
                objective_name: "wins".into(),
                display_name: "wins".into(),
                criteria_name: "dummy".into(),
                sort_order: 0,
            },
        )
        .unwrap();
    let mut cache = NametagTextCache::default();
    let name = Arc::from("Name");
    let eye = Vec3::new(0.0, 1.62, 5.0);
    for (sequence, score) in [(2, 7), (3, 8)] {
        boards
            .apply(
                sequence,
                ui::ScoreboardEvent::Scores {
                    entries: Arc::from([ui::ScoreEntry {
                        action: ui::ScoreAction::Change,
                        scoreboard_id: 1,
                        objective_name: "wins".into(),
                        score,
                        owner: ui::ScoreOwner::Player(actor.unique_id),
                    }]),
                },
            )
            .unwrap();
        let tag = cache
            .extract(
                &actor,
                view(eye),
                None,
                Arc::clone(&name),
                Some(&boards),
                0.5,
            )
            .unwrap();
        assert_eq!(tag.lines[1].as_ref(), format!("{score} wins"));
    }
    boards.clear();
    assert_eq!(
        cache
            .extract(&actor, view(eye), None, name, Some(&boards), 0.5)
            .unwrap()
            .lines
            .len(),
        1
    );
}

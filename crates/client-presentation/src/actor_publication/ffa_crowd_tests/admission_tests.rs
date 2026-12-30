//! Warm admission must preserve the ordered draws and the current camera's culling decisions.
use super::*;

#[test]
fn moving_crowd_reuses_reach_and_local_bounds_until_equipment_changes() {
    let (mut warm, mut cold) = (Arena::new(), Arena::new());
    let sessions = [&warm, &cold].map(|arena| arena.stream.authority().actor_session_id());
    for step in 0..5 {
        for arena in [&mut warm, &mut cold] {
            match step {
                2 => arena.submit(hand_event(PLAYERS, Default::default())),
                3 => arena.tick(),
                4 => arena.submit(hand_event(PLAYERS, enchanted(SWORD))),
                _ => {}
            }
        }
        // A clear sight normally skips even the reach lookup. Exercise the next proof.
        warm.caches.scratch.clear_sights();
        cold.caches.scratch.invalidate_assemblies();
        let alpha = 0.2 + step as f32 * 0.05;
        let expected = cold.draw(alpha, Some(1000), None, 0);
        bodies::REUSED_BOUNDS.set(0);
        let actual = warm.draw(alpha, Some(1000), None, 0);
        assert_same_draws(&actual, &expected, sessions);
        if step == 1 {
            assert!(bodies::REUSED_BOUNDS.get() > 0);
            assert_eq!(warm.caches.scratch.reach_hits(), PLAYERS as usize);
        }
    }
}

#[test]
fn custom_skin_slots_are_pinned_until_the_geometry_cache_resets() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = crowd_world(&assets, PLAYERS, |id| skin(id, true), |id| feet(id, 0));
    let mut caches = Caches::default();
    let mut expected = None;
    for pass in 0..3 {
        if pass == 2 {
            caches.skin_rigs = Default::default();
        }
        let before = SkinRigCache::registration_probes();
        let (mut sampled, geometries) = caches.sample(&stream, &artwork, 0.5);
        let registrations = if pass == 1 { 0 } else { PLAYERS as usize };
        assert_eq!(SkinRigCache::registration_probes() - before, registrations);
        assert_eq!(geometries.len(), registrations);
        assert_eq!(sampled.remotes.len(), PLAYERS as usize);
        if let Some(expected) = &expected {
            assert_eq!(&sampled.remotes, expected);
        } else {
            expected = Some(std::mem::take(&mut sampled.remotes));
        }
        caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
    }
}

/// A reassigned slot costs a still body one registration, not one on every later frame.
#[test]
fn a_replayed_body_keeps_the_slot_its_model_was_readmitted_to() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = crowd_world(&assets, PLAYERS, |id| skin(id, true), |id| feet(id, 0));
    let mut caches = Caches::default();
    let mut registrations = Vec::new();
    for pass in 0..4 {
        if pass == 2 {
            // A far player's model takes the first slot, which moves every nearer one along.
            caches.skin_rigs = Default::default();
            let far = stream.authority().actor_rig(PLAYERS).unwrap();
            let geometry = far.skin_geometry.unwrap();
            assert!(
                caches
                    .skin_rigs
                    .rig(geometry, far.skin_mesh, |_| {})
                    .is_some()
            );
        }
        let before = SkinRigCache::registration_probes();
        let (sampled, _) = caches.sample(&stream, &artwork, 0.5);
        registrations.push(SkinRigCache::registration_probes() - before);
        assert_eq!(sampled.remotes.len(), PLAYERS as usize);
        caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
    }
    let everyone = PLAYERS as usize;
    assert_eq!(registrations, [everyone, 0, everyone, 0]);
}

/// Samples with a fresh terrain proof each time while retaining the actors and their equipment.
fn visible(caches: &mut Caches, stream: &WorldStream, artwork: &ActorArtworkPages) -> Vec<u64> {
    caches.scratch.clear_sights();
    let (sampled, _) = caches.sample(stream, artwork, 0.5);
    let ids = sampled
        .remotes
        .iter()
        .map(|body| body.submission.input.identity.runtime_id)
        .collect();
    caches.scratch.recycle(
        sampled.java_posed,
        sampled.remote_skin_layers,
        sampled.remote_equipment,
        sampled.remotes,
    );
    ids
}

#[test]
fn a_live_line_emote_hat_or_cape_changes_only_its_wearers_wall_proof() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let mut stream = crowd_world(&assets, PLAYERS, |id| skin(id, false), |_| FEET);
    seed_equipment(&mut stream);
    let mut caches = Caches {
        equipment: Some(equipment(None)),
        wall: Some(narrow_wall),
        cape_reach: 1.25,
        ..Default::default()
    };
    assert!(visible(&mut caches, &stream, &artwork).is_empty());
    stream
        .submit(PLAYERS + 2, hand_event(5, stack(SWORD)))
        .unwrap();
    assert_eq!(visible(&mut caches, &stream, &artwork), [5]);
    let spawn = |id| stream.authority().actor(id).unwrap().spawn_revision;
    caches.remote_emotes.push(RemoteEmote {
        runtime_id: 2,
        spawn_revision: spawn(2),
        emote: cosmetics::test_support::playback_emote(),
        elapsed: 0.1,
    });
    caches.remote_hats.push(RemoteHat {
        runtime_id: 3,
        spawn_revision: spawn(3),
        hat: render_model::hats::fixture::rigid(),
    });
    let protocol::PlayerSkin::Standard(mut replacement) = skin(900, false) else {
        unreachable!()
    };
    replacement.cape = Some(render_api::CapeImage {
        width: 64,
        height: 32,
        rgba8: [50, 180, 90, 255].repeat(64 * 32).into(),
    });
    let change_skin = |skin| {
        WorldEvent::Actor(ActorEvent::Skin {
            uuid: 4_u128.to_le_bytes(),
            skin,
        })
    };
    stream
        .submit(
            PLAYERS + 3,
            change_skin(protocol::PlayerSkin::Standard(replacement)),
        )
        .unwrap();
    prepare_player_crowd(&mut stream, PLAYERS as usize);
    let hook = hook_behind_camera(1);
    let unique_id = hook.unique_id;
    stream
        .submit(PLAYERS + 4, WorldEvent::Actor(ActorEvent::Spawn(hook)))
        .unwrap();
    assert_eq!(visible(&mut caches, &stream, &artwork), [1, 2, 3, 4, 5]);
    caches.wall = Some(wide_wall);
    assert_eq!(visible(&mut caches, &stream, &artwork), [1, 2]);
    caches.remote_emotes.clear();
    caches.remote_hats.clear();
    stream
        .submit(
            PLAYERS + 5,
            WorldEvent::Actor(ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id,
            })),
        )
        .unwrap();
    stream
        .submit(PLAYERS + 6, change_skin(skin(4, false)))
        .unwrap();
    stream
        .submit(PLAYERS + 7, hand_event(5, Default::default()))
        .unwrap();
    prepare_player_crowd(&mut stream, PLAYERS as usize);
    caches.wall = Some(narrow_wall);
    assert!(visible(&mut caches, &stream, &artwork).is_empty());
    caches.wall = None;
    assert_eq!(
        visible(&mut caches, &stream, &artwork).len(),
        PLAYERS as usize
    );
}

/// Gives the farthest player a model of their own, whose joints a dance can bend.
fn jointed_skin(id: u64) -> protocol::PlayerSkin {
    let mut skin = skin(id, false);
    if id == PLAYERS
        && let protocol::PlayerSkin::Standard(skin) = &mut skin
    {
        let limbs = folded_armour_tests::LIMBS;
        let bones = format!(
            r#"{limbs},{{"name":"head","parent":"body","pivot":[0,24,0]}},
            {{"name":"rightItem","parent":"rightArm","pivot":[-6,15,1]}}"#
        );
        skin.geometry = Some(Arc::new(render_api::SkinGeometrySource {
            resource_patch: r#"{"geometry":{"default":"geometry.jointed"}}"#.into(),
            geometry_data: folded_armour_tests::geometry("geometry.jointed", &bones).into(),
            animations: Arc::from([]),
        }));
    }
    skin
}

/// A dancer wears the folded model, so no standing assembly may replay during or just after it.
#[test]
fn a_dance_swaps_replayed_armor_for_the_folded_model_and_back() {
    let id = PLAYERS;
    let arena = || Arena::with_skins(pack_files(), jointed_skin);
    let (mut warm, mut cold) = (arena(), arena());
    let sessions = [&warm, &cold].map(|arena| arena.stream.authority().actor_session_id());
    let authored = render_model::equipment_rig_id(
        render_model::find_geometry_index(&warm.entities, "geometry.fixture.armor").unwrap(),
    );
    let folded = render_model::folded_equipment_rig_id(authored);
    let emote = cosmetics::test_support::playback_emote();
    for (dancing, rig) in [(false, authored), (true, folded), (false, authored)] {
        let mut replays = 0;
        for frame in 0..3_u8 {
            for arena in [&mut warm, &mut cold] {
                let actor = arena.stream.authority().actor(id).unwrap();
                let dance = RemoteEmote {
                    runtime_id: id,
                    spawn_revision: actor.spawn_revision,
                    emote,
                    elapsed: 0.1 + f64::from(frame) * 0.05,
                };
                arena.caches.remote_emotes = dancing.then_some(dance).into_iter().collect();
            }
            cold.caches.scratch.invalidate_assemblies();
            let expected = cold.draw(0.5, Some(1000), None, 0);
            let actual = warm.draw(0.5, Some(1000), None, 0);
            assert_same_draws(&actual, &expected, sessions);
            let armor: Vec<_> = actual
                .batch
                .submissions
                .iter()
                .map(|draw| &draw.input)
                .filter(|input| {
                    input.identity.runtime_id == id && is_armor_layer(input.identity.layer)
                })
                .map(|input| input.rig)
                .collect();
            assert_eq!(armor, [rig; ARMOR.len()], "dancing: {dancing}");
            let replayed = actual.replayed.contains(&id);
            assert!(
                frame > 0 || !replayed,
                "dancing: {dancing} replayed the last assembly"
            );
            replays += usize::from(replayed);
        }
        assert_eq!(replays > 0, !dancing, "dancing: {dancing}");
    }
}

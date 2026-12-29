use protocol_ids::{ActorDataKey, ActorFlag, Attribute};
use std::sync::Arc;

use protocol::{ActorEvent, ActorKind, PlayerListEntry, PlayerListUpdateEvent, PlayerSkin};
use render_api::StandardSkin;

use super::{ActorApplyResult, ActorStore, LocalPlayerFeed, tests::player_move};

fn standard_skin(byte: u8) -> PlayerSkin {
    PlayerSkin::Standard(StandardSkin {
        geometry: None,
        cape: None,
        width: 64,
        height: 64,
        rgba8: vec![byte; 64 * 64 * 4].into(),
    })
}

fn fed_skin() -> PlayerSkin {
    standard_skin(9)
}

fn list_add(uuid: [u8; 16], unique_id: i64, skin: PlayerSkin) -> ActorEvent {
    ActorEvent::PlayerList(PlayerListUpdateEvent {
        entries: Arc::from([PlayerListEntry::Add {
            uuid,
            unique_id,
            username: "local".into(),
            verified: true,
            xuid: "".into(),
            skin,
        }]),
    })
}

fn profile_skin(store: &ActorStore, runtime_id: u64) -> Option<PlayerSkin> {
    store.player_profile(runtime_id).map(|p| p.skin.clone())
}

/// Supplies a local rig pose without predicted item use or movement flags.
pub(super) fn local_feed(x: f32, yaw: f32) -> LocalPlayerFeed {
    LocalPlayerFeed {
        game_mode: None,
        prefer_client_skin: false,
        uuid: [5; 16],
        username: "local".into(),
        skin: fed_skin(),
        position: [x, 64.0, 0.0],
        velocity: [0.0; 3],
        on_ground: true,
        flying: false,
        gliding: false,
        swimming: false,
        spinning: false,
        fall_fly_ticks: 0,
        yaw,
        head_yaw: yaw,
        pitch: 0.0,
        main_hand: None,
        off_hand: None,
        equipment_count: 0,
        slot_network_ids: Default::default(),
        held_network_ids: [0; 2],
        held_variants: Default::default(),
        main_hand_metadata: 0,
        main_hand_stack_id: None,
        main_hand_slot: 0,
        bedrock_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
        java_swing_ticks: actor_animation::ACTOR_SWING_TICKS,
        teleported: false,
        first_person: false,
        view_bobbing: true,
        sneaking: false,
        sprinting: false,
        item_use: Default::default(),
    }
}

#[test]
fn local_pose_feeds_and_identity_filters_refresh_collision_snapshots() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, 10, &feed);
    store.apply(
        1,
        1,
        ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 1,
            metadata: [protocol::ActorMetadata {
                key: ActorDataKey::FlagsTwo.wire_value(),
                value: protocol::ActorMetadataValue::FlagsExtended(
                    1 << (ActorFlag::Collidable.wire_value() - 64),
                ),
            }]
            .into(),
            properties: [].into(),
            tick: 0,
        }),
    );
    let excluded = store.movement_collider_snapshot(1, 10);
    assert!(excluded.is_empty());
    let original = store.movement_collider_snapshot(2, 20);
    assert_eq!(original.len(), 1);
    feed.position[0] = 4.0;
    feed.teleported = true;
    store.sync_local_player(1, 10, &feed);
    let teleported = store.movement_collider_snapshot(2, 20);
    assert_ne!(original, teleported);
    assert_eq!(
        teleported[0].bounds,
        store.get(1).unwrap().movement_collision_bounds().unwrap()
    );
    feed.position[0] = 8.0;
    feed.teleported = false;
    store.sync_local_player(1, 10, &feed);
    assert!(Arc::ptr_eq(
        &teleported,
        &store.movement_collider_snapshot(2, 20)
    ));
    store.advance_interpolation_ticks(1);
    assert_eq!(
        store.movement_collider_snapshot(2, 20)[0].bounds,
        store.get(1).unwrap().movement_collision_bounds().unwrap()
    );
    assert_ne!(teleported, store.movement_collider_snapshot(2, 20));
    assert!(store.movement_collider_snapshot(1, 10).is_empty());
    assert_eq!(
        (original[0].bounds.0[0] + original[0].bounds.1[0]) * 0.5,
        0.0
    );
}

#[test]
fn local_cape_flap_survives_frames_that_advance_multiple_actor_ticks() {
    for ticks in [1, 2, 3, 5] {
        let assets = actor_animation::test_support::counting_random_assets_for("minecraft:player");
        let mut store = ActorStore::new_with_entity_assets(1, 0, assets);
        store.exclude_remote_state_for(1);
        let mut feed = local_feed(0.0, 0.0);
        store.sync_local_player(1, -100, &feed);
        store.advance_interpolation_frame(1);
        feed.position[0] += ticks as f32 * 0.1;
        feed.velocity = [0.1, 0.0, 0.0];
        store.sync_local_player(1, -100, &feed);
        store.advance_interpolation_frame(ticks);
        let rig = store.actor_rig(1).unwrap();
        assert!(rig.pose_evaluated);
        let flap = rig
            .particle_queries(store.get(1).unwrap(), 1.0, 0)
            .query("cape_flap_amount");
        assert!((flap - 0.4).abs() < 1e-6, "{ticks} ticks");
        feed.velocity = [0.0; 3];
        store.sync_local_player(1, -100, &feed);
        store.advance_interpolation_frame(ticks);
        assert_eq!(
            store
                .actor_rig(1)
                .unwrap()
                .particle_queries(store.get(1).unwrap(), 1.0, 0)
                .query("cape_flap_amount"),
            0.0
        );
    }
}

#[test]
fn local_feed_overrides_only_the_predicted_sneak_and_sprint_flags() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    feed.sneaking = true;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(1) && !store.get(1).unwrap().flag(3));
    feed.sneaking = false;
    feed.sprinting = true;
    store.sync_local_player(1, -100, &feed);
    let actor = store.get(1).unwrap();
    assert!(!actor.flag(1) && actor.flag(3));
}

#[test]
fn local_feed_game_mode_refreshes_the_rig_on_a_frame_without_a_fixed_tick() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    feed.game_mode = Some(protocol::PlayerGameMode::Survival);
    store.sync_local_player(1, -100, &feed);
    store.local_feed.local_view_dirty = false;
    feed.game_mode = Some(protocol::PlayerGameMode::Spectator);
    store.sync_local_player(1, -100, &feed);
    assert!(store.local_feed.local_view_dirty);
    assert_eq!(
        store.get(1).unwrap().player_game_mode,
        Some(protocol::GameModeUpdate::Explicit(
            protocol::PlayerGameMode::Spectator
        ))
    );
    store.local_feed.local_view_dirty = false;
    store.sync_local_player(1, -100, &feed);
    assert!(!store.local_feed.local_view_dirty);
}

#[test]
fn local_flight_fact_clears_when_the_actor_session_or_dimension_is_reset() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    feed.flying = true;
    store.sync_local_player(1, -1, &feed);
    assert!(store.local_feed.local_flying);
    store.begin_session(2, 0);
    assert!(!store.local_feed.local_flying);
    store.sync_local_player(1, -1, &feed);
    assert!(store.local_feed.local_flying);
    assert_eq!(store.reset_dimension(2, 1, 1), ActorApplyResult::Reset);
    assert!(!store.local_feed.local_flying);
}

#[test]
fn health_animation_requires_player_spawn_each_session_and_survives_dimension_recreation() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    store.set_local_health(1, 0);
    assert!(store.get(1).unwrap().status.dead);
    assert_eq!(store.get(1).unwrap().status.hurt_time, 0);
    assert!(!store.get(1).unwrap().status.damage.flash_active());
    store.set_local_health(1, 20);
    store.mark_local_player_spawned(1);
    store.set_local_health(1, 16);
    assert_eq!(
        store.get(1).unwrap().status.hurt_time,
        crate::HURT_DURATION_TICKS
    );
    store.reset_dimension(1, 1, 1);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    store.set_local_health(1, 7);
    assert_eq!(
        store.get(1).unwrap().status.hurt_time,
        crate::HURT_DURATION_TICKS
    );
    store.begin_session(2, 1);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    store.set_local_health(1, 0);
    assert_eq!(store.get(1).unwrap().status.hurt_time, 0);
    assert!(!store.get(1).unwrap().status.damage.flash_active());
}

#[test]
fn health_drop_after_player_spawn_survives_the_first_local_pose() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.mark_local_player_spawned(1);
    store.set_local_health(1, 7);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    let status = store.get(1).unwrap().status;
    assert_eq!(status.hurt_time, crate::HURT_DURATION_TICKS);
    assert_eq!(status.damage.previous_health, crate::DEFAULT_PLAYER_HEALTH);
    assert!(status.damage.flash_active());
}

#[test]
fn local_health_pending_a_pose_cannot_cross_sessions() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.set_local_health(1, 0);
    store.begin_session(2, 0);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    let actor = store.get(1).unwrap();
    assert!(!actor.status.dead);
    assert!(!actor.attributes.contains_key(Attribute::Health.wire_name()));
}

#[test]
fn local_health_pending_a_pose_cannot_override_newer_spawn_health() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.set_local_health(1, 0);
    let ActorEvent::Spawn(mut spawn) = super::tests::spawn(1, -1) else {
        unreachable!();
    };
    spawn.attributes = Arc::from([protocol::ActorAttribute {
        name: Attribute::Health.wire_name().into(),
        min: 0.0,
        max: crate::DEFAULT_PLAYER_HEALTH,
        current: 7.0,
        default: None,
        modifiers: Default::default(),
    }]);
    store.apply(1, 1, ActorEvent::Spawn(spawn));
    store.apply(
        1,
        2,
        ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: -1,
        }),
    );
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    assert!(!store.get(1).unwrap().status.dead);
}

#[test]
fn spawn_health_initializes_death_time_and_replacement_clears_it() {
    for local in [false, true] {
        let mut store = ActorStore::new(1, 0);
        if local {
            store.exclude_remote_state_for(1);
        }
        let ActorEvent::Spawn(mut spawn) = super::tests::spawn(1, -1) else {
            unreachable!();
        };
        spawn.attributes = Arc::from([protocol::ActorAttribute {
            name: Attribute::Health.wire_name().into(),
            min: 0.0,
            max: crate::DEFAULT_PLAYER_HEALTH,
            current: 0.0,
            default: None,
            modifiers: Default::default(),
        }]);
        assert_eq!(
            store.apply(1, 1, ActorEvent::Spawn(spawn.clone())),
            ActorApplyResult::Inserted
        );
        assert!(store.get(1).unwrap().status.dead);
        store.advance_interpolation_ticks(125);
        assert_eq!(store.get(1).unwrap().status.native_death_ticks(), 125);
        Arc::make_mut(&mut spawn.attributes)[0].current = 7.0;
        assert_eq!(
            store.apply(1, 2, ActorEvent::Spawn(spawn)),
            ActorApplyResult::Replaced
        );
        assert!(!store.get(1).unwrap().status.dead);
        assert_eq!(store.get(1).unwrap().status.native_death_ticks(), 0);
    }
}

#[test]
fn local_health_respects_retained_attribute_capacity_and_invalid_ranges() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    let actor = store.actors.get_mut(&1).unwrap();
    for index in 0..protocol::MAX_ACTOR_ATTRIBUTES {
        let name = format!("attribute{index}");
        actor.attributes.insert(
            name.clone().into(),
            protocol::ActorAttribute {
                name: name.into(),
                min: 0.0,
                max: 1.0,
                current: 0.0,
                default: None,
                modifiers: Default::default(),
            },
        );
    }
    store.set_local_health(1, 0);
    assert_eq!(
        store.get(1).unwrap().attributes.len(),
        protocol::MAX_ACTOR_ATTRIBUTES
    );
    assert!(!store.get(1).unwrap().status.dead);
    assert_eq!(store.local_health_skips(), 1);
    store.actors.get_mut(&1).unwrap().attributes.clear();
    store.set_local_health(1, 7);
    store
        .actors
        .get_mut(&1)
        .unwrap()
        .attributes
        .get_mut(Attribute::Health.wire_name())
        .unwrap()
        .max = f32::NAN;
    store.set_local_health(1, 0);
    assert!(!store.get(1).unwrap().status.dead);
    assert_eq!(store.local_health_skips(), 2);
}

#[test]
fn local_health_skips_values_rejected_by_the_hud_before_mutating_actor_or_pending_state() {
    for has_pose in [false, true] {
        let mut store = ActorStore::new(1, 0);
        store.exclude_remote_state_for(1);
        if has_pose {
            store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
        }
        store.set_local_health(1, 7);
        for value in [-5, i32::MIN, i32::from(u16::MAX) + 1, i32::MAX] {
            store.set_local_health(1, value);
        }
        store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
        let actor = store.get(1).unwrap();
        assert!(!actor.status.dead);
        assert_eq!(actor.attributes[Attribute::Health.wire_name()].current, 7.0);
        assert_eq!(store.local_health_skips(), 4);
    }
}

/// Attribute updates and SetHealth reach the same source while the local body is still absent.
#[test]
fn local_source_has_the_latest_health_before_its_body_exists() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let health = |store: &ActorStore| {
        let actor = store.actor_authority(1)?;
        let row = actor.attributes.get(Attribute::Health.wire_name())?;
        Some((row.current, row.min, row.max, row.default))
    };
    assert_eq!(health(&store), None);
    store.set_local_health(1, 12);
    assert_eq!(health(&store), Some((12.0, 0.0, 20.0, None)));
    let update = protocol::ActorAttributesUpdateEvent {
        dimension: 0,
        runtime_id: 1,
        tick: 0,
        attributes: [protocol::ActorAttribute {
            name: Attribute::Health.wire_name().into(),
            min: 0.0,
            max: 30.0,
            current: 7.25,
            default: Some(25.0),
            modifiers: Default::default(),
        }]
        .into(),
    };
    store.apply(1, 1, ActorEvent::Attributes(update));
    assert_eq!(health(&store), Some((7.25, 0.0, 30.0, Some(25.0))));
    store.set_local_health(1, 22);
    let latest = Some((22.0, 0.0, 30.0, Some(25.0)));
    assert_eq!(health(&store), latest);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    assert_eq!(health(&store), latest);
}

#[test]
fn local_health_survives_dimension_actor_recreation() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    store.set_local_health(1, 7);
    assert_eq!(store.reset_dimension(1, 1, 2), ActorApplyResult::Reset);
    store.sync_local_player(1, -1, &local_feed(0.0, 0.0));
    assert_eq!(
        store.get(1).unwrap().attributes[Attribute::Health.wire_name()].current,
        7.0
    );
    store.set_local_health(1, 0);
    assert!(store.get(1).unwrap().status.dead);
    store.set_local_health(1, i32::from(u16::MAX));
    assert_eq!(
        store.get(1).unwrap().attributes[Attribute::Health.wire_name()].current,
        crate::DEFAULT_PLAYER_HEALTH
    );
    assert!(!store.get(1).unwrap().status.dead);
}

#[test]
fn local_player_sync_spawns_a_client_owned_player_actor_then_updates_it() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &local_feed(2.0, 30.0));
    let actor = store.get(1).expect("local actor spawned");
    assert!(matches!(actor.kind, ActorKind::Player { .. }));
    assert_eq!(actor.unique_id, -100);
    assert_eq!(actor.received_pose.position, [2.0, 64.0, 0.0]);
    assert!(actor.movement_revision != 0);
    // Items stay client-owned: no equipment slot is created for the excluded runtime id.
    assert!(store.equipment(1).is_none());
    let first_revision = actor.movement_revision;

    let mut feed = local_feed(9.0, 30.0);
    feed.velocity = [1.5, 0.0, 0.0];
    feed.on_ground = false;
    store.sync_local_player(1, -100, &feed);
    let actor = store.get(1).expect("local actor retained");
    assert_eq!(actor.received_pose.position, [9.0, 64.0, 0.0]);
    assert_eq!(actor.velocity, [30.0, 0.0, 0.0]);
    assert_eq!(actor.native_velocity(), [1.5, 0.0, 0.0]);
    assert_eq!(actor.on_ground, Some(false));
    assert!(actor.movement_revision > first_revision);
}

#[test]
fn server_move_never_overrides_the_client_fed_local_pose() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &local_feed(5.0, 0.0));
    assert_eq!(
        store.apply(1, 1, player_move(1, 999.0, false)),
        ActorApplyResult::MissingActor
    );
    assert_eq!(store.get(1).unwrap().received_pose.position[0], 5.0);
}

#[test]
fn local_player_pose_snaps_to_the_fed_position_each_tick_without_easing() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &local_feed(5.0, 0.0));
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(1).unwrap().position, [5.0, 64.0, 0.0]);
    store.sync_local_player(1, -100, &local_feed(6.0, 0.0));
    store.advance_interpolation_ticks(1);
    let actor = store.get(1).unwrap();
    assert_eq!(actor.position, [6.0, 64.0, 0.0]);
    assert_eq!(actor.previous_pose.position, [5.0, 64.0, 0.0]);
}

#[test]
fn local_player_profile_resolves_its_skin_from_the_player_list() {
    let skin = standard_skin(7);
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.apply(1, 1, list_add([5; 16], -100, skin.clone()));
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert_eq!(profile_skin(&store, 1), Some(skin));
}

#[test]
fn local_body_resolves_the_fed_skin_without_a_self_list_entry() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert_eq!(store.player_profile(1).map(|p| p.unique_id), Some(-100));
    assert_eq!(profile_skin(&store, 1), Some(fed_skin()));
    assert_eq!(store.player_count(), 1);
}

#[test]
fn a_real_list_echo_overrides_the_synthetic_local_skin() {
    let echo_skin = standard_skin(3);
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    // The synthetic profile is installed first; a self entry under a different uuid must win.
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    store.apply(1, 1, list_add([8; 16], -100, echo_skin.clone()));
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert_eq!(profile_skin(&store, 1), Some(echo_skin));
    // No stale synthetic profile remains at the fed uuid: only the echo.
    assert_eq!(store.player_count(), 1);
}

#[test]
fn dimension_reset_clears_the_synthetic_profile_then_respawns_it() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert_eq!(store.player_count(), 1);
    assert_eq!(store.reset_dimension(1, 1, 2), ActorApplyResult::Reset);
    assert!(store.get(1).is_none());
    assert_eq!(store.player_count(), 0);
    // The next feed re-installs both the actor and its skin.
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert!(store.get(1).is_some());
    assert_eq!(profile_skin(&store, 1), Some(fed_skin()));
}

#[test]
fn predicted_item_use_sets_and_clears_use_flag_but_unpredicted_leaves_it() {
    use super::super::LocalItemUse;
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    feed.item_use = LocalItemUse::Using;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(4));
    feed.item_use = LocalItemUse::Unpredicted;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(4));
    feed.item_use = LocalItemUse::Idle;
    store.sync_local_player(1, -100, &feed);
    assert!(!store.get(1).unwrap().flag(4));
}

/// Shield blocking is server metadata; local use prediction must never clear it.
#[test]
fn predicted_item_use_leaves_server_blocking_flag() {
    use super::super::LocalItemUse;
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    // Local movement exclusion must not drop the authoritative metadata word. Shield's
    // vanilla render query reads this word; it does not reconstruct blocking from sneak.
    assert_eq!(
        store.apply(
            1,
            1,
            ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: ActorDataKey::FlagsTwo.wire_value(),
                    value: protocol::ActorMetadataValue::FlagsExtended(1 << (72 - 64)),
                }]),
                properties: Arc::from([]),
                tick: 0,
            })
        ),
        ActorApplyResult::Updated
    );
    feed.item_use = LocalItemUse::Idle;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(72));
    feed.item_use = LocalItemUse::Using;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(72));
}

#[test]
fn synthetic_profile_skin_updates_and_removal_preserve_the_budget() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    assert_eq!(
        store.apply(
            1,
            1,
            ActorEvent::Skin {
                uuid: feed.uuid,
                skin: standard_skin(2)
            }
        ),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&feed.skin)
    );
    feed.skin = standard_skin(4);
    store.sync_local_player(1, -100, &feed);
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&feed.skin)
    );
    store.reset_dimension(1, 2, 2);
    assert_eq!(store.roster.retained_player_skin_bytes, 0);
}

#[test]
fn synthetic_profile_obeys_the_skin_budget() {
    let mut store = ActorStore::with_limits(1, 0, 4, 4, 0);
    store.sync_local_player(1, -100, &local_feed(0.0, 0.0));
    assert_eq!(store.roster.retained_player_skin_bytes, 0);
    assert!(matches!(
        profile_skin(&store, 1),
        Some(PlayerSkin::Unavailable(_))
    ));
}

fn cape_skin(byte: u8) -> PlayerSkin {
    let PlayerSkin::Standard(mut skin) = standard_skin(byte) else {
        unreachable!()
    };
    skin.cape = Some(render_api::CapeImage {
        width: 64,
        height: 32,
        rgba8: vec![byte; 64 * 32 * 4].into(),
    });
    PlayerSkin::Standard(skin)
}

#[test]
fn skin_fingerprint_memo_matches_rehashing_without_keeping_the_cape_alive() {
    let mut memo = super::profiles::SkinFingerprintMemo::default();
    let first = cape_skin(2);
    let hashed = super::profiles::skin_fingerprint(&first);
    assert_eq!(memo.fingerprint(&first), hashed);
    assert_eq!(memo.fingerprint(&first.clone()), hashed);
    let PlayerSkin::Standard(mut changed) = first.clone() else {
        unreachable!()
    };
    let cape = changed.cape.as_mut().unwrap();
    cape.rgba8 = vec![3; cape.rgba8.len()].into();
    let changed = PlayerSkin::Standard(changed);
    let rehashed = super::profiles::skin_fingerprint(&changed);
    assert_ne!(rehashed, hashed, "same base raster, different cape bytes");
    assert_eq!(memo.fingerprint(&changed), rehashed);
    let PlayerSkin::Standard(standard) = &changed else {
        unreachable!()
    };
    let cape = Arc::downgrade(&standard.cape.as_ref().unwrap().rgba8);
    drop(changed);
    assert!(cape.upgrade().is_none());
    assert_eq!(memo.fingerprint(&first), hashed);
}

#[test]
fn unchanged_local_feed_preserves_server_skin_and_cape_update() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    let server_skin = cape_skin(2);
    assert_eq!(
        store.apply(
            1,
            1,
            ActorEvent::Skin {
                uuid: feed.uuid,
                skin: server_skin.clone(),
            }
        ),
        ActorApplyResult::Updated
    );
    let retained = store.roster.retained_player_skin_bytes;
    feed.position[0] = 4.0;
    feed.yaw = 90.0;
    for _ in 0..3 {
        store.sync_local_player(1, -100, &feed);
        assert_eq!(profile_skin(&store, 1), Some(server_skin.clone()));
        assert_eq!(store.roster.retained_player_skin_bytes, retained);
    }
    feed.skin = standard_skin(4);
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(feed.skin.clone()));
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&feed.skin)
    );
}

#[test]
fn local_feed_preserves_unlisted_authoritative_skin_and_cape() {
    for uuid in [[5; 16], [7; 16]] {
        let mut store = ActorStore::new(1, 0);
        let feed = local_feed(0.0, 0.0);
        store.sync_local_player(1, -100, &feed);
        let server_skin = cape_skin(3);
        store.apply(1, 1, list_add(uuid, -100, server_skin.clone()));
        store.sync_local_player(1, -100, &feed);
        let retained = store.roster.retained_player_skin_bytes;
        store.apply(
            1,
            2,
            ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: Arc::from([PlayerListEntry::Remove { uuid }]),
            }),
        );
        for _ in 0..3 {
            store.sync_local_player(1, -100, &feed);
            assert_eq!(profile_skin(&store, 1), Some(server_skin.clone()));
            assert_eq!(store.roster.retained_player_skin_bytes, retained);
            assert_eq!(store.player_count(), 0);
            assert!(store.roster.unlisted_players.contains_key(&uuid));
        }
        store.reset_dimension(1, 3, 2);
        assert_eq!(store.roster.retained_player_skin_bytes, 0);
        assert!(store.roster.unlisted_players.is_empty());
    }
}

#[test]
fn authoritative_echo_releases_unlisted_synthetic_appearance_after_adoption() {
    let mut store = ActorStore::new(1, 0);
    let feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    store.apply(
        1,
        1,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: feed.uuid }]),
        }),
    );
    store.sync_local_player(1, -100, &feed);
    assert!(store.roster.unlisted_players.contains_key(&feed.uuid));
    assert_eq!(profile_skin(&store, 1), Some(feed.skin.clone()));

    let server_uuid = [7; 16];
    let server_skin = cape_skin(6);
    store.apply(1, 2, list_add(server_uuid, -100, server_skin.clone()));
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(server_skin.clone()));
    assert!(matches!(&store.get(1).unwrap().kind,
        ActorKind::Player { uuid, .. } if *uuid == server_uuid));
    assert!(!store.roster.unlisted_players.contains_key(&feed.uuid));
    assert_eq!(store.player_count(), 1);
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&server_skin)
    );
}

#[test]
fn rejected_synthetic_feed_does_not_retain_uncharged_raster() {
    let mut store = ActorStore::with_limits(1, 0, 4, 4, 0);
    let feed = local_feed(0.0, 0.0);
    let PlayerSkin::Standard(skin) = &feed.skin else {
        unreachable!()
    };
    let pixels = Arc::downgrade(skin.rgba8.pixels());
    store.sync_local_player(1, -100, &feed);
    drop(feed);
    assert_eq!(store.roster.retained_player_skin_bytes, 0);
    assert!(pixels.upgrade().is_none());
}

#[test]
fn server_replacement_releases_previous_client_fed_raster() {
    let mut store = ActorStore::new(1, 0);
    let feed = local_feed(0.0, 0.0);
    let PlayerSkin::Standard(skin) = &feed.skin else {
        unreachable!()
    };
    let pixels = Arc::downgrade(skin.rgba8.pixels());
    store.sync_local_player(1, -100, &feed);
    let server_skin = cape_skin(2);
    store.apply(
        1,
        1,
        ActorEvent::Skin {
            uuid: feed.uuid,
            skin: server_skin.clone(),
        },
    );
    drop(feed);
    assert!(pixels.upgrade().is_none());
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&server_skin)
    );
}

#[test]
fn rejected_local_skin_change_retries_when_skin_budget_is_freed() {
    let base_bytes = super::retained_skin_bytes(&fed_skin());
    let mut store = ActorStore::with_limits(1, 0, 4, 4, base_bytes * 2);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    let other_uuid = [7; 16];
    store.apply(1, 1, list_add(other_uuid, -200, standard_skin(3)));
    feed.skin = cape_skin(4);
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(fed_skin()));
    assert_eq!(store.roster.retained_player_skin_bytes, base_bytes * 2);
    store.apply(
        1,
        2,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: other_uuid }]),
        }),
    );
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(feed.skin.clone()));
    assert_eq!(
        store.roster.retained_player_skin_bytes,
        super::retained_skin_bytes(&feed.skin)
    );
}

#[test]
fn server_skin_update_supersedes_a_pending_rejected_local_skin() {
    let base_bytes = super::retained_skin_bytes(&fed_skin());
    let mut store = ActorStore::with_limits(1, 0, 4, 4, base_bytes * 2);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    let other_uuid = [7; 16];
    store.apply(1, 1, list_add(other_uuid, -200, standard_skin(3)));
    feed.skin = cape_skin(4);
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(fed_skin()));
    let server_skin = standard_skin(2);
    store.apply(
        1,
        2,
        ActorEvent::Skin {
            uuid: feed.uuid,
            skin: server_skin.clone(),
        },
    );
    store.apply(
        1,
        3,
        ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Remove { uuid: other_uuid }]),
        }),
    );
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(server_skin));
    assert_eq!(store.roster.retained_player_skin_bytes, base_bytes);
}

#[test]
fn review_authoritative_echo_under_the_fed_uuid_retains_its_skin() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    let skin = standard_skin(3);
    store.apply(1, 1, list_add(feed.uuid, -100, skin.clone()));
    store.sync_local_player(1, -100, &feed);
    assert_eq!(profile_skin(&store, 1), Some(skin));
    assert!(store.player_profile(1).unwrap().verified);
}

#[test]
fn client_skin_override_restores_the_retained_server_appearance() {
    for server_uuid in [[5; 16], [7; 16]] {
        for unlist_at in [None, Some(0), Some(1)] {
            let listed = unlist_at.is_none();
            let mut store = ActorStore::new(1, 0);
            let mut feed = local_feed(0.0, 0.0);
            let server_skin = cape_skin(3);
            store.exclude_remote_state_for(1);
            store.apply(1, 1, list_add(server_uuid, -100, server_skin.clone()));
            store.sync_local_player(1, -100, &feed);
            feed.skin = cape_skin(7);
            feed.prefer_client_skin = true;
            for step in 0..3 {
                if unlist_at == Some(step) {
                    store.apply(
                        1,
                        2,
                        ActorEvent::PlayerList(PlayerListUpdateEvent {
                            entries: Arc::from([PlayerListEntry::Remove { uuid: server_uuid }]),
                        }),
                    );
                }
                store.sync_local_player(1, -100, &feed);
                store.prune_unlisted_players();
                assert!(profile_skin(&store, 1).as_ref() == Some(&feed.skin));
                let retained = store
                    .roster
                    .players
                    .get(&server_uuid)
                    .or_else(|| store.roster.unlisted_players.get(&server_uuid))
                    .unwrap();
                assert!(retained.skin == server_skin);
                assert!(retained.verified);
            }
            let synthetic = store.synthetic.synthetic_local_uuid.unwrap();
            assert_ne!(synthetic, server_uuid);
            assert_eq!(store.player_count(), usize::from(listed) + 1);
            feed.prefer_client_skin = false;
            store.sync_local_player(1, -100, &feed);
            assert!(profile_skin(&store, 1).as_ref() == Some(&server_skin));
            assert!(store.player_profile(1).unwrap().verified);
            assert!(!store.roster.players.contains_key(&synthetic));
            assert!(!store.roster.unlisted_players.contains_key(&synthetic));
            assert_eq!(store.player_count(), usize::from(listed));
            assert_eq!(
                store.roster.retained_player_skin_bytes,
                super::retained_skin_bytes(&server_skin)
            );
        }
    }
}

/// The predicted glide owns the local gliding flag and the ticks that ease in its body tilt.
#[test]
fn local_glide_prediction_sets_the_gliding_flag_and_its_ticks() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    feed.gliding = true;
    feed.fall_fly_ticks = 1;
    store.sync_local_player(1, -100, &feed);
    let actor = store.get(1).unwrap();
    assert!(actor.is_gliding());
    assert_eq!(actor.status.fall_fly_ticks, 1);
    feed.fall_fly_ticks = 7;
    store.sync_local_player(1, -100, &feed);
    assert_eq!(store.get(1).unwrap().status.fall_fly_ticks, 7);
    feed.gliding = false;
    feed.fall_fly_ticks = 0;
    store.sync_local_player(1, -100, &feed);
    let actor = store.get(1).unwrap();
    assert!(!actor.is_gliding());
    assert_eq!(actor.status.fall_fly_ticks, 0);
}

#[test]
fn local_spin_prediction_owns_the_body_and_attachable_spin_flag() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    feed.spinning = true;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().is_spinning());
    feed.spinning = false;
    store.sync_local_player(1, -100, &feed);
    assert!(!store.get(1).unwrap().is_spinning());
}

#[test]
fn synthetic_show_name_default_survives_prediction_but_not_server_hides() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    store.exclude_remote_state_for(1);
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(ActorFlag::ShowName.wire_value()));
    feed.sneaking = true;
    store.sync_local_player(1, -100, &feed);
    assert!(store.get(1).unwrap().flag(ActorFlag::ShowName.wire_value()));
    assert_eq!(
        store.apply(
            1,
            1,
            ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 1,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: 0,
                    value: protocol::ActorMetadataValue::Flags(0),
                }]),
                properties: Arc::from([]),
                tick: 0,
            }),
        ),
        ActorApplyResult::Updated
    );
    feed.sprinting = true;
    store.sync_local_player(1, -100, &feed);
    let actor = store.get(1).unwrap();
    assert!(!actor.flag(ActorFlag::ShowName.wire_value()));
    assert!(actor.flag(ActorFlag::Sneaking.wire_value()));
    assert!(actor.flag(ActorFlag::Sprinting.wire_value()));
}

/// A camera update that only flips a component's sign is stored and changes the view, since
/// sign-sensitive expressions such as division or `atan2` read the stored value.
#[test]
fn signed_zero_camera_updates_are_stored() {
    let mut store = ActorStore::new(1, 0);
    store.set_camera_rotation([0.0, 20.0]);
    store.set_camera_position([0.0, 65.6, 0.0]);
    let view = store.view_revision();
    store.set_camera_rotation([-0.0, 20.0]);
    assert_eq!(
        store.view.camera_rotation.map(f32::to_bits),
        [(-0.0f32).to_bits(), 20.0f32.to_bits()]
    );
    assert_ne!(
        store.view_revision(),
        view,
        "a sign-only rotation change is a new view"
    );
    let view = store.view_revision();
    store.set_camera_position([-0.0, 65.6, 0.0]);
    assert_eq!(store.view.camera_position[0].to_bits(), (-0.0f32).to_bits());
    assert_ne!(
        store.view_revision(),
        view,
        "a sign-only position change is a new view"
    );
}

/// A repeated fluid sample keeps the actor's presentation revision; a changed one stamps it.
#[test]
fn unchanged_fluid_samples_keep_the_presentation_revision() {
    let mut store = ActorStore::new(1, 0);
    store.sync_local_player(1, 10, &local_feed(0.0, 0.0));
    store.set_fluids(&[(1, false, false)]);
    let revision = store.presentation_revision(1).unwrap();
    store.set_fluids(&[(1, false, false)]);
    assert_eq!(store.presentation_revision(1), Some(revision));
    store.set_fluids(&[(1, true, false)]);
    assert_ne!(store.presentation_revision(1), Some(revision));
    assert_eq!(store.get(1).unwrap().status.fluid, Some((true, false)));
}

/// Frames that feed the same local pose and camera keep the local actor's revisions; a moved
/// pose, a turned camera or an actor tick changes them.
#[test]
fn repeated_local_feed_keeps_the_presentation_revision() {
    let mut store = ActorStore::new(1, 0);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, 10, &feed);
    store.set_camera_rotation([10.0, 20.0]);
    store.set_camera_position([0.0, 65.6, 0.0]);
    let revision = store.presentation_revision(1).unwrap();
    let movement = store.get(1).unwrap().movement_revision;
    for _ in 0..3 {
        store.sync_local_player(1, 10, &feed);
        store.set_camera_rotation([10.0, 20.0]);
        store.set_camera_position([0.0, 65.6, 0.0]);
        store.advance_interpolation_frame(0);
        assert_eq!(store.presentation_revision(1), Some(revision));
        assert_eq!(store.get(1).unwrap().movement_revision, movement);
    }

    feed.position[0] = 1.0;
    store.sync_local_player(1, 10, &feed);
    let moved = store.presentation_revision(1).unwrap();
    assert_ne!(moved, revision);
    assert!(store.get(1).unwrap().movement_revision > movement);
    feed.sneaking = true;
    store.sync_local_player(1, 10, &feed);
    let sneaking = store.presentation_revision(1).unwrap();
    assert_ne!(
        sneaking, moved,
        "a changed presentation flag changes the actor"
    );
    let view = store.view_revision();
    store.set_camera_rotation([10.0, 20.0]);
    assert_eq!(store.view_revision(), view);
    store.set_camera_rotation([10.0, 21.0]);
    assert_ne!(
        store.view_revision(),
        view,
        "a turned camera changes the view"
    );
    assert_eq!(store.presentation_revision(1), Some(sneaking));
    store.advance_interpolation_frame(1);
    assert_ne!(store.presentation_revision(1), Some(sneaking));
}

#[test]
fn a_player_spawn_without_attributes_preserves_pending_local_health() {
    let mut store = ActorStore::new(1, 0);
    store.exclude_remote_state_for(1);
    store.set_local_health(1, 7);
    let ActorEvent::Spawn(mut spawn) = super::tests::spawn(1, -1) else {
        unreachable!()
    };
    spawn.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Local".into(),
    };
    store.apply(1, 1, ActorEvent::Spawn(spawn));
    let actor = store.get(1).unwrap();
    assert_eq!(actor.attributes[Attribute::Health.wire_name()].current, 7.0);
}

#[test]
fn local_view_refresh_keeps_the_current_tick_and_ignores_unrelated_passengers() {
    let assets = actor_animation::test_support::counting_random_assets_for("minecraft:player");
    let mut store = ActorStore::new_with_entity_assets(1, 0, assets);
    store.exclude_remote_state_for(1);
    let mut feed = local_feed(0.0, 0.0);
    store.sync_local_player(1, -100, &feed);
    store.advance_interpolation_frame(1);
    let tick = store.actor_rig(1).unwrap().completed_tick;
    let revision = store.animation.presentation_revision(1);
    feed.yaw = 24.0;
    store.sync_local_player(1, -100, &feed);
    store.advance_interpolation_frame(0);
    assert_eq!(store.animation.presentation_revision(1), revision);
    store.riding.rider_to_ridden.extend([(10, 20), (30, -100)]);
    store
        .riding
        .vehicle_riders
        .extend([(20, vec![10]), (-100, vec![30])]);
    feed.first_person = !feed.first_person;
    store.sync_local_player(1, -100, &feed);
    store.advance_interpolation_frame(0);
    assert_ne!(store.animation.presentation_revision(1), revision);
    assert_eq!(store.actor_rig(1).unwrap().completed_tick, tick);
    assert_eq!(store.riding.scratch.riders.get(&-100), Some(&(true, false)));
    assert!(!store.riding.scratch.riders.contains_key(&20));
}

use super::*;
use gameplay::movement::bootstrap::StartGamePhysics;
use protocol::{
    ActorEvent, ActorLinkEvent, ActorLinkType, SubChunkBatchEvent, SubChunkEntryEvent,
    SubChunkUnavailable,
};
use sim::CollisionWorld;

mod transitions;

/// The tables of the server [`fixture`] joins.
pub(crate) fn registries() -> Result<PhysicsCollisionRegistries> {
    build_registries(NetworkIdMode::Sequential)
}

/// A session at the origin of an empty overworld with no terrain.
pub(crate) fn fixture() -> Result<Terrain> {
    fixture_with(Items::new(player_state::PlayerState::new(1)))
}

/// [`fixture`] for a player who already has `items`.
pub(crate) fn fixture_with(items: Items) -> Result<Terrain> {
    let network = NetworkHandle::disconnected();
    let start = StartGamePhysics {
        session_generation: 1,
        position: [0.5, 1.62, 0.5],
        rewind_history_size: 0,
        base_game_version: Default::default(),
        auto_fly: false,
        collision_registry_complete: true,
    };
    let motion = Motion::new(&network, start, [0.; 2], 0)?;
    Terrain::new(WorldStart {
        world: protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.5, 1.62, 0.5],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        motion,
        items,
        item_registry: None,
        overworld: protocol::MODERN_OVERWORLD_RANGE,
        base_game_version: Default::default(),
        packs: 0,
        blocks: SessionBlockRegistration {
            custom_ids: None,
            remap: Default::default(),
            supported: true,
        },
        custom_blocks: &Default::default(),
    })
}

fn column() -> LevelChunkEvent {
    LevelChunkEvent {
        dimension: 0,
        x: 0,
        z: 0,
        mode: LevelChunkMode::LimitlessRequests,
        payload: Vec::new(),
    }
}

/// Loads one column of the current dimension that the server reported as entirely air.
pub(crate) fn load_air_column(terrain: &mut Terrain, x: i32, z: i32) -> Result<()> {
    terrain.column(
        &LevelChunkEvent {
            dimension: terrain.authority.current_dimension(),
            x,
            z,
            mode: LevelChunkMode::LimitedRequests { highest: 0 },
            ..column()
        },
        &[],
    )
}

#[test]
fn a_fenced_frame_does_not_consume_an_input_edge() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let network = NetworkHandle::disconnected();
    let motion = &mut terrain.motion;
    motion.controls.apply(
        &developer_control::protocol::InputCommand {
            press: vec!["key.jump".into()],
            press_frames: Some(1),
            ..Default::default()
        },
        motion.rotation,
    )?;
    motion.ticker.set_control_fence_pending(true);
    terrain.step(&physics, &network)?;
    assert!(terrain.motion.controls.driven());
    assert!(terrain.motion.ticker.physics_is_authorized());
    terrain.motion.ticker.set_control_fence_pending(false);
    assert!(terrain.motion.ticker.can_advance_physics_frame());
    Ok(())
}

#[test]
fn column_requests_survive_backpressure_and_replace_stale_collision() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    terrain.apply(
        WorldEvent::DimensionHeights(vec![protocol::DimensionHeightDiagnostic {
            name: Arc::from("minecraft:overworld"),
            dimension: 0,
            minimum_y: 0,
            maximum_y: 256,
            generator: 1,
        }]),
        &physics,
    )?;
    let key = SubChunkKey::new(0, 0, 0, 0);
    terrain.authority.apply_all_air(key)?;
    terrain.authority.mark_sub_chunk_loaded(key)?;
    terrain.apply(
        WorldEvent::SyncedBlockUpdates(vec![protocol::SyncedBlockUpdateEvent {
            update: protocol::BlockUpdateEvent {
                dimension: 0,
                position: [0; 3],
                layer: 0,
                network_id: 12,
            },
            flags: 0,
            sync: protocol::ActorBlockSyncMessage {
                actor_unique_id: 1,
                message: 0,
            },
        }]),
        &physics,
    )?;
    assert_eq!(
        terrain
            .authority
            .terrain()
            .sub_chunk_ref(key)
            .unwrap()
            .runtime_id(0, 0, 0, 0),
        Some(12)
    );
    terrain.column(&column(), &[])?;
    assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
    assert!(terrain.authority.terrain().sub_chunk_ref(key).is_none());
    terrain.apply(
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [0; 3],
                result: SubChunkResult::AllAir,
                diagnostics: None,
            }],
        }),
        &physics,
    )?;
    assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
    terrain.dispatch(|packet| Err(PacketSendError::Full(packet)))?;
    assert_eq!(
        terrain.requests[&key.chunk()],
        (0..16).collect::<VecDeque<_>>()
    );
    let mut sent = 0;
    terrain.dispatch(|_| {
        sent += 1;
        Ok(())
    })?;
    assert_eq!(sent, 1);
    assert!(terrain.requests.is_empty());
    terrain.column(
        &LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest: 1 },
            ..column()
        },
        &[],
    )?;
    terrain.apply(
        WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
            dimension: 0,
            position: [0, 32, 0],
            layer: 0,
            network_id: 12,
        }]),
        &physics,
    )?;
    terrain.apply(
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [0, 2, 0],
                result: SubChunkResult::AllAir,
                diagnostics: None,
            }],
        }),
        &physics,
    )?;
    assert_eq!(
        terrain
            .authority
            .terrain()
            .sub_chunk_ref(SubChunkKey::new(0, 0, 2, 0))
            .unwrap()
            .runtime_id(0, 0, 0, 0),
        Some(12)
    );
    Ok(())
}

/// Each column once took its own packet, a pattern the graphical client never sends.
#[test]
fn ready_columns_leave_in_the_graphical_clients_packets() -> Result<()> {
    let mut terrain = fixture()?;
    for [x, z] in [[1, 0], [0, 0], [-1, 2], [0, -1], [300, 0]] {
        terrain.column(&LevelChunkEvent { x, z, ..column() }, &[])?;
    }
    let mut packets = 0;
    let mut encoded = Vec::new();
    terrain.dispatch(|packet| {
        packets += 1;
        encoded.extend_from_slice(&protocol::encode(&packet).unwrap());
        Ok(())
    })?;
    assert_eq!(packets, 2, "four near columns share one packet");
    assert_eq!(
        encoded,
        include_bytes!("../../../client-world/fixtures/sub_chunk_requests.bin")
    );
    assert!(terrain.requests.is_empty() && terrain.order.is_empty());
    assert_eq!(terrain.replies.len(), 5);
    assert!(terrain.replies.values().all(|col| col.pending.len() == 24));
    Ok(())
}

/// A refused packet leaves every column queued in order, with no reply deadline.
#[test]
fn a_full_queue_restores_every_packed_column() -> Result<()> {
    let mut terrain = fixture()?;
    let columns = [1, 0, 2].map(|x| ChunkKey::new(0, x, 0));
    for key in columns {
        terrain.queue(key, -4..20)?;
    }
    terrain.dispatch(|packet| Err(PacketSendError::Full(packet)))?;
    assert_eq!(terrain.order, columns);
    assert!(terrain.requests.values().all(|ys| ys.len() == 24));
    assert!(terrain.replies.is_empty());
    Ok(())
}

#[test]
fn tall_columns_and_retries_yield_to_waiting_columns() -> Result<()> {
    let mut terrain = fixture()?;
    let last = ChunkKey::new(0, 16, 0);
    for x in 0..17 {
        terrain.queue(ChunkKey::new(0, x, 0), -4..252)?;
    }
    terrain.dispatch(|_| Ok(()))?;
    assert_eq!(terrain.order.front(), Some(&last));
    for x in 0..16 {
        terrain.queue(ChunkKey::new(0, x, 0), [-4])?;
    }
    let mut sent = 0;
    terrain.dispatch(|_| {
        sent += 1;
        Ok(())
    })?;
    assert_eq!(sent, 16);
    assert_eq!(terrain.requests[&last], (124..252).collect::<VecDeque<_>>());
    assert_eq!(terrain.requests[&ChunkKey::new(0, 0, 0)], [-4]);
    Ok(())
}

#[test]
fn stale_corrections_and_rotation_leave_the_last_server_position_intact() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    for (tick, x) in [(10, 4.5), (9, 2.5)] {
        terrain.motion.sequence += 1;
        terrain.apply(
            WorldEvent::PlayerMovementCorrection(protocol::PlayerMovementCorrectionEvent {
                subject: protocol::MovementCorrectionSubject::Player,
                tick,
                position: [x, 1.62, 0.5],
                on_ground: false,
                yaw: 0.,
                pitch: 0.,
                delta: [0.; 3],
                vehicle_angular_velocity: None,
            }),
            &physics,
        )?;
    }
    terrain.motion.sequence += 1;
    terrain.apply(
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position: [0.; 3],
            mode: protocol::MovePlayerMode::Rotation,
            pitch: 4.,
            yaw: 16.,
            head_yaw: 16.,
            on_ground: true,
            teleported: false,
            source_tick: 11,
            riding_runtime_id: 0,
            teleport_cause: None,
        }),
        &physics,
    )?;
    assert_eq!(
        terrain.authority.resolved_server_position().position,
        [4.5, 1.62, 0.5]
    );
    assert_eq!(terrain.motion.rotation, [4., 16.]);
    assert!(terrain.motion.physics.state().unwrap().on_ground);
    Ok(())
}

#[test]
fn unavailable_sections_stay_unknown_until_air_is_confirmed() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let key = SubChunkKey::new(0, 0, -1, 0);
    terrain.queue(key.chunk(), [key.y])?;
    terrain.dispatch(|_| Ok(()))?;
    for (result, known) in [
        (
            SubChunkResult::Unavailable(SubChunkUnavailable::ChunkNotFound),
            false,
        ),
        (
            SubChunkResult::Unavailable(SubChunkUnavailable::YIndexOutOfBounds),
            true,
        ),
    ] {
        terrain.apply(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0, -1, 0],
                    result,
                    diagnostics: None,
                }],
            }),
            &physics,
        )?;
        assert_eq!(terrain.authority.terrain().is_sub_chunk_loaded(key), known);
        assert_eq!(terrain.requests.is_empty(), known);
        if !known {
            terrain.dispatch(|_| Ok(()))?;
        }
    }
    Ok(())
}

/// Picks and movement at the dimension's floor read rows below it, which no reply names.
#[test]
fn a_column_is_known_below_the_dimension_once_every_section_arrives() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let below = SubChunkKey::new(
        0,
        0,
        protocol::MODERN_OVERWORLD_RANGE.base_sub_chunk_y - 1,
        0,
    );
    terrain.column(
        &LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest: 2 },
            ..column()
        },
        &[],
    )?;
    terrain.dispatch(|_| Ok(()))?;
    for (offset, known) in [(1, false), (2, true)] {
        terrain.apply(
            WorldEvent::SubChunks(SubChunkBatchEvent {
                dimension: 0,
                entries: vec![SubChunkEntryEvent {
                    position: [0, below.y + offset, 0],
                    result: SubChunkResult::AllAir,
                    diagnostics: None,
                }],
            }),
            &physics,
        )?;
        assert_eq!(
            terrain.authority.terrain().is_sub_chunk_loaded(below),
            known
        );
    }
    Ok(())
}

#[test]
fn a_retired_reply_cannot_complete_the_replacement() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let key = SubChunkKey::new(0, 0, -4, 0);
    let reply = || {
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [0, -4, 0],
                result: SubChunkResult::AllAir,
                diagnostics: None,
            }],
        })
    };
    let replacement = LevelChunkEvent {
        mode: LevelChunkMode::LimitedRequests { highest: 1 },
        ..column()
    };
    terrain.column(&replacement, &[])?;
    terrain.dispatch(|_| Ok(()))?;
    terrain.column(&replacement, &[])?;
    terrain.dispatch(|_| Ok(()))?;
    terrain.apply(reply(), &physics)?;
    assert!(!terrain.authority.terrain().is_sub_chunk_loaded(key));
    terrain.dispatch(|_| Ok(()))?;
    terrain.apply(reply(), &physics)?;
    assert!(terrain.authority.terrain().is_sub_chunk_loaded(key));
    Ok(())
}

#[test]
fn unsolicited_air_cannot_load_an_unknown_section() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    terrain.apply(
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [0, -4, 0],
                result: SubChunkResult::AllAir,
                diagnostics: None,
            }],
        }),
        &physics,
    )?;
    assert!(
        !terrain
            .authority
            .terrain()
            .is_sub_chunk_loaded(SubChunkKey::new(0, 0, -4, 0))
    );
    Ok(())
}

#[test]
fn an_unanswered_section_fails_the_fixture() -> Result<()> {
    let mut terrain = fixture()?;
    terrain.column(&column(), &[])?;
    terrain.dispatch(|_| Ok(()))?;
    terrain.elapsed += REPLY_TIMEOUT;
    assert!(terrain.dispatch(|_| Ok(())).is_err());
    Ok(())
}

#[test]
fn a_custom_run_before_air_shifts_only_incoming_ids() -> Result<()> {
    let air = protocol::air_network_id(false);
    let mut terrain = fixture()?;
    terrain
        .authority
        .set_sequential_id_remap(assets::SequentialIdRemap::new([(0, 1, 90000)]));
    let ids = terrain.authority.decode_ids(0);
    assert_eq!(ids.air(), air);
    assert_eq!(ids.resolve(air + 1), air);
    Ok(())
}

/// An id outside the registry must become air, as in the graphical client.
#[test]
fn unknown_network_ids_resolve_to_air() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    load_air_column(&mut terrain, 0, 0)?;
    for (network_id, stored) in [(12, 12), (9_000_000, protocol::air_network_id(false))] {
        terrain.apply(
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position: [0; 3],
                layer: 0,
                network_id,
            }]),
            &physics,
        )?;
        let section = terrain
            .authority
            .terrain()
            .sub_chunk_ref(SubChunkKey::new(0, 0, 0, 0));
        // A section left with only air is dropped.
        let actual = section.map_or(Some(protocol::air_network_id(false)), |section| {
            section.runtime_id(0, 0, 0, 0)
        });
        assert_eq!(actual, Some(stored));
    }
    Ok(())
}

/// The server only sends the ladder, and expects the client to keep the water in its cell.
#[test]
fn a_block_placed_into_water_keeps_it() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    load_air_column(&mut terrain, 0, 0)?;
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )?;
    let id = |name: &str| {
        records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .expect("a vanilla block")
            .sequential_id
    };
    let (water, ladder) = (id("minecraft:water"), id("minecraft:ladder"));
    for network_id in [water, ladder] {
        terrain.apply(
            WorldEvent::BlockUpdates(vec![protocol::BlockUpdateEvent {
                dimension: 0,
                position: [0; 3],
                layer: 0,
                network_id,
            }]),
            &physics,
        )?;
    }
    let section = terrain
        .authority
        .terrain()
        .sub_chunk_ref(SubChunkKey::new(0, 0, 0, 0))
        .expect("a section with a ladder");
    assert_eq!(section.runtime_id(0, 0, 0, 0), Some(ladder));
    assert_eq!(section.runtime_id(1, 0, 0, 0), Some(water));
    Ok(())
}

/// The network NBT of a block entity that only names the given coordinates.
fn block_entity_nbt(coordinates: &[(u8, i32)]) -> Vec<u8> {
    let mut nbt = vec![0x0a, 0x00];
    for &(axis, value) in coordinates {
        nbt.extend([0x03, 0x01, axis]);
        let mut zigzag = ((value << 1) ^ (value >> 31)) as u32;
        while zigzag >= 0x80 {
            nbt.push(zigzag as u8 | 0x80);
            zigzag >>= 7;
        }
        nbt.push(zigzag as u8);
    }
    nbt.push(0x00);
    nbt
}

/// [`block_entity_nbt`] with all three coordinates.
fn placed_block_entity([x, y, z]: [i32; 3]) -> Vec<u8> {
    block_entity_nbt(&[(b'x', x), (b'y', y), (b'z', z)])
}

/// A live update of the block at `position` in the overworld.
fn block_entity_update(position: [i32; 3], nbt: Vec<u8>) -> WorldEvent {
    WorldEvent::BlockEntityUpdate(protocol::BlockEntityUpdateEvent {
        dimension: 0,
        position,
        nbt,
    })
}

/// An update that cannot be placed is counted and leaves the session running.
#[test]
fn a_block_entity_update_without_a_place_is_ignored() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let place = [0; 3];
    terrain.apply(
        block_entity_update(place, placed_block_entity(place)),
        &physics,
    )?;
    assert_eq!(terrain.ignored["BlockEntityUpdate"], 1, "terrain is absent");
    load_air_column(&mut terrain, 0, 0)?;
    // Every other cause meets a loaded column, which also answers for heights outside it.
    for (ignored, position, nbt) in [
        (2, place, block_entity_nbt(&[(b'x', 5)])),
        (3, place, placed_block_entity([5, 0, 0])),
        (4, [0, -65, 0], placed_block_entity([0, -65, 0])),
        (5, [0, 320, 0], placed_block_entity([0, 320, 0])),
    ] {
        terrain.apply(block_entity_update(position, nbt), &physics)?;
        assert_eq!(terrain.ignored["BlockEntityUpdate"], ignored);
        let [x, y, z] = position;
        let key = world::BlockEntityKey::new(0, x, y, z);
        assert!(terrain.authority.terrain().block_entity(key).is_none());
    }
    Ok(())
}

/// Movement reads piston arms from the stored block entities, up to the edges of the height.
#[test]
fn a_block_entity_update_is_stored_in_loaded_terrain() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    load_air_column(&mut terrain, 0, 0)?;
    for position in [[1, -64, 2], [3, 5, 4], [15, 319, 15]] {
        let nbt = placed_block_entity(position);
        terrain.apply(block_entity_update(position, nbt.clone()), &physics)?;
        let [x, y, z] = position;
        let stored = terrain
            .authority
            .terrain()
            .block_entity(world::BlockEntityKey::new(0, x, y, z))
            .expect("a stored block entity");
        assert_eq!(stored.bytes(), nbt);
    }
    assert!(!terrain.ignored.contains_key("BlockEntityUpdate"));
    Ok(())
}

/// A requested section carries its block entities after its blocks.
#[test]
fn a_requested_section_keeps_its_block_entities() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    terrain.column(
        &LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest: 1 },
            ..column()
        },
        &[],
    )?;
    terrain.dispatch(|_| Ok(()))?;
    let position = [1, -63, 2];
    let nbt = placed_block_entity(position);
    // One layer filled with block 12, whose id is zigzag encoded.
    let mut payload = vec![9, 1, -4_i8 as u8, 1, 24];
    payload.extend_from_slice(&nbt);
    terrain.apply(
        WorldEvent::SubChunks(SubChunkBatchEvent {
            dimension: 0,
            entries: vec![SubChunkEntryEvent {
                position: [0, -4, 0],
                result: SubChunkResult::Success { payload },
                diagnostics: None,
            }],
        }),
        &physics,
    )?;
    let store = terrain.authority.terrain();
    let section = store
        .sub_chunk_ref(SubChunkKey::new(0, 0, -4, 0))
        .expect("the requested section");
    assert_eq!(section.runtime_id(0, 1, 1, 2), Some(12));
    let stored = store
        .block_entity(world::BlockEntityKey::new(0, 1, -63, 2))
        .expect("a stored block entity");
    assert_eq!(stored.bytes(), nbt);
    Ok(())
}

/// Movement must meet an absent column as a wall instead of failing the query.
#[test]
fn an_unloaded_column_is_a_movement_barrier() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    load_air_column(&mut terrain, 0, 0)?;
    let query = sim::Aabb::new(sim::Vec3::new(15., 0., 7.), sim::Vec3::new(17., 2., 8.));
    let boxes = collision_world(&terrain.authority, &physics).collision_boxes(query)?;
    let expected = sim::PaletteWorld::for_movement(
        terrain.authority.terrain(),
        physics.registry(terrain.authority.network_id_mode()),
        0,
    )
    .collision_boxes(query)?;
    assert_eq!(boxes, expected);
    assert!(boxes.identity.reaches_absent_columns());
    assert_eq!(boxes.value.len(), 1);
    assert_eq!((boxes.value[0].min.x, boxes.value[0].max.x), (16., 32.));
    Ok(())
}

/// Solid actors block movement where they now stand, unless the player rides them.
#[test]
fn solid_actors_collide_at_their_current_pose_until_mounted() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    let (net, _receiver) = NetworkHandle::with_command_capacity(64);
    load_air_column(&mut terrain, 0, 0)?;
    terrain.motion.sequence = 1;
    terrain.apply(
        WorldEvent::Actor(ActorEvent::Spawn(protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 2,
            runtime_id: 2,
            kind: protocol::ActorKind::Entity {
                identifier: "minecraft:boat".into(),
            },
            // Boats spawn 0.375 above their feet.
            position: [4., 0.375, 4.],
            velocity: [0.; 3],
            pitch: 0.,
            yaw: 0.,
            head_yaw: 0.,
            body_yaw: 0.,
            held_item: Default::default(),
            metadata: Arc::from([]),
            attributes: Arc::from([]),
            properties: Arc::from([]),
            links: Arc::from([]),
        })),
        &physics,
    )?;
    let hits = |terrain: &Terrain, x: f64| {
        let query = sim::Aabb::new(
            sim::Vec3::new(x - 0.1, 0.1, 3.9),
            sim::Vec3::new(x + 0.1, 0.2, 4.1),
        );
        collision_world(&terrain.authority, &physics)
            .collision_boxes(query)
            .map(|boxes| boxes.value.len())
    };
    assert_eq!(hits(&terrain, 4.)?, 1);

    terrain.motion.sequence = 2;
    terrain.apply(
        WorldEvent::Actor(ActorEvent::Move(protocol::ActorMoveEvent {
            dimension: 0,
            runtime_id: 2,
            position: [Some(10.), Some(0.), Some(4.)],
            position_origin: protocol::ActorPositionOrigin::Feet,
            pitch: None,
            yaw: None,
            head_yaw: None,
            on_ground: None,
            teleported: false,
            force_local_move: false,
            player_mode: None,
            source_tick: None,
            interpolation: Default::default(),
        })),
        &physics,
    )?;
    for _ in 0..20 {
        terrain.step(&physics, &net)?;
    }
    assert_eq!((hits(&terrain, 4.)?, hits(&terrain, 10.)?), (0, 1));

    terrain.motion.sequence = 3;
    terrain.apply(
        WorldEvent::ActorLink(ActorLinkEvent {
            dimension: 0,
            ridden_unique_id: 2,
            rider_unique_id: 1,
            link_type: ActorLinkType::Rider,
            immediate: true,
            rider_initiated: false,
        }),
        &physics,
    )?;
    assert_eq!(hits(&terrain, 10.)?, 0);
    assert_eq!(terrain.ignored["ActorLink"], 1);
    Ok(())
}

/// Variant names must not carry payload text.
#[test]
fn ignored_events_are_named_by_variant_alone() {
    for (event, name) in [
        (WorldEvent::ChunkRadiusUpdated(8), "ChunkRadiusUpdated"),
        (
            WorldEvent::DimensionChangeAck { runtime_id: 1 },
            "DimensionChangeAck",
        ),
    ] {
        assert_eq!(variant_name(&event), name);
    }
}

/// A reply must not overtake movement the server has yet to receive.
#[test]
fn a_latency_probe_waits_for_unsent_inputs() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    for x in -1..=1 {
        for z in -1..=1 {
            load_air_column(&mut terrain, x, z)?;
        }
    }
    let (full, _receiver) = NetworkHandle::with_command_capacity(1);
    terrain.step(&physics, &full)?;
    full.send_movement_packet(protocol::network_stack_latency_reply(1))?;
    terrain.step(&physics, &full)?;
    assert!(terrain.motion.ticker.has_unsent_inputs());

    terrain.apply(WorldEvent::NetworkStackLatency(7), &physics)?;
    assert!(!terrain.answer_latency_probe(&full)?);
    assert!(!full.has_pending_latency_reply());
    assert!(!terrain.motion.ticker.can_advance_physics_frame());

    let (open, _receiver) = NetworkHandle::with_command_capacity(8);
    terrain.step(&physics, &open)?;
    assert!(!terrain.motion.ticker.has_unsent_inputs());
    let inputs = open.pending_command_count();
    assert!(terrain.answer_latency_probe(&open)?);
    assert_eq!(open.pending_command_count(), inputs + 1);
    assert!(terrain.motion.ticker.can_advance_physics_frame());
    Ok(())
}

#[test]
fn a_full_physics_queue_retains_the_unsent_input() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    for x in -1..=1 {
        for z in -1..=1 {
            load_air_column(&mut terrain, x, z)?;
        }
    }
    let (full, _receiver) = NetworkHandle::with_command_capacity(1);
    terrain.step(&physics, &full)?;
    full.send_latency_reply(1).unwrap();
    terrain.step(&physics, &full)?;
    assert!(terrain.motion.ticker.has_unsent_inputs());
    assert!(terrain.motion.ticker.physics_is_authorized());
    Ok(())
}

/// No reply names a section outside the dimension, so movement there must not wait for one.
#[test]
fn a_pending_column_is_open_outside_the_dimension() -> Result<()> {
    let mut terrain = fixture()?;
    let physics = registries()?;
    terrain.column(
        &LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest: 1 },
            ..column()
        },
        &[],
    )?;
    let world = collision_world(&terrain.authority, &physics);
    for (y, open) in [(-65., true), (-64., false), (319., true), (320., true)] {
        let origin = sim::Vec3::new(0.5, y, 0.5);
        assert_eq!(world.ensure_movement_origin(origin).is_ok(), open, "y {y}");
    }
    Ok(())
}

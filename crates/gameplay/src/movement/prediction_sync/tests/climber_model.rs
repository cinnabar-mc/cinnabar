use super::*;
use crate::movement::ProcessedMovementState;

/// A reproducible stream of metadata, input and terrain choices.
struct Random(u64);

impl Random {
    /// Advances a fixed-seed generator without depending on a random library version.
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Static scaffold layers, with optional collision shapes around the teleport anchor.
struct ContactWorld {
    seed: u64,
    collision: bool,
}

impl ContactWorld {
    /// Selects scaffolding from the cell identity, independently of collision queries.
    fn scaffolding(&self, block: [i32; 3]) -> bool {
        let mut hash = self.seed;
        for coordinate in block {
            hash = hash
                .wrapping_mul(0x9e37_79b9)
                .wrapping_add(coordinate as u64);
        }
        hash.rotate_right(13) & 1 == 0
    }
}

impl sim::CollisionWorld for ContactWorld {
    /// Returns the same shapes as the provenance query.
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        let colliders = self.collision_boxes_with_provenance(query)?;
        Ok(sim::CollisionQuery {
            value: colliders
                .value
                .into_iter()
                .map(|collider| collider.aabb)
                .collect(),
            identity: colliders.identity,
        })
    }

    /// Emits ordinary scaffold cubes so contextual anchor queries must filter them.
    fn collision_boxes_with_provenance(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::ProvenancedCollider>>, sim::WorldQueryError> {
        let mut colliders = Vec::new();
        if self.collision {
            for x in query.min.x.floor() as i32..=query.max.x.floor() as i32 {
                for y in query.min.y.floor() as i32..=query.max.y.floor() as i32 {
                    for z in query.min.z.floor() as i32..=query.max.z.floor() as i32 {
                        if self.scaffolding([x, y, z]) {
                            let min = sim::Vec3::new(f64::from(x), f64::from(y), f64::from(z));
                            colliders.push(sim::ProvenancedCollider {
                                aabb: sim::Aabb::new(min, min + sim::Vec3::ONE),
                                block: Some([x, y, z]),
                                runtime_id: None,
                                cell_has_scaffolding: Some(true),
                            });
                        }
                    }
                }
            }
        }
        Ok(sim::CollisionQuery::synthetic(colliders))
    }

    /// Selects scaffolding from the cell identity, independently of query order.
    fn block_physics(
        &self,
        block: [i32; 3],
    ) -> Result<sim::BlockPhysicsSample, sim::WorldQueryError> {
        Ok(sim::BlockPhysicsSample {
            layers: Box::new([sim::BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: 0.0,
                flags: if self.scaffolding(block) {
                    sim::BlockPhysicsFlags::SCAFFOLDING
                } else {
                    sim::BlockPhysicsFlags::PASSABLE
                },
                surface_response: sim::SurfaceResponse::None,
            }]),
            identity: sim::CollisionQuery::synthetic(()).identity,
        })
    }
}

/// An accepted edit in the reference stream, retaining its arrival order.
#[derive(Clone, Copy)]
struct Edit {
    mask: u64,
    word: u64,
}

/// A completed live input and its immutable comparison capture.
#[derive(Clone)]
struct ModelTick {
    input: sim::MovementInput,
    entry: u64,
    edits: Vec<Edit>,
    /// Late writes kept with this tick, which every replay applies after its entry.
    stored: Vec<Edit>,
    /// Only the pose and spin bits changed by the accepted live write.
    server_flags: client_world::MovementFlagUpdate,
}

/// Reads only the locally owned climber flags, without consuming a sync countdown.
fn flags(physics: &LocalPhysicsController) -> u64 {
    physics.prediction_sync_flags().extended_flags.unwrap_or(0) & ClimberFlags::mask()
}

/// Applies reference edits as ordinary live writes before the next input.
fn apply_edits(physics: &mut LocalPhysicsController, edits: &[Edit]) {
    for edit in edits {
        let word = (flags(physics) & !edit.mask) | (edit.word & edit.mask);
        assert_eq!(
            physics.apply_server_movement_flags(
                0,
                client_world::MovementFlagUpdate {
                    extended_flags: Some(word),
                    ..Default::default()
                },
            ),
            None
        );
    }
}

/// Rebuilds the reference with live ticks only; it never uses correction replay.
fn run_live_model(
    ticks: &[ModelTick],
    pending: &[Edit],
    world: &ContactWorld,
) -> (
    LocalPhysicsController,
    Vec<crate::movement::PhysicsMovementSample>,
    Vec<u64>,
) {
    let mut physics = due_physics();
    let mut samples = Vec::new();
    let mut entries = Vec::new();
    for tick in ticks {
        entries.push(flags(&physics));
        apply_edits(&mut physics, &tick.edits);
        apply_edits(&mut physics, &tick.stored);
        let current = physics.state().unwrap().tick;
        assert_eq!(
            physics.apply_server_movement_flags(current, tick.server_flags),
            None
        );
        let frame = physics.advance(simulation_clock::TICK_DURATION, tick.input, world);
        assert_eq!(frame.completed_ticks, 1);
        samples.extend(frame.samples);
    }
    apply_edits(&mut physics, pending);
    (physics, samples, entries)
}

/// Replaces what the ticks behind the first replayed one started with, as a rewind to `anchor`
/// does, by the flags before each tick's own writes.
fn rewrite_entries(ticks: &mut [ModelTick], anchor: u64, pending: &[Edit], world: &ContactWorld) {
    let (_, _, entries) = run_live_model(ticks, pending, world);
    let first = (anchor - 100) as usize;
    for (tick, entry) in ticks.iter_mut().zip(entries).skip(first + 1) {
        tick.entry = entry;
    }
}

/// Compares every replayed movement sample and the final flags with fresh live execution.
fn check_replay(
    physics: &mut LocalPhysicsController,
    anchor: u64,
    ticks: &[ModelTick],
    pending: &[Edit],
    world: &ContactWorld,
    seed: u64,
) {
    let (expected, samples, _) = run_live_model(ticks, pending, world);
    let replay = physics.replay_retained_from(anchor, world).unwrap();
    let expected_samples: Vec<_> = samples
        .iter()
        .filter(|sample| sample.tick > anchor)
        .collect();
    assert_eq!(replay.replayed_samples.len(), expected_samples.len());
    for (actual, expected) in replay.replayed_samples.iter().zip(expected_samples) {
        assert_eq!(
            actual.movement, expected.movement,
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
        assert_eq!(
            actual.position, expected.position,
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
        assert_eq!(
            actual.velocity, expected.velocity,
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
        // Replay never starts a sprint, so it cannot refuse one the changed pose would have.
        let started = |processed| ProcessedMovementState {
            refused_sprint: false,
            ..processed
        };
        assert_eq!(
            started(actual.processed),
            started(expected.processed),
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
        assert_eq!(
            actual.input.server_pose_flags, expected.input.server_pose_flags,
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
        assert_eq!(
            actual.input.server_spinning, expected.input.server_spinning,
            "seed={seed} anchor={anchor} tick={}",
            actual.tick
        );
    }
    assert_eq!(
        flags(physics),
        flags(&expected),
        "seed={seed} anchor={anchor}"
    );
    assert_eq!(
        physics.pose_flags(),
        expected.pose_flags(),
        "seed={seed} anchor={anchor}"
    );
    assert_eq!(
        physics.state().unwrap().swim_pose_active,
        expected.state().unwrap().swim_pose_active,
        "seed={seed} anchor={anchor}"
    );
}

#[test]
fn seeded_climber_streams_match_live_execution_after_arbitrary_replay() {
    // Run the existing input streams both without shapes and after a scaffold teleport.
    for case in 0..64 {
        let seed = case % 32 + 1;
        let mut random = Random(seed);
        let world = ContactWorld {
            seed: random.next(),
            collision: case >= 32,
        };
        let mut physics = due_physics();
        let first = sim::MovementInput::default();
        let teleported = physics.advance(simulation_clock::TICK_DURATION, first, &world);
        if world.collision {
            assert_eq!(
                [
                    teleported.samples[0].position[0],
                    teleported.samples[0].position[2]
                ],
                [0.5, 0.5],
                "seed={seed}: teleport must stay inside the scaffold column",
            );
        }
        let mut ticks = vec![ModelTick {
            input: first,
            entry: 0,
            edits: Vec::new(),
            stored: Vec::new(),
            server_flags: Default::default(),
        }];
        let mut pending = Vec::<Edit>::new();
        for _ in 0..20 {
            let current = physics.state().unwrap().tick;
            for _ in 0..random.next() % 4 {
                let stamp = match random.next() % 4 {
                    0 => 0,
                    1 => current,
                    2 => current + 1 + random.next() % 100,
                    _ => 101 + random.next() % (current - 100),
                };
                let word = random.next() & ClimberFlags::mask();
                let historical = stamp != 0 && stamp < current;
                let baseline = if historical {
                    ticks[(stamp - 100) as usize].entry
                } else {
                    flags(&physics)
                };
                let edit = Edit {
                    mask: (baseline ^ word) & ClimberFlags::mask(),
                    word,
                };
                physics.apply_server_movement_flags(
                    stamp,
                    client_world::MovementFlagUpdate {
                        extended_flags: Some(word),
                        ..Default::default()
                    },
                );
                if historical {
                    let index = (stamp - 100) as usize;
                    ticks[index].stored.push(edit);
                    check_replay(&mut physics, stamp, &ticks, &pending, &world, seed);
                    rewrite_entries(&mut ticks, stamp, &pending, &world);
                } else {
                    pending.push(edit);
                }
            }
            let choices = random.next();
            let poses = physics.pose_flags();
            let spinning = physics.state().unwrap().spin_attack_ticks.is_some();
            // The swim blend holds jumps back live but stands still in a replay, so a stream
            // either jumps or moves the blend.
            let jumps = case % 2 == 0;
            let pose_choice = if jumps {
                [0, 3, 4][(choices % 3) as usize]
            } else {
                choices % 8
            };
            let server_flags = match pose_choice {
                0 => client_world::MovementFlagUpdate::default(),
                1 => client_world::MovementFlagUpdate {
                    swimming: Some(!poses.swimming),
                    ..Default::default()
                },
                2 => client_world::MovementFlagUpdate {
                    crawling: Some(!poses.crawling),
                    ..Default::default()
                },
                3 => client_world::MovementFlagUpdate {
                    gliding: Some(!poses.gliding),
                    ..Default::default()
                },
                4 => client_world::MovementFlagUpdate {
                    spinning: Some(!spinning),
                    ..Default::default()
                },
                5 => client_world::MovementFlagUpdate {
                    swimming: Some(poses.swimming),
                    crawling: Some(poses.crawling),
                    gliding: Some(poses.gliding),
                    spinning: Some(spinning),
                    ..Default::default()
                },
                6 => client_world::MovementFlagUpdate {
                    swimming: Some(choices & 8 != 0),
                    ..Default::default()
                },
                _ => client_world::MovementFlagUpdate {
                    crawling: Some(choices & 8 != 0),
                    ..Default::default()
                },
            };
            assert_eq!(
                physics.apply_server_movement_flags(current, server_flags),
                None
            );
            let input = sim::MovementInput {
                immobile: choices & 16 != 0,
                jumping: jumps && choices & 32 != 0,
                sneaking: random.next() & 1 != 0,
                forward: (random.next() % 3) as f64 - 1.0,
                strafe: (random.next() % 3) as f64 - 1.0,
                ..Default::default()
            };
            let entry = flags(&physics);
            let frame = physics.advance(simulation_clock::TICK_DURATION, input, &world);
            assert_eq!(frame.completed_ticks, 1);
            ticks.push(ModelTick {
                input,
                entry,
                edits: std::mem::take(&mut pending),
                stored: Vec::new(),
                // Matching server bits are no-ops, even if an earlier climber edit later
                // changes the pose this reference run reaches before the write.
                server_flags: client_world::MovementFlagUpdate {
                    swimming: server_flags.swimming.filter(|flag| *flag != poses.swimming),
                    crawling: server_flags.crawling.filter(|flag| *flag != poses.crawling),
                    gliding: server_flags.gliding.filter(|flag| *flag != poses.gliding),
                    spinning: server_flags.spinning.filter(|flag| *flag != spinning),
                    ..Default::default()
                },
            });
            let (expected, samples, _) = run_live_model(&ticks, &pending, &world);
            assert_eq!(
                frame.samples[0].movement,
                samples.last().unwrap().movement,
                "seed={seed} tick={}",
                current + 1
            );
            assert_eq!(
                flags(&physics),
                flags(&expected),
                "seed={seed} tick={}",
                current + 1
            );
            let anchor = 101 + random.next() % ticks.len() as u64;
            check_replay(&mut physics, anchor, &ticks, &pending, &world, seed);
            rewrite_entries(&mut ticks, anchor, &pending, &world);
            for start in 101..=current + 1 {
                check_replay(&mut physics.clone(), start, &ticks, &pending, &world, seed);
            }
        }

        // Every live set capture must still admit a clear after arbitrary replay history.
        for index in 1..ticks.len() {
            let bit = 1 << (ActorFlag::OverDescendingBlock.wire_value() % 64);
            if ticks[index].entry & bit == 0 {
                continue;
            }
            let mut cleared = physics.clone();
            let stamp = 100 + index as u64;
            let word = ticks[index].entry & !bit;
            cleared.apply_server_movement_flags(
                stamp,
                client_world::MovementFlagUpdate {
                    extended_flags: Some(word),
                    ..Default::default()
                },
            );
            ticks[index].stored.push(Edit { mask: bit, word: 0 });
            for anchor in [stamp, 101, stamp] {
                check_replay(&mut cleared, anchor, &ticks, &pending, &world, seed);
            }
            ticks[index].stored.pop();
        }
    }
}

/// A correction can move replayed ticks onto other blocks, which changes what a late word repeats.
#[test]
fn a_late_climber_word_repeating_replayed_contact_changes_nothing() {
    let input = sim::MovementInput {
        sneaking: true,
        ..Default::default()
    };
    for seed in 1..=32 {
        let world = ContactWorld {
            seed,
            collision: true,
        };
        let corrected = |ticks: u32| {
            let mut physics = due_physics();
            physics.advance(simulation_clock::TICK_DURATION * ticks, input, &world);
            physics
                .apply_correction(
                    crate::movement::PhysicsAnchor {
                        network_position: [8.5, 72.0, 8.5],
                        tick: 101,
                        on_ground: false,
                        velocity: Some([0.0; 3]),
                    },
                    crate::movement::PhysicsCorrectionMode::ReplayIfRetained,
                    None,
                    &world,
                )
                .unwrap();
            physics
        };
        let physics = corrected(5);
        for ticks in 2..5 {
            let mut late = physics.clone();
            let repeated = client_world::MovementFlagUpdate {
                extended_flags: Some(flags(&corrected(ticks))),
                ..Default::default()
            };
            let stamp = 100 + u64::from(ticks);
            late.apply_server_movement_flags(stamp, repeated);
            assert_eq!(flags(&late), flags(&physics), "seed={seed} stamp={stamp}");
        }
    }
}

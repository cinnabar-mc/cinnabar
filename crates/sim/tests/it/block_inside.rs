use std::collections::BTreeMap;

use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    MovementInput, MovementMode, PlayerState, PredictionHistory, Simulator, SurfaceResponse,
    TickResult, Vec3, WorldQueryError,
};

/// Explicit collision boxes and per-cell facts; unlisted cells are air.
#[derive(Default)]
struct Cells {
    boxes: Vec<Aabb>,
    facts: BTreeMap<[i32; 3], BlockPhysicsFacts>,
    unloaded_below: Option<i32>,
}

/// Bubble contact changes velocity even when the teleport tick has no travel request.
#[test]
fn skipped_travel_still_applies_bubble_contact_without_gravity_or_movement() {
    let world = Cells::default().with([0, 2, 0], water(SurfaceResponse::BubbleUp));
    let mut player = PlayerState::new(Vec3::new(0.5, 2.0, 0.5));
    let target = player.position;
    let output = tick(
        &world,
        &mut player,
        MovementInput {
            skip_travel: true,
            ..Default::default()
        },
    );
    assert_eq!(output.position, target);
    assert_eq!(output.movement, Vec3::ZERO);
    assert_eq!(output.velocity.y, f64::from(0.1_f32));
    assert!(output.environment.in_water);
}

/// Suppressed travel retains velocity only from cells touched by the current spin body.
#[test]
fn skipped_travel_uses_the_compact_spin_body_for_block_contacts() {
    for response in [
        SurfaceResponse::Honey,
        SurfaceResponse::BubbleUp,
        SurfaceResponse::BubbleDown,
    ] {
        for launching in [false, true] {
            for spinning in [false, true] {
                for cell_y in [2, 3] {
                    let block = if response == SurfaceResponse::Honey {
                        facts(BlockPhysicsFlags::default(), response)
                    } else {
                        water(response)
                    };
                    let world = Cells::default().with([0, cell_y, 0], block);
                    let mut player = PlayerState::new(Vec3::new(0.5, 2.0, 0.5));
                    player.velocity = Vec3::new(0.25, -0.5, 0.125);
                    player.spin_attack_ticks = spinning.then_some(2);
                    let input = MovementInput {
                        skip_travel: true,
                        riptide: launching.then(|| sim::RiptideLaunch::new(3, [0.0; 2]).unwrap()),
                        ..Default::default()
                    };
                    let mut free = player.clone();
                    let baseline = tick(&Cells::default(), &mut free, input);
                    let result = tick(&world, &mut player, input);
                    assert_eq!(result.movement, Vec3::ZERO);
                    assert_eq!(result.position, baseline.position);
                    if cell_y == 3 && (spinning || launching) {
                        assert_eq!(
                            result.velocity, baseline.velocity,
                            "contact above compact body: {response:?}, launching={launching}, spinning={spinning}"
                        );
                    } else {
                        assert_ne!(
                            result.velocity, baseline.velocity,
                            "genuine body contact must remain active"
                        );
                    }
                }
            }
        }
    }
}

fn facts(flags: BlockPhysicsFlags, response: SurfaceResponse) -> BlockPhysicsFacts {
    BlockPhysicsFacts {
        friction: 0.6,
        horizontal_speed_factor: 1.0,
        vertical_speed_factor: 1.0,
        fluid_height_blocks: 0.0,
        flags,
        surface_response: response,
    }
}

fn slowing(flags: BlockPhysicsFlags, horizontal: f64, vertical: f64) -> BlockPhysicsFacts {
    BlockPhysicsFacts {
        horizontal_speed_factor: horizontal,
        vertical_speed_factor: vertical,
        ..facts(flags, SurfaceResponse::None)
    }
}

fn water(response: SurfaceResponse) -> BlockPhysicsFacts {
    BlockPhysicsFacts {
        fluid_height_blocks: 1.0,
        ..facts(
            BlockPhysicsFlags::from_bits(
                BlockPhysicsFlags::WATER.bits() | BlockPhysicsFlags::PASSABLE.bits(),
            )
            .unwrap(),
            response,
        )
    }
}

impl Cells {
    fn floor(top: f64) -> Self {
        Self {
            boxes: vec![Aabb::new(
                Vec3::new(-8.0, 0.0, -8.0),
                Vec3::new(8.0, top, 8.0),
            )],
            ..Self::default()
        }
    }

    /// A lone full cube, so the box a body stands on names its cell.
    fn cube(facts: BlockPhysicsFacts) -> Self {
        Self {
            boxes: vec![Aabb::new(Vec3::ZERO, Vec3::ONE)],
            ..Self::default()
        }
        .with([0; 3], facts)
    }

    fn with(mut self, block: [i32; 3], facts: BlockPhysicsFacts) -> Self {
        self.facts.insert(block, facts);
        self
    }
}

impl CollisionWorld for Cells {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.boxes
                .iter()
                .copied()
                .filter(|shape| shape.intersects(query))
                .collect(),
        ))
    }

    fn block_physics(&self, block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        if self.unloaded_below.is_some_and(|bottom| block[1] < bottom) {
            return Err(WorldQueryError::UnloadedChunk(world::ChunkKey::new(
                0, 0, 0,
            )));
        }
        let air = facts(BlockPhysicsFlags::PASSABLE, SurfaceResponse::None);
        Ok(BlockPhysicsSample {
            layers: Box::new([self.facts.get(&block).copied().unwrap_or(air)]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

fn tick(world: &Cells, state: &mut PlayerState, input: MovementInput) -> TickResult {
    Simulator::default().tick(state, input, world).unwrap()
}

fn grounded(position: Vec3) -> PlayerState {
    let mut state = PlayerState::new(position);
    state.on_ground = true;
    state
}

fn jump() -> MovementInput {
    MovementInput {
        jumping: true,
        jump_pressed: true,
        ..MovementInput::default()
    }
}

fn forward() -> MovementInput {
    MovementInput {
        forward: 1.0,
        ..MovementInput::default()
    }
}

/// Honey at the feet cell, or below integer-aligned feet, scales the jump power by 0.6.
#[test]
fn honey_under_the_feet_scales_the_jump_power() {
    let honey = facts(BlockPhysicsFlags::default(), SurfaceResponse::Honey);
    let sunk = Cells::floor(0.9375).with([0, 0, 0], honey);
    let mut state = grounded(Vec3::new(0.5, 0.9375, 0.5));
    assert_eq!(
        tick(&sunk, &mut state, jump()).movement.y as f32,
        0.42_f32 * 0.6
    );

    let aligned = Cells::floor(1.0).with([0, 0, 0], honey);
    let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
    assert_eq!(
        tick(&aligned, &mut state, jump()).movement.y as f32,
        0.42_f32 * 0.6
    );
}

#[test]
fn a_carpet_does_not_shield_the_jump_from_honey_below() {
    let honey = facts(BlockPhysicsFlags::default(), SurfaceResponse::Honey);
    for (cover, expected) in [
        (SurfaceResponse::Carpet, 0.42_f32 * 0.6),
        (SurfaceResponse::None, 0.42_f32),
    ] {
        let world = Cells::floor(1.0625)
            .with([0, 0, 0], honey)
            .with([0, 1, 0], facts(BlockPhysicsFlags::default(), cover));
        let mut state = grounded(Vec3::new(0.5, 1.0625, 0.5));
        assert_eq!(
            tick(&world, &mut state, jump()).movement.y as f32,
            expected,
            "{cover:?}"
        );
    }
}

/// Honey the body merely touches beside it leaves the ordinary jump.
#[test]
fn a_honey_wall_beside_the_body_does_not_scale_the_jump() {
    let world = Cells::floor(1.0).with(
        [1, 1, 0],
        facts(BlockPhysicsFlags::default(), SurfaceResponse::Honey),
    );
    let mut state = grounded(Vec3::new(0.75, 1.0, 0.5));
    assert_eq!(tick(&world, &mut state, jump()).movement.y as f32, 0.42_f32);
}

/// Each honey cell the moved body is inside damps x and z by 0.4 and caps the fall at -0.12.
#[test]
fn honey_cells_inside_the_body_cap_the_fall_after_the_move() {
    let honey = facts(BlockPhysicsFlags::default(), SurfaceResponse::Honey);
    let world = Cells::default().with([1, 4, 0], honey);
    let mut state = PlayerState::new(Vec3::new(0.75, 4.2, 0.5));
    state.velocity = Vec3::new(0.0, -0.5, 0.1);
    let mut free = state.clone();
    let result = tick(&world, &mut state, MovementInput::default());
    let expected = tick(&Cells::default(), &mut free, MovementInput::default());
    assert_eq!(result.movement, expected.movement);
    assert_eq!(state.velocity.y as f32, -0.12_f32);
    assert_eq!(state.velocity.z as f32, free.velocity.z as f32 * 0.4);
}

/// Standing on slime or honey damps x and z by |vy| * 0.2 + 0.4 after friction, unless sneaking.
#[test]
fn standing_on_slime_damps_horizontal_velocity_after_friction() {
    let slime = BlockPhysicsFacts {
        friction: 0.8,
        ..facts(BlockPhysicsFlags::default(), SurfaceResponse::Slime)
    };
    let plain = BlockPhysicsFacts {
        friction: 0.8,
        ..facts(BlockPhysicsFlags::default(), SurfaceResponse::None)
    };
    let walk = |surface, sneaking| {
        let world = Cells::cube(surface);
        let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
        let result = tick(
            &world,
            &mut state,
            MovementInput {
                sneaking,
                ..forward()
            },
        );
        (result, state.velocity)
    };
    let (damped, velocity) = walk(slime, false);
    let (undamped, reference) = walk(plain, false);
    assert_eq!(damped.movement, undamped.movement);
    let factor = (velocity.y as f32).abs() * 0.2 + 0.4;
    assert_eq!(velocity.z as f32, reference.z as f32 * factor);
    assert_eq!(walk(slime, true).1, walk(plain, true).1);
}

/// A berry bush scales the move by (0.8, 0.75, 0.8) once and leaves no residual velocity.
#[test]
fn a_berry_bush_slows_the_move_once_and_zeroes_velocity() {
    let bush = slowing(BlockPhysicsFlags::PASSABLE, 0.8, 0.75);
    let world = Cells::default().with([0, 4, 0], bush);
    let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
    state.velocity = Vec3::new(0.4, -0.4, 0.4);
    let result = tick(&world, &mut state, MovementInput::default());
    assert_eq!(result.movement.x as f32, 0.4_f32 * 0.8);
    assert_eq!(result.movement.y as f32, -0.4_f32 * 0.75);
    assert_eq!(state.velocity.x, 0.0);
    assert_eq!(state.velocity.z, 0.0);
    assert_eq!(state.velocity.y as f32, -0.08_f32 * 0.98);

    // Ground acceleration inside the bush is not slowed a second time.
    let grounded_bush = Cells::floor(1.0).with([0, 1, 0], bush);
    let mut slowed = grounded(Vec3::new(0.5, 1.0, 0.5));
    let mut open = grounded(Vec3::new(0.5, 1.0, 0.5));
    let slowed = tick(&grounded_bush, &mut slowed, forward());
    let open = tick(&Cells::floor(1.0), &mut open, forward());
    assert_eq!(slowed.movement.z as f32, open.movement.z as f32 * 0.8);
}

/// Powder snow scales the move by (0.9, 1.5, 0.9); overlapping blocks keep the per-axis minimum.
#[test]
fn powder_snow_slows_and_overlapping_stuck_blocks_merge_per_axis() {
    let snow = slowing(BlockPhysicsFlags::POWDER_SNOW, 0.9, 1.5);
    let bush = slowing(BlockPhysicsFlags::PASSABLE, 0.8, 0.75);
    let moved = |world: &Cells| {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
        state.velocity = Vec3::new(0.4, -0.4, 0.4);
        tick(world, &mut state, MovementInput::default()).movement
    };
    let alone = moved(&Cells::default().with([0, 4, 0], snow));
    assert_eq!(alone.x as f32, 0.4_f32 * 0.9);
    assert_eq!(alone.y as f32, -0.4_f32 * 1.5);
    let both = moved(&Cells::default().with([0, 4, 0], snow).with([0, 5, 0], bush));
    assert_eq!(both.x as f32, 0.4_f32 * 0.8);
    assert_eq!(both.y as f32, -0.4_f32 * 0.75);
}

/// Stuck blocks also slow gliding and survival flight; only creative flight is immune.
#[test]
fn stuck_blocks_slow_every_travel_mode_except_creative_flight() {
    let web = slowing(BlockPhysicsFlags::COBWEB, 0.25, 0.05);
    let world = Cells::default().with([0, 4, 0], web);
    let moved = |mode, creative_flight| {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
        state.velocity = Vec3::new(0.4, 0.0, 0.4);
        tick(
            &world,
            &mut state,
            MovementInput {
                mode,
                creative_flight,
                ..MovementInput::default()
            },
        )
        .movement
        .x
    };
    let open = |mode, creative_flight| {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
        state.velocity = Vec3::new(0.4, 0.0, 0.4);
        tick(
            &Cells::default(),
            &mut state,
            MovementInput {
                mode,
                creative_flight,
                ..MovementInput::default()
            },
        )
        .movement
        .x
    };
    for mode in [MovementMode::Gliding, MovementMode::Flying] {
        assert_eq!(moved(mode, false) as f32, open(mode, false) as f32 * 0.25);
    }
    assert_eq!(
        moved(MovementMode::Flying, true),
        open(MovementMode::Flying, true)
    );
}

/// Strict-server case: the tick that starts a creative flight still travels as a walk, so the web
/// holds the next move too, but no later one. The tick that ends one has already shed it.
#[test]
fn a_web_holds_the_move_after_the_tick_that_starts_a_flight() {
    let web = slowing(BlockPhysicsFlags::COBWEB, 0.25, 0.05);
    let world = Cells::default().with([0, 4, 0], web);
    let flying = MovementInput {
        mode: MovementMode::Flying,
        creative_flight: true,
        ..MovementInput::default()
    };
    let walking = MovementInput {
        mode: MovementMode::Walking,
        ..flying
    };
    for (before, after, held) in [(walking, flying, true), (flying, walking, false)] {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
        let toggle = MovementInput {
            travel_mode: Some(before.mode),
            ..after
        };
        tick(&world, &mut state, toggle);
        state.velocity = Vec3::new(0.4, 0.0, 0.0);
        let moved = tick(&world, &mut state, after).movement.x;
        assert_eq!(moved < 0.2, held, "{:?}: {moved}", before.mode);
        if after.mode == MovementMode::Flying {
            state.velocity = Vec3::new(0.4, 0.0, 0.0);
            let steady = tick(&world, &mut state, after).movement.x;
            assert!(steady >= 0.2, "steady flight: {steady}");
        }
    }
}

/// NoClip passes through cobwebs, berry bushes and powder snow without their
/// move slowdown, as spectator travel does.
#[test]
fn no_clip_bypasses_block_movement_slowdowns() {
    let cases = [
        (BlockPhysicsFlags::COBWEB, 0.25, 0.05),
        (BlockPhysicsFlags::PASSABLE, 0.8, 0.75),
        (BlockPhysicsFlags::POWDER_SNOW, 0.9, 1.5),
    ];
    for (flags, horizontal, vertical) in cases {
        let blocked = Cells::default().with([0, 4, 0], slowing(flags, horizontal, vertical));
        for mode in [MovementMode::Walking, MovementMode::Flying] {
            let moved = |world: &Cells, no_clip| {
                let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
                state.velocity = Vec3::new(0.4, -0.4, 0.4);
                tick(
                    world,
                    &mut state,
                    MovementInput {
                        mode,
                        no_clip,
                        ..MovementInput::default()
                    },
                )
            };
            let clipped = moved(&blocked, true);
            let open = moved(&Cells::default(), true);
            assert_eq!(clipped.movement, open.movement, "{flags:?} in {mode:?}");
            assert_eq!(clipped.velocity, open.velocity, "{flags:?} in {mode:?}");
            let colliding = moved(&blocked, false);
            assert_ne!(
                colliding.movement, open.movement,
                "a colliding player still slows in {flags:?} while {mode:?}"
            );
        }
    }
}

/// Bubble columns push once per cell after the move: inside the column, then at its surface.
#[test]
fn bubble_columns_push_per_cell_inside_then_at_the_surface() {
    let column = |response| {
        Cells::default()
            .with([0, 4, 0], water(response))
            .with([0, 5, 0], water(response))
    };
    let settle = |world: &Cells, mode| {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.5, 0.5));
        tick(
            world,
            &mut state,
            MovementInput {
                mode,
                ..MovementInput::default()
            },
        );
        state.velocity.y as f32
    };
    for mode in [MovementMode::Walking, MovementMode::Swimming] {
        let still = settle(&column(SurfaceResponse::None), mode);
        let up = settle(&column(SurfaceResponse::BubbleUp), mode);
        assert_eq!(up, ((still + 0.06).min(0.7) + 0.1).min(1.8), "{mode:?}");
        let down = settle(&column(SurfaceResponse::BubbleDown), mode);
        assert_eq!(
            down,
            ((still - 0.03).max(-0.3) - 0.03).max(-0.9),
            "{mode:?}"
        );
    }
    let flying = column(SurfaceResponse::BubbleUp);
    assert_eq!(
        settle(&flying, MovementMode::Flying),
        settle(&column(SurfaceResponse::None), MovementMode::Flying)
    );
}

/// Soul sand acceleration friction follows the friction probe, not the deeper support cell.
#[test]
fn soul_sand_acceleration_reads_the_friction_probe_block() {
    let sand = facts(BlockPhysicsFlags::default(), SurfaceResponse::SoulSand);
    let covered = Cells::floor(1.125).with([0, 0, 0], sand);
    let mut on_cover = grounded(Vec3::new(0.5, 1.125, 0.5));
    let mut on_plain = grounded(Vec3::new(0.5, 1.125, 0.5));
    let covered = tick(&covered, &mut on_cover, forward());
    let plain = tick(&Cells::floor(1.125), &mut on_plain, forward());
    assert_eq!(covered.movement, plain.movement);
}

#[test]
fn a_swimmer_resting_on_slime_feels_its_damping() {
    let rest = |response| {
        let world = Cells::cube(facts(BlockPhysicsFlags::default(), response))
            .with([0, 1, 0], water(SurfaceResponse::None));
        let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
        state.swim_pose_active = true;
        state.swim_amount = 1.0;
        state.velocity = Vec3::new(0.2, 0.0, 0.0);
        let input = MovementInput {
            mode: MovementMode::Swimming,
            ..MovementInput::default()
        };
        tick(&world, &mut state, input);
        state.velocity
    };
    let (damped, free) = (rest(SurfaceResponse::Slime), rest(SurfaceResponse::None));
    assert_eq!(damped.y, free.y);
    let factor = (damped.y as f32).abs() * 0.2 + 0.4;
    assert_eq!(damped.x as f32, free.x as f32 * factor);
}

#[test]
fn honey_contact_damps_velocity_before_the_floor_does() {
    let honey = facts(BlockPhysicsFlags::default(), SurfaceResponse::Honey);
    let plain = facts(BlockPhysicsFlags::default(), SurfaceResponse::None);
    let sticky = Cells::cube(honey).with([0, 1, 0], honey);
    let free = Cells::cube(plain);
    for step in 1..100_u8 {
        let run = |world: &Cells| {
            let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
            state.velocity.x = f64::from(f32::from(step) * 0.001);
            tick(world, &mut state, MovementInput::default());
            state.velocity
        };
        let (damped, free) = (run(&sticky), run(&free));
        let floor = (free.y as f32).abs() * 0.2 + 0.4;
        assert_eq!(damped.x as f32, free.x as f32 * 0.4 * floor, "step {step}");
    }
}

#[test]
fn weaving_eases_only_a_web_without_another_slowing_block() {
    let web = slowing(BlockPhysicsFlags::COBWEB, 0.25, 0.05);
    let bush = slowing(BlockPhysicsFlags::PASSABLE, 0.8, 0.75);
    let snow = slowing(BlockPhysicsFlags::POWDER_SNOW, 0.9, 1.5);
    let moved = |world: &Cells| {
        let mut state = PlayerState::new(Vec3::new(0.5, 4.2, 0.5));
        state.velocity = Vec3::new(0.4, -0.4, 0.4);
        let mut input = MovementInput::default();
        input.effects.weaving = true;
        let movement = tick(world, &mut state, input).movement;
        [movement.x as f32, movement.y as f32]
    };
    let webbed = || Cells::default().with([0, 4, 0], web);
    assert_eq!(moved(&webbed()), [0.4_f32 * 0.5, -0.4_f32 * 0.25]);
    for other in [bush, snow] {
        assert_eq!(
            moved(&webbed().with([0, 5, 0], other)),
            [0.4_f32 * 0.25, -0.4_f32 * 0.05]
        );
    }
}

fn source_water() -> BlockPhysicsFacts {
    BlockPhysicsFacts {
        fluid_height_blocks: 8.0 / 9.0,
        ..water(SurfaceResponse::None)
    }
}

/// An erupting vent at y 0 under `depth` source water blocks.
fn geyser(depth: i32) -> Cells {
    let vent = facts(BlockPhysicsFlags::default(), SurfaceResponse::Geyser);
    (1..=depth).fold(Cells::default().with([0, 0, 0], vent), |world, y| {
        world.with([0, y, 0], source_water())
    })
}

/// The vertical velocity a tick over `world` adds to the same tick over open air.
fn geyser_lift(world: &Cells, feet: f64, vertical: f64, input: MovementInput) -> f32 {
    let after = |world: &Cells| {
        let mut state = PlayerState::new(Vec3::new(0.5, feet, 0.5));
        state.velocity.y = vertical;
        tick(world, &mut state, input).velocity.y as f32
    };
    after(world) - after(&Cells::default())
}

fn boosted() -> MovementInput {
    let mut input = MovementInput::default();
    input.effects.geyser_boost = true;
    input
}

#[test]
fn a_geyser_lifts_boosted_bodies_inside_its_plume() {
    for depth in 1..=4 {
        let world = geyser(depth);
        let top = f64::from(6 * depth + 1);
        for (feet, lifted) in [
            (f64::from(depth) + 1.5, true),
            (top - 0.5, true),
            (top + 0.5, false),
        ] {
            let lift = geyser_lift(&world, feet, 0.0, boosted());
            assert_eq!((lift - 0.2).abs() < 1e-6, lifted, "{depth} {feet}: {lift}");
            let unboosted = geyser_lift(&world, feet, 0.0, MovementInput::default());
            assert_eq!(unboosted, 0.0, "{depth} {feet}");
        }
    }
}

/// The boost reaches one block less than the lift, from any overlap with the vent's column.
#[test]
fn a_geyser_boosts_bodies_overlapping_its_plume() {
    let input = MovementInput::default();
    let boosts = |world: &Cells, x: f64, feet: f64| {
        PlayerState::new(Vec3::new(x, feet, 0.5)).in_geyser_plume(&input, world)
    };
    let stone = facts(BlockPhysicsFlags::default(), SurfaceResponse::None);
    for depth in 1..=4 {
        let world = geyser(depth);
        let top = f64::from(6 * depth);
        for (feet, inside) in [
            (top, false),
            (top - 0.01, true),
            (1.0, true),
            (-1.79, true),
            (-1.81, false),
        ] {
            assert_eq!(boosts(&world, 0.5, feet), inside, "{depth} {feet}");
        }
        assert!(boosts(&world, 1.29, top - 0.01) && !boosts(&world, 1.31, top - 0.01));
        // A block between the vent and the body stops the lift, not the boost.
        let roofed = geyser(depth).with([0, depth + 2, 0], stone);
        assert!(boosts(&roofed, 0.5, top - 0.01), "{depth}");
    }
    assert!(!boosts(&geyser(0), 0.5, 2.0) && !boosts(&geyser(5), 0.5, 7.0));
}

#[test]
fn a_deeper_vent_lifts_faster_bodies() {
    // A tick turns the first velocity of each pair into one below the depth's limit and the
    // second into one above it.
    for (depth, below, above) in [
        (1, 0.45, 0.5),
        (2, 0.55, 0.65),
        (3, 0.65, 0.75),
        (4, 0.75, 0.85),
    ] {
        let world = geyser(depth);
        let feet = f64::from(depth) + 1.5;
        let lift = |vertical| geyser_lift(&world, feet, vertical, boosted());
        assert!((lift(below) - 0.2).abs() < 1e-6, "{depth}");
        assert_eq!(lift(above), 0.0, "{depth}");
    }
}

#[test]
fn a_covered_drowned_or_dry_vent_throws_no_plume() {
    let stone = facts(BlockPhysicsFlags::default(), SurfaceResponse::None);
    for world in [geyser(0), geyser(5), geyser(2).with([0, 3, 0], stone)] {
        assert_eq!(geyser_lift(&world, 6.5, 0.0, boosted()), 0.0);
    }
}

/// Any liquid above the column stops the plume, not only its sources.
#[test]
fn moving_liquid_over_the_column_stops_the_plume() {
    for liquid in [BlockPhysicsFlags::WATER, BlockPhysicsFlags::LAVA] {
        let flags = liquid.bits() | BlockPhysicsFlags::PASSABLE.bits();
        let flags = BlockPhysicsFlags::from_bits(flags).unwrap();
        // A flowing level, then a falling liquid's full height.
        for fluid_height_blocks in [4.0 / 9.0, 1.0] {
            let world = geyser(2).with(
                [0, 3, 0],
                BlockPhysicsFacts {
                    fluid_height_blocks,
                    ..facts(flags, SurfaceResponse::None)
                },
            );
            let lift = geyser_lift(&world, 6.5, 0.0, boosted());
            assert_eq!(lift, 0.0, "{flags:?} {fluid_height_blocks}");
            let state = PlayerState::new(Vec3::new(0.5, 6.5, 0.5));
            assert!(!state.in_geyser_plume(&boosted(), &world));
        }
    }
}

#[test]
fn flying_players_ignore_geysers() {
    let flying = MovementInput {
        mode: MovementMode::Flying,
        ..boosted()
    };
    assert_eq!(geyser_lift(&geyser(2), 5.5, 0.0, flying), 0.0);
}

#[test]
fn unloaded_cells_below_the_body_hold_no_geyser() {
    let world = Cells {
        unloaded_below: Some(0),
        ..Cells::default()
    };
    assert_eq!(geyser_lift(&world, 6.5, 0.0, boosted()), 0.0);
    let state = PlayerState::new(Vec3::new(0.5, 6.5, 0.5));
    assert!(!state.in_geyser_plume(&boosted(), &world));
}

/// The slowdown belongs to the block touched after the previous move, so replacing a web between
/// two ticks still slows one move and a web placed there slows only the one after next.
#[test]
fn a_web_replaced_between_ticks_slows_one_more_move() {
    let web = slowing(BlockPhysicsFlags::COBWEB, 0.25, 0.05);
    let with_web = Cells::floor(1.0).with([0, 1, 0], web);
    let without = Cells::floor(1.0);
    let feet = Vec3::new(0.5, 1.0, 0.5);
    let step = |state: &mut PlayerState, world: &Cells| tick(world, state, forward()).movement.z;

    let mut free = grounded(feet);
    step(&mut free, &without);
    let full = step(&mut free, &without);

    let mut leaving = grounded(feet);
    step(&mut leaving, &with_web);
    let slowed = step(&mut leaving, &without);
    let released = step(&mut leaving, &without);
    assert!(slowed < released * 0.3, "{slowed} then {released}");

    let mut entering = grounded(feet);
    step(&mut entering, &without);
    assert_eq!(step(&mut entering, &with_web), full);
    assert!(step(&mut entering, &with_web) < full * 0.5);
}

/// Honey and slime damp a replayed tick by the block it first stood on, not the current one.
#[test]
fn a_replayed_tick_keeps_the_damping_of_the_block_it_first_stood_on() {
    let floor = |response| {
        let mut cells =
            Cells::default().with([0, 0, 0], facts(BlockPhysicsFlags::default(), response));
        cells.boxes.push(Aabb::new(Vec3::ZERO, Vec3::ONE));
        cells
    };
    let simulator = Simulator::default();
    for (first, later) in [
        (SurfaceResponse::Honey, SurfaceResponse::None),
        (SurfaceResponse::Slime, SurfaceResponse::None),
        (SurfaceResponse::None, SurfaceResponse::Honey),
    ] {
        let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
        let mut history = PredictionHistory::new(4).unwrap();
        let world = floor(first);
        history
            .predict(&mut state, MovementInput::default(), &simulator, &world)
            .unwrap();
        state.velocity.z = 0.1;
        let mut corrected = history.state_at(1).unwrap().clone();
        corrected.velocity.z = 0.1;
        history
            .predict(&mut state, MovementInput::default(), &simulator, &world)
            .unwrap();
        let live = state.velocity;
        history
            .rewind_and_replay(&mut state, corrected, &simulator, &floor(later))
            .unwrap();
        assert_eq!(state.velocity, live, "{first:?} replaced by {later:?}");
    }
}

/// A berry bush slows a replayed tick only where the body met one when the tick first ran.
#[test]
fn a_replayed_tick_keeps_the_bushes_it_first_met() {
    let bush = slowing(BlockPhysicsFlags::PASSABLE, 0.8, 0.75);
    let bushes = Cells::floor(1.0).with([0, 1, 0], bush);
    let without = Cells::floor(1.0);
    let simulator = Simulator::default();
    for (first, later) in [(&without, &bushes), (&bushes, &without)] {
        let mut state = grounded(Vec3::new(0.5, 1.0, 0.5));
        let mut history = PredictionHistory::new(4).unwrap();
        for _ in 0..3 {
            history
                .predict(&mut state, forward(), &simulator, first)
                .unwrap();
        }
        let live = state.clone();
        let corrected = history.state_at(1).unwrap().clone();
        history
            .rewind_and_replay(&mut state, corrected, &simulator, later)
            .unwrap();
        assert_eq!(state.position, live.position);
    }
}

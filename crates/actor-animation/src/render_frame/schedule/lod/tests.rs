use super::super::tests::{crowd, output};
use super::*;
use crate::render_frame::tests::add_layer_geometry;
use assets::{CompiledMolangExpression, MolangOp, MolangQuery, MolangSymbol, MolangSymbolKind};
use protocol_ids::{ActorDataKey, ActorFlag};

thread_local! {
    /// Paced actors on this test thread whose discrete state was not digested again.
    pub(super) static REUSED_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Beside the view ray, so distance alone picks the tier. Views look along +Z from the origin.
const ASIDE: f32 = 2.5;

/// [`layered_mob`]'s camera query and variable symbols.
const CAMERA_DISTANCE: u32 = 1;
const SWAY: u32 = 3;

/// Remote actors whose opening swings have finished.
struct Lobby {
    store: ActorAnimationStore,
    actors: HashMap<u64, TestActor>,
    main_hand: Option<Arc<str>>,
    local: bool,
    /// Blocks each actor walks per tick.
    stride: f32,
    camera: [f32; 3],
}

impl Lobby {
    /// Walking players.
    fn new(count: u64, blocks: impl Fn(u64) -> f32) -> Self {
        let (store, actors) = crowd(count, 0);
        Self::settle(store, actors, 0.05, blocks)
    }

    /// Mobs drawn with `assets`.
    fn mobs(
        assets: Arc<RuntimeEntityAssets>,
        count: u64,
        stride: f32,
        blocks: impl Fn(u64) -> f32,
    ) -> Self {
        let mut store = ActorAnimationStore::with_assets(assets);
        let actors: HashMap<_, _> = (1..=count)
            .map(|id| {
                let actor = TestActor {
                    runtime_id: id,
                    unique_id: id as i64,
                    ..Default::default()
                };
                store.insert(1, 0, &actor);
                (id, actor)
            })
            .collect();
        Self::settle(store, actors, stride, blocks)
    }

    /// Stands each id's body centre at eye level, `blocks(id)` ahead of the camera.
    fn settle(
        store: ActorAnimationStore,
        mut actors: HashMap<u64, TestActor>,
        stride: f32,
        blocks: impl Fn(u64) -> f32,
    ) -> Self {
        for (&id, actor) in &mut actors {
            actor.position = [ASIDE, -DEFAULT_HALF_HEIGHT, blocks(id)];
        }
        let mut lobby = Self {
            store,
            actors,
            main_hand: None,
            local: false,
            stride,
            camera: [0.0; 3],
        };
        for _ in 0..8 {
            lobby.tick();
        }
        lobby
    }

    fn tick(&mut self) {
        for actor in self.actors.values_mut() {
            actor.previous_position = actor.position;
            actor.position[0] += self.stride;
        }
        let context = ActorTickContext {
            main_hand: self.main_hand.clone(),
            is_local: self.local,
            is_local_player: self.local,
            ..Default::default()
        };
        self.store
            .advance_tick(&self.actors, None, None, true, false, |_| context.clone());
    }

    fn ids(&self) -> Vec<u64> {
        (1..=self.actors.len() as u64).collect()
    }

    /// Samples every actor in id order, which these lobbies keep nearest first.
    fn frame(&self, lod: Option<AnimationLod>, alpha: f32) -> ActorRenderFrame<'_> {
        let mut frame =
            ActorRenderFrame::new(&self.store, &self.actors, [0.0; 2], self.camera, alpha);
        if let Some(lod) = lod {
            frame.set_animation_lod(lod);
        }
        frame.sample_ordered(&self.ids());
        frame
    }

    fn paced(&self, index: u64, alpha: f32) -> ActorRenderFrame<'_> {
        self.frame(
            Some(AnimationLod::at_fps(index, self.actors.len(), 60)),
            alpha,
        )
    }

    /// The pose pair `layer` draws: its own, or the completed body pair when it carries none.
    fn drawn<'a>(&'a self, id: u64, layer: &'a RenderTextureLayer) -> [&'a [BoneTransform]; 2] {
        if layer.pose.is_empty() {
            let rig = self.store.get(id).unwrap();
            [rig.previous, rig.current]
        } else {
            [&layer.previous_pose, &layer.pose]
        }
    }
}

/// A 1,500 FPS draw on a 120 Hz display. Frames 5 to 17 share one of actor 1's high slots.
fn fast_draw(index: u64) -> AnimationLod {
    AnimationLod {
        refresh: FrameRate::from_hz(120),
        ..AnimationLod::at_fps(index, 1, 1_500)
    }
}

/// Whether this 60 Hz frame crosses the actor's next sample boundary.
fn due_at_sixty(tier: AnimationTier, id: u64, frame: u64) -> bool {
    let slot = |index| tier.slot(id, &AnimationLod::at_fps(index, 1, 60));
    slot(frame) != slot(frame - 1)
}

#[test]
fn changing_player_animation_mode_wakes_a_paced_player_in_both_directions() {
    for fps in [60, 900] {
        check_mode_changes(fps);
    }
}

/// Switches modes twice before the same low-tier sample expires.
fn check_mode_changes(fps: u32) {
    let lobby = Lobby::new(1, |_| 50.0);
    let tier = AnimationTier::LowFrequency;
    let start = (1..=5).find(|&frame| due_at_sixty(tier, 1, frame)).unwrap();
    let frame = |offset, alpha| {
        let mut frame =
            ActorRenderFrame::new(&lobby.store, &lobby.actors, [0.0; 2], lobby.camera, alpha);
        frame.set_animation_lod(AnimationLod::at_fps(start + offset, 1, fps));
        frame
    };
    let mut first = frame(0, 0.1);
    first.java_layers(1).unwrap();
    assert_eq!(first.animation_work().low_frequency, 1);
    let mut held = frame(1, 0.2);
    held.java_layers(1).unwrap();
    assert_eq!(held.animation_work().held, 1);

    let mut native = frame(2, 0.5);
    native.sample_remote_players(&[1]);
    let mut expected = lobby.frame(None, 0.5);
    assert_eq!(native.animation_work().held, 0);
    assert_eq!(output(&mut native, &[1]), output(&mut expected, &[1]));
    let mut java = frame(3, 0.75);
    java.java_layers(1).unwrap();
    assert_eq!(java.animation_work().held, 0);
}

/// A mob whose pre-animation script stores `source` in a variable, and whose layer draws its own
/// geometry with a clip reading `read`. Its body clip reads nothing.
fn layered_mob(source: MolangQuery, read: MolangOp) -> Arc<RuntimeEntityAssets> {
    let mut compiled = add_layer_geometry(crate::test_support::counting_random_compiled(
        "minecraft:test",
    ));
    compiled.render.layers[0].color = None;
    compiled.molang_symbols = [
        (MolangSymbolKind::Name, "wield"),
        (
            MolangSymbolKind::Query,
            MolangQuery::DistanceFromCamera.descriptor().name,
        ),
        (MolangSymbolKind::Query, source.descriptor().name),
        (MolangSymbolKind::Variable, "variable.sway"),
    ]
    .map(|(kind, identifier)| MolangSymbol {
        kind,
        identifier: identifier.into(),
    })
    .into();
    compiled.molang_ops = vec![
        MolangOp::LoadQuery(2),
        MolangOp::StoreVariable(SWAY),
        MolangOp::Push(crate::test_support::scalar(0.0)),
        read,
    ]
    .into();
    compiled.molang_expressions = [(0, 3), (3, 1)]
        .map(|(first_op, op_count)| CompiledMolangExpression {
            first_op,
            op_count,
            max_stack: 1,
        })
        .into();
    compiled.animation_keyframes[0].expressions = [None; 3];
    compiled.animation_keyframes[1].expressions = [Some(1), None, None];
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

fn spent(frame: &ActorRenderFrame<'_>) -> usize {
    MAX_MOLANG_OPS_PER_RENDER_FRAME - frame.remaining_ops()
}

/// Resolving scale, geometry and bounds shares one lookup until the next admission.
#[test]
fn admission_reuses_only_the_current_actors_lookup() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counted<'a>(&'a HashMap<u64, TestActor>, AtomicUsize);
    impl AnimatedActors for Counted<'_> {
        fn animated_actor(&self, id: u64) -> Option<&dyn AnimatedActor> {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0.animated_actor(id)
        }
    }
    let lobby = Lobby::new(2, |_| 10.0);
    let actors = Counted(&lobby.actors, AtomicUsize::new(0));
    let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.5);
    for (count, id) in [(1, 1), (2, 2), (3, 1)] {
        assert!(!frame.samples_during_admission(id));
        let rig = frame.sample_rig_scale(lobby.store.get(id).unwrap());
        assert_eq!(rig.actor.runtime_id, id);
        let _ = frame.may_replace_body_geometry(id);
        let _ = frame.body_geometry_bounds(id);
        assert_eq!(actors.1.load(Ordering::Relaxed), count);
    }
    assert!(frame.body_geometry_bounds(3).is_none());
}

#[test]
fn tiers_follow_distance_view_urgency_and_budgets() {
    use AnimationTier::{High, LowFrequency, Medium};
    let crowded = AnimationLod {
        crowd: CROWD + 1,
        ..Default::default()
    };
    let sparse = AnimationLod {
        crowd: CROWD,
        ..crowded
    };
    let empty = AnimationWork::default();
    let subject = |blocks: f32, centred, urgent| Subject {
        distance_squared: blocks * blocks,
        centred,
        urgent,
    };
    for (lod, blocks, centred, urgent, expected) in [
        (crowded, CLOSE_BLOCKS, false, false, High),
        (crowded, 15.0, true, false, High),
        (crowded, 15.0, false, false, Medium),
        (sparse, 15.0, false, false, High),
        (sparse, 30.0, true, false, Medium),
        (sparse, 60.0, true, false, LowFrequency),
        (crowded, 60.0, false, true, High),
        (crowded, f32::NAN, false, false, High),
    ] {
        assert_eq!(
            lod.tier(subject(blocks, centred, urgent), &empty),
            expected,
            "{blocks} blocks, centred {centred}, urgent {urgent}, crowd {}",
            lod.crowd
        );
    }
    let near_full = AnimationWork {
        high: HIGH_BUDGET,
        ..empty
    };
    let full = AnimationWork {
        medium: MEDIUM_BUDGET,
        ..near_full
    };
    assert_eq!(crowded.tier(subject(12.0, true, false), &near_full), Medium);
    assert_eq!(
        crowded.tier(subject(12.0, true, false), &full),
        LowFrequency
    );
    assert_eq!(crowded.tier(subject(12.0, true, true), &full), High);
    assert_eq!(
        crowded.tier(subject(CLOSE_BLOCKS, false, false), &full),
        High
    );
}

#[test]
fn retained_window_ends_before_the_first_player_needs_a_pose() {
    let lobby = Lobby::new(1, |_| 4.0);
    let frame = lobby.frame(Some(fast_draw(10)), 0.2);
    let deadline = frame.next_animation_wakeup().unwrap();
    assert!(deadline > fast_draw(11).now);
    assert!(deadline <= fast_draw(18).now);
    assert_eq!(
        lobby.frame(Some(fast_draw(11)), 0.21).animation_work().held,
        1
    );
}

/// Frame times at the refresh ceiling round alternately up and down to whole nanoseconds.
#[test]
fn high_tier_never_skips_a_refresh_at_the_phase_boundary() {
    for hz in [60, 75, 120, 144, 165, 240, 360] {
        for frame in 0..=u64::from(hz) {
            let lod = AnimationLod {
                refresh: FrameRate::from_hz(hz),
                ..AnimationLod::at_fps(frame, 1, hz)
            };
            assert_eq!(AnimationTier::High.slot(0, &lod), frame);
        }
    }
}

/// Uneven frame times put two draws in one display slot, which must not repeat a pose.
#[test]
fn jittered_draws_at_the_refresh_rate_never_hold_near_or_urgent_players() {
    // Offsets in refresh intervals. Consecutive draws stay at least 0.6 apart.
    const JITTER: [f64; 5] = [0.0, 0.2, -0.2, 0.1, -0.15];
    for hz in [60, 144, 165, 240, 360] {
        for action in ["near", "targeted", "swinging"] {
            let lobby = || {
                let mut lobby = Lobby::new(8, |_| if action == "near" { 4.0 } else { 60.0 });
                match action {
                    "targeted" => lobby.camera[0] = lobby.actors[&1].position[0],
                    "swinging" => {
                        for id in lobby.ids() {
                            lobby
                                .store
                                .start_swing(id, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS);
                        }
                        // The first tick starts the swing at rest; the second moves the arm.
                        lobby.tick();
                        lobby.tick();
                    }
                    _ => {}
                }
                lobby
            };
            let (paced, exact) = (lobby(), lobby());
            let ids = paced.ids();
            let lod = |index: u64| AnimationLod {
                now: Duration::from_secs_f64(
                    (index as f64 + JITTER[index as usize % JITTER.len()]) / f64::from(hz),
                ),
                refresh: FrameRate::from_hz(hz),
                ..AnimationLod::at_fps(index, ids.len(), hz)
            };
            let mut shared_slots = 0;
            for index in 1..=30 {
                let slot = |id, index| AnimationTier::High.slot(id, &lod(index));
                shared_slots += ids
                    .iter()
                    .filter(|&&id| index > 1 && slot(id, index) == slot(id, index - 1))
                    .count();
                let alpha = index as f32 / 32.0;
                let mut actual = paced.frame(Some(lod(index)), alpha);
                let work = actual.animation_work();
                assert_eq!(
                    (work.high, work.held),
                    (ids.len(), 0),
                    "{action} at {hz} Hz, frame {index}"
                );
                let mut expected = exact.frame(None, alpha);
                assert!(
                    output(&mut actual, &ids) == output(&mut expected, &ids),
                    "{action} at {hz} Hz froze on frame {index}"
                );
            }
            assert!(shared_slots > 0, "the jitter must share slots at {hz} Hz");
        }
    }
}

/// Servers may number actors with gaps, which plain `id % stride` would pile onto one frame.
#[test]
fn stepped_ids_sample_once_per_stride_and_spread_over_its_frames() {
    for (tier, stride) in [(AnimationTier::Medium, 2), (AnimationTier::LowFrequency, 5)] {
        for step in 1..=4 {
            let ids: Vec<u64> = (1..=100).map(|id| id * step).collect();
            for &id in &ids {
                let samples = (1..=stride)
                    .filter(|&frame| due_at_sixty(tier, id, frame))
                    .count();
                assert_eq!(samples, 1, "id {id}");
            }
            for frame in 1..=stride {
                let due = ids
                    .iter()
                    .filter(|&&id| due_at_sixty(tier, id, frame))
                    .count();
                assert!(
                    due.abs_diff(100 / stride as usize) <= 3,
                    "{tier:?}, id step {step}, frame {frame}: {due} due"
                );
            }
        }
    }
}

#[test]
fn a_hundred_actor_lobby_samples_under_half_its_poses_every_frame() {
    let blocks = |id: u64| match id {
        1..=10 => 4.0 + id as f32 * 0.9,
        11..=50 => 17.0 + (id - 10) as f32 * 0.45,
        _ => 40.0 + (id - 50) as f32,
    };
    let mut paced = Lobby::new(100, blocks);
    let mut exact = Lobby::new(100, blocks);
    assert_eq!(
        paced.paced(0, 0.05).animation_work().held,
        0,
        "actors never drawn before all sample"
    );
    let _ = exact.frame(None, 0.05);
    let (mut paced_total, mut exact_total) = (0usize, 0usize);
    let (mut paced_peak, mut exact_peak) = (0usize, 0usize);
    for index in 1..=30 {
        if index % 3 == 0 {
            paced.tick();
            exact.tick();
        }
        let alpha = 0.1 + (index % 3) as f32 * 0.3;
        let mut frame = paced.paced(index, alpha);
        let work = frame.animation_work();
        assert_eq!(
            (work.high, work.medium, work.low_frequency),
            (10, MEDIUM_BUDGET, 58)
        );
        let sampled = work.crowd() - work.held;
        assert!(
            (35..=41).contains(&sampled),
            "frame {index} sampled {sampled} actors"
        );
        let (ops, every) = (spent(&frame), spent(&exact.frame(None, alpha)));
        paced_total += ops;
        exact_total += every;
        paced_peak = paced_peak.max(ops);
        exact_peak = exact_peak.max(every);
        for id in paced.ids() {
            let layers = frame.layers_with_skin(id).unwrap();
            assert!(!layers.render.is_empty(), "actor {id}");
            for layer in layers.render.iter() {
                let [previous, current] = paced.drawn(id, layer);
                assert!(!current.is_empty());
                assert_eq!(current.len(), previous.len());
                for bone in current.iter().chain(previous) {
                    assert!(
                        bone.rotation
                            .iter()
                            .chain(&bone.translation_scale)
                            .all(|value| value.is_finite())
                    );
                }
            }
        }
    }
    assert!(
        paced_total < exact_total,
        "total ops: {paced_total} vs {exact_total}"
    );
    assert!(
        paced_peak * 2 < exact_peak,
        "peak frame ops: {paced_peak} vs {exact_peak}"
    );
    assert_eq!(paced.store.frame_fallbacks(), 0);
}

/// A held pose must come from the current tick, or actors would snap back when a tick ends.
#[test]
fn held_frames_reuse_the_ticks_sample_then_the_next_ticks_completed_pose() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    let sampled = lobby.paced(3, 0.1).layers_with_skin(1).unwrap();
    let pose = Arc::clone(&sampled.render[0].pose);
    let mut frame = lobby.paced(4, 0.6);
    assert_eq!((frame.animation_work().held, spent(&frame)), (1, 0));
    let held = frame.layers_with_skin(1).unwrap();
    assert!(std::ptr::eq(&*held, &*sampled));
    assert!(Arc::ptr_eq(&held.render[0].pose, &pose));
    drop(sampled);
    drop(held);
    drop(frame);
    let last_tick = lobby.store.get(1).unwrap().current.to_vec();
    lobby.tick();
    let mut frame = lobby.paced(5, 0.1);
    assert_eq!((frame.animation_work().held, spent(&frame)), (1, 0));
    let held = frame.layers_with_skin(1).unwrap();
    assert_eq!(&*held.render, lobby.store.get(1).unwrap().render);
    let [previous, current] = lobby.drawn(1, &held.render[0]);
    assert_eq!(previous, last_tick, "blends on from the last tick's pose");
    assert_ne!(current, &*pose);
}

/// A crowd around the camera outnumbers the high budget, yet none of it may step.
#[test]
fn close_players_and_mobs_sample_every_frame_past_the_high_budget() {
    const CLOSE: u64 = HIGH_BUDGET as u64 + 10;
    let blocks = |id: u64| 2.0 + id as f32 * 0.15;
    let mob = layered_mob(
        MolangQuery::ModifiedDistanceMoved,
        MolangOp::LoadVariable(SWAY),
    );
    for lobby in [
        Lobby::new(CLOSE, blocks),
        Lobby::mobs(mob, CLOSE, 0.05, blocks),
    ] {
        for index in 0..6 {
            let work = lobby
                .paced(index, 0.1 + index as f32 * 0.1)
                .animation_work();
            assert_eq!(
                (work.high, work.crowd(), work.held),
                (CLOSE as usize, CLOSE as usize, 0),
                "frame {index}"
            );
        }
    }
}

/// A pack layer may follow the camera even when its base skeleton does not.
#[test]
fn pack_layers_hold_complete_samples_until_their_display_or_distance_slot() {
    let sway = MolangOp::LoadVariable(SWAY);
    use AnimationTier::{High, LowFrequency, Medium};
    for (source, read, distance, tier) in [
        (MolangQuery::LifeTime, sway, 4.0, High),
        (MolangQuery::LifeTime, sway, 25.0, Medium),
        (MolangQuery::LifeTime, sway, 60.0, LowFrequency),
        (
            MolangQuery::ModifiedDistanceMoved,
            MolangOp::LoadQuery(CAMERA_DISTANCE),
            60.0,
            High,
        ),
        (MolangQuery::ModifiedDistanceMoved, sway, 60.0, LowFrequency),
    ] {
        let assets = layered_mob(source, read);
        let lobby = || {
            let mut store = ActorAnimationStore::with_assets(Arc::clone(&assets));
            store.set_pack(Some((Arc::clone(&assets), vec![0])));
            let actor = TestActor::default();
            store.insert(1, 0, &actor);
            Lobby::settle(store, HashMap::from([(1, actor)]), 0.0, |_| distance)
        };
        let (mut paced, mut exact) = (lobby(), lobby());
        let body = paced.store.rigs.values().next().unwrap();
        assert!(body.pack);
        assert!(
            !body.render_frame.as_ref().unwrap().samples_camera_poses(),
            "only the layer's own clip may read the camera"
        );
        let mut previous = Vec::new();
        let mut offsets = Vec::new();
        for index in 0..75 {
            let alpha = (index + 1) as f32 / 76.0;
            for lobby in [&mut paced, &mut exact] {
                lobby.camera[2] = (index / 2) as f32 * 0.01;
            }
            let mut actual = paced.frame(Some(fast_draw(index)), alpha);
            let mut expected = exact.frame(None, alpha);
            let slot = |i| tier.slot(1, &fast_draw(i));
            let held = index > 0 && slot(index) == slot(index - 1);
            assert_eq!(
                actual.animation_work().held,
                usize::from(held),
                "{tier:?} frame {index}"
            );
            if held {
                assert_eq!(spent(&actual), 0);
            } else {
                previous = output(&mut expected, &[1]);
            }
            assert_eq!(
                output(&mut actual, &[1]),
                previous,
                "{tier:?} frame {index}"
            );
            let layers = expected.layers_with_skin(1).unwrap();
            assert_eq!(layers.render[0].geometry, Some(1));
            let [previous, current] = exact
                .drawn(1, &layers.render[0])
                .map(|pose| pose[0].translation_scale[0]);
            offsets.push((previous + (current - previous) * alpha).abs());
        }
        if source == MolangQuery::LifeTime {
            assert!(offsets.is_sorted_by(|a, b| a < b), "{offsets:?}");
        }
    }
}

#[test]
fn a_held_actor_samples_at_once_when_its_state_changes_or_it_comes_near() {
    fn set_flag(lobby: &mut Lobby, flag: ActorFlag) {
        lobby.actors.get_mut(&1).unwrap().metadata.insert(
            ActorDataKey::Flags.wire_value(),
            ActorMetadataValue::Flags(1 << flag.wire_value()),
        );
    }
    type Change = fn(&mut Lobby);
    let changes: [(&str, bool, Change); 15] = [
        ("nothing", false, |_| {}),
        ("a tick alone", false, Lobby::tick),
        ("sneaking", true, |l| set_flag(l, ActorFlag::Sneaking)),
        ("swimming", true, |l| set_flag(l, ActorFlag::Swimming)),
        ("gliding", true, |l| set_flag(l, ActorFlag::Gliding)),
        ("sleeping", true, |l| {
            l.actors.get_mut(&1).unwrap().status.sleeping = true;
        }),
        ("using an item", true, |l| set_flag(l, ActorFlag::UsingItem)),
        ("damage", true, |l| {
            l.actors.get_mut(&1).unwrap().status.overlay_alpha = 0.5;
        }),
        ("death", true, |l| {
            l.actors.get_mut(&1).unwrap().status.dead = true;
        }),
        ("a held item", true, |l| {
            l.main_hand = Some("minecraft:diamond_sword".into());
            l.tick();
        }),
        ("armor", true, |l| {
            l.store
                .advance_tick(&l.actors, None, None, true, false, |_| {
                    let mut context = ActorTickContext::default();
                    context.armor[1] = Some(crate::WornArmor {
                        item: "minecraft:diamond_chestplate".into(),
                        fact: Default::default(),
                        dye_rgb: None,
                    });
                    context
                });
        }),
        ("a swing", true, |l| {
            l.store.start_swing(1, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS);
            // The first tick starts the swing at rest; the second moves the arm.
            l.tick();
            l.tick();
        }),
        ("a reset", true, |l| {
            l.store.mark_reset(1);
            l.tick();
        }),
        ("coming near", true, |l| {
            l.actors.get_mut(&1).unwrap().position[2] = 10.0;
        }),
        ("being targeted", true, |l| {
            l.actors.get_mut(&1).unwrap().position[0] = 0.0;
        }),
    ];
    assert!((3..=6).all(|frame| !due_at_sixty(AnimationTier::LowFrequency, 1, frame)));
    for fps in [60, 900] {
        let held = |lobby: &Lobby, index, alpha| {
            lobby
                .frame(Some(AnimationLod::at_fps(index, 1, fps)), alpha)
                .animation_work()
                .held
        };
        for (name, wakes, change) in changes {
            let mut lobby = Lobby::new(1, |_| 60.0);
            assert_eq!(held(&lobby, 3, 0.1), 0);
            assert_eq!(held(&lobby, 4, 0.2), 1);
            change(&mut lobby);
            assert_eq!(held(&lobby, 5, 0.5) == 0, wakes, "{name} at {fps} FPS");
        }
    }
    let lobby = Lobby::new(1, |_| 60.0);
    lobby.paced(3, 0.1);
    let returning = lobby.paced(5, 0.3).animation_work();
    assert_eq!(returning.held, 0, "an actor back in view samples at once");
}

/// Frames between ticks must not hash every paced actor's metadata and gear again.
#[test]
fn pose_digests_last_until_the_snapshot_or_rig_changes() {
    use crate::render_frame::tests::Snapshots;
    let mut lobby = Lobby::new(3, |id| 50.0 + id as f32);
    let ids = lobby.ids();
    let reused = |lobby: &Lobby, index, revision| {
        let before = REUSED_DIGESTS.get();
        let actors = Snapshots(&lobby.actors, revision);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], [0.0; 3], 0.5);
        frame.set_animation_lod(AnimationLod::at_fps(index, ids.len(), 900));
        frame.sample_remote_players(&ids);
        assert_eq!(frame.animation_work().low_frequency, ids.len());
        (REUSED_DIGESTS.get() - before, frame.animation_work().held)
    };
    assert_eq!(reused(&lobby, 3, 1), (0, 0));
    assert_eq!(reused(&lobby, 4, 1), (3, 3));
    lobby.actors.get_mut(&2).unwrap().metadata.insert(
        ActorDataKey::Flags.wire_value(),
        ActorMetadataValue::Flags(1 << ActorFlag::Sneaking.wire_value()),
    );
    assert_eq!(
        reused(&lobby, 5, 2),
        (0, 2),
        "only the sneaking actor wakes"
    );
    assert_eq!(reused(&lobby, 6, 2), (3, 3));
    lobby.main_hand = Some("minecraft:diamond_sword".into());
    lobby.tick();
    assert_eq!(reused(&lobby, 7, 2), (0, 0), "a tick can change gear");
}

#[test]
fn a_fully_held_crowd_needs_no_worker_list_or_pose_allocations() {
    let lobby = Lobby::new(16, |_| 60.0);
    let ids = lobby.ids();
    let frame = |index| {
        let mut frame =
            ActorRenderFrame::new(&lobby.store, &lobby.actors, [0.0; 2], lobby.camera, 0.5);
        frame.reserve_layers(ids.len());
        frame.set_animation_lod(AnimationLod {
            frame: index,
            crowd: ids.len(),
            ..Default::default()
        });
        frame
    };
    frame(1).sample_ordered(&ids);
    let mut next = frame(2);
    let (_, allocations) = test_alloc::count(|| next.sample_ordered(&ids));
    assert_eq!(next.animation_work().held, ids.len());
    assert_eq!(spent(&next), 0);
    assert_eq!(allocations, 0);
}

#[test]
fn tick_replacement_discards_the_previous_layer_dependency_decision() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    let dependencies = |lobby: &Lobby| {
        let state = lobby.store.rigs.values().next().unwrap();
        state
            .render_frame
            .as_ref()
            .unwrap()
            .cache
            .lock()
            .unwrap()
            .layer_timing
    };
    assert_eq!(dependencies(&lobby), None);
    lobby.paced(3, 0.1);
    assert_eq!(dependencies(&lobby), Some(camera::LayerTiming::Tick));
    lobby.tick();
    assert_eq!(dependencies(&lobby), None);
    lobby.paced(4, 0.2);
    assert_eq!(dependencies(&lobby), Some(camera::LayerTiming::Tick));
}

#[test]
fn stamped_pose_digest_refreshes_on_actor_revision_and_tick_equipment() {
    let held = |lobby: &Lobby, index, stamp| {
        let actors = crate::render_frame::tests::Snapshots(&lobby.actors, stamp);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.5);
        frame.set_animation_lod(fast_draw(index));
        frame.sample_remote_players(&[1]);
        frame.animation_work().held
    };
    for distance in [4.0, 10.0, 60.0] {
        let mut lobby = Lobby::new(1, |_| distance);
        assert_eq!(held(&lobby, 5, 10), 0);
        assert_eq!(held(&lobby, 6, 10), 1);
        lobby.actors.get_mut(&1).unwrap().metadata.insert(
            ActorDataKey::Flags.wire_value(),
            ActorMetadataValue::Flags(1 << ActorFlag::Sneaking.wire_value()),
        );
        assert_eq!(held(&lobby, 7, 11), 0);
        assert_eq!(held(&lobby, 8, 11), 1);
        lobby.main_hand = Some("minecraft:diamond_sword".into());
        lobby.stride = 0.0;
        lobby.tick();
        assert_eq!(held(&lobby, 9, 11), 0);
        assert_eq!(held(&lobby, 10, 11), 1);
        lobby
            .store
            .advance_tick(&lobby.actors, None, None, true, false, |_| {
                let mut context = ActorTickContext {
                    main_hand: lobby.main_hand.clone(),
                    ..Default::default()
                };
                context.armor[1] = Some(crate::WornArmor {
                    item: "minecraft:diamond_chestplate".into(),
                    fact: Default::default(),
                    dye_rgb: None,
                });
                context
            });
        assert_eq!(held(&lobby, 11, 11), 0);
        assert_eq!(held(&lobby, 12, 11), 1);
    }
}

#[test]
fn only_close_and_targeted_high_actors_follow_ticks_within_a_slot() {
    let sample = |lobby: &Lobby, index, alpha| {
        lobby
            .frame(Some(AnimationLod::at_fps(index, 1, 900)), alpha)
            .animation_work()
    };
    for (distance, targeted, held) in [(4.0, false, 0), (10.0, true, 0), (10.0, false, 1)] {
        let mut lobby = Lobby::new(1, |_| distance);
        if targeted {
            lobby.camera[0] = lobby.actors[&1].position[0];
        }
        assert_eq!(sample(&lobby, 2, 0.96).high, 1);
        assert_eq!(sample(&lobby, 3, 0.98).held, 1);
        lobby.tick();
        assert_eq!(sample(&lobby, 4, 0.01).held, held, "{distance}, {targeted}");
    }
}

/// The live store advances both bulk stamps on a fixed tick. Only due slots need a sample.
#[test]
fn a_high_crowd_spreads_bulk_tick_work_and_wakes_on_individual_edits() {
    use crate::render_frame::tests::Snapshots;

    let mut lobby = Lobby::new(HIGH_BUDGET as u64, |_| 10.0);
    let ids = lobby.ids();
    let work = |lobby: &Lobby, index, stamp| {
        let actors = Snapshots(&lobby.actors, stamp);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.1);
        frame.set_animation_lod(fast_draw(index));
        frame.sample_remote_players(&ids);
        let work = frame.animation_work();
        assert_eq!(work.high, ids.len());
        work.high - work.held
    };
    let boundary = 75;
    assert_eq!(work(&lobby, boundary - 1, 1), ids.len());
    lobby.store.advance_tick_in_parts(
        &lobby.actors,
        None,
        None,
        true,
        true,
        Some(2),
        |_| (ActorTickContext::default(), None, ()),
        |_, context, ()| context,
    );
    for index in boundary..boundary + 12 {
        let slot = |id, index| AnimationTier::High.slot(id, &fast_draw(index));
        let due = ids
            .iter()
            .filter(|&&id| slot(id, index - 1) != slot(id, index))
            .count();
        assert_eq!(work(&lobby, index, 2), due, "draw {index}");
        assert!(due < ids.len() / 4);
    }
    assert_eq!(work(&lobby, boundary + 12, 3), ids.len(), "new snapshots");
}

#[test]
fn a_high_actor_wakes_on_rig_edits_and_hurt_inside_a_slot() {
    use crate::render_frame::tests::Snapshots;

    let mut lobby = Lobby::new(1, |_| 10.0);
    let held = |lobby: &Lobby, index| {
        let actors = Snapshots(&lobby.actors, 1);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.1);
        frame.set_animation_lod(fast_draw(index));
        frame.sample_remote_players(&[1]);
        frame.animation_work().held
    };
    assert_eq!(held(&lobby, 5), 0);
    lobby.tick();
    assert_eq!(held(&lobby, 6), 1);
    let lifetime = lobby.store.runtime_to_lifetime[&1];
    lobby.store.rigs.get_mut(&lifetime).unwrap();
    assert_eq!(held(&lobby, 7), 0, "independent rig revision");
    assert_eq!(held(&lobby, 8), 1);
    lobby.actors.get_mut(&1).unwrap().status.hurt_time = 3;
    lobby.tick();
    assert_eq!(held(&lobby, 9), 0, "damage on the next tick");
}

/// Nearby players never draw a stale tick or snapshot, and their slots spread the samples between.
#[test]
fn a_high_crowd_samples_new_ticks_and_snapshots_at_once_then_spreads_its_slots() {
    use crate::render_frame::tests::Snapshots;
    use simulation_clock::TICKS_PER_SECOND;

    const FPS: u32 = 1_200;
    const REFRESH: u32 = 120;
    let boundary = u64::from(FPS / TICKS_PER_SECOND);
    let mut lobby = Lobby::new(20, |_| 4.0);
    let ids = lobby.ids();
    let lod = |index| AnimationLod {
        refresh: FrameRate::from_hz(REFRESH),
        ..AnimationLod::at_fps(index, ids.len(), FPS)
    };
    {
        let actors = Snapshots(&lobby.actors, 1);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.99);
        frame.set_animation_lod(lod(boundary - 1));
        frame.sample_remote_players(&ids);
        assert_eq!(frame.animation_work().high, ids.len());
    }
    lobby.tick();
    let mut spread = 0;
    for step in 0..u64::from(FPS / REFRESH) + 2 {
        let index = boundary + step;
        // Another movement snapshot arrives between ticks.
        if step == 1 {
            for actor in lobby.actors.values_mut() {
                actor.position[0] += 0.01;
            }
        }
        let actors = Snapshots(&lobby.actors, if step == 0 { 2 } else { 3 });
        let alpha = step as f32 / boundary as f32;
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, alpha);
        frame.set_animation_lod(lod(index));
        frame.sample_remote_players(&ids);
        let work = frame.animation_work();
        assert_eq!(work.high, ids.len());
        let sampled = work.high - work.held;
        if step < 2 {
            assert_eq!(sampled, ids.len(), "frame {index}");
        } else {
            let slot = |id, frame| AnimationTier::High.slot(id, &lod(frame));
            let due = ids
                .iter()
                .filter(|&&id| slot(id, index) != slot(id, index - 1))
                .count();
            assert_eq!(sampled, due, "frame {index}");
            assert!((1..=3).contains(&due), "frame {index} sampled {due}");
            spread += due;
        }
        for &id in &ids {
            let layers = frame.sampled_layers(id).unwrap();
            let completed = lobby.store.get(id).unwrap().render;
            assert!(!std::ptr::eq(layers.render.as_ref(), completed));
        }
    }
    assert_eq!(spread, ids.len(), "one display slot samples everyone once");
    assert_eq!(lobby.store.frame_fallbacks(), 0);
}

/// Each change wakes on its own draw, while the following sub-millisecond draw holds.
#[test]
fn targeted_players_wake_through_combat_transitions_and_hold_between_them() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    lobby.camera[0] = lobby.actors[&1].position[0];
    let work = |lobby: &Lobby, index| {
        let frame = lobby.frame(Some(fast_draw(index)), index as f32 / 75.0);
        if frame.animation_work().held != 0 {
            assert_eq!(spent(&frame), 0);
        }
        (frame.animation_work().high, frame.animation_work().held)
    };
    type Change = fn(&mut Lobby);
    let changes: [Change; 5] = [
        |_| {},
        |l| l.actors.get_mut(&1).unwrap().status.hurt_time = 3,
        |l| l.actors.get_mut(&1).unwrap().status.overlay_alpha = 0.5,
        Lobby::tick,
        |l| {
            let status = &mut l.actors.get_mut(&1).unwrap().status;
            (status.hurt_time, status.overlay_alpha) = (0, 0.0);
        },
    ];
    for (index, change) in (5..).step_by(2).zip(changes) {
        change(&mut lobby);
        assert_eq!(work(&lobby, index), (1, 0), "frame {index}");
        assert_eq!(work(&lobby, index + 1), (1, 1), "frame {}", index + 1);
    }
    lobby.camera[0] = 0.0;
    assert_eq!(work(&lobby, 15), (0, 0), "leaving the crosshair samples");
    assert_eq!(work(&lobby, 16), (0, 1));
}

/// At 1,500 FPS draws 10 through 14 share a combat slot. Even a snapshot with
/// unchanged flags must wake the pose, including Java controller sampling.
#[test]
fn combat_wakes_on_snapshot_and_mode_changes_within_one_slot() {
    let mut lobby = Lobby::new(1, |_| 4.0);
    lobby.camera[0] = lobby.actors[&1].position[0];
    let held = |index, stamp, java| {
        let actors = crate::render_frame::tests::Snapshots(&lobby.actors, stamp);
        let mut frame = ActorRenderFrame::new(
            &lobby.store,
            &actors,
            [0.0; 2],
            lobby.camera,
            index as f32 / 75.0,
        );
        frame.set_animation_lod(fast_draw(index));
        if java {
            frame.java_layers(1).unwrap();
        } else {
            frame.sample_remote_players(&[1]);
        }
        assert_eq!(frame.animation_work().high, 1);
        frame.animation_work().held
    };
    assert_eq!(held(10, 1, false), 0);
    assert_eq!(held(11, 1, false), 1);
    assert_eq!(held(12, 2, false), 0);
    assert_eq!(held(13, 2, true), 0);
    assert_eq!(held(14, 3, true), 0);
}

#[test]
fn a_targeted_player_wakes_on_flags_ground_contact_and_equipment_within_one_slot() {
    let mut lobby = Lobby::new(1, |_| 4.0);
    lobby.camera[0] = lobby.actors[&1].position[0];
    lobby.actors.get_mut(&1).unwrap().on_ground = Some(true);
    let held = |lobby: &Lobby, index| {
        let frame = lobby.frame(Some(fast_draw(index)), index as f32 / 75.0);
        assert_eq!(frame.animation_work().high, 1);
        frame.animation_work().held
    };
    assert_eq!(held(&lobby, 9), 0);
    assert_eq!(held(&lobby, 10), 1);
    for (index, flag) in [(11, ActorFlag::Sprinting), (12, ActorFlag::Sneaking)] {
        lobby.actors.get_mut(&1).unwrap().metadata.insert(
            ActorDataKey::Flags.wire_value(),
            ActorMetadataValue::Flags(1 << flag.wire_value()),
        );
        assert_eq!(held(&lobby, index), 0);
    }
    lobby.actors.get_mut(&1).unwrap().on_ground = Some(false);
    assert_eq!(held(&lobby, 13), 0);
    lobby.main_hand = Some("minecraft:diamond_sword".into());
    lobby.tick();
    assert_eq!(held(&lobby, 14), 0);
}

#[test]
fn first_person_samples_match_unpaced_frames_inside_a_high_slot() {
    let local = || {
        let mut lobby = Lobby::new(1, |_| 4.0);
        lobby
            .store
            .advance_tick(&lobby.actors, None, None, true, false, |_| {
                ActorTickContext {
                    is_local: true,
                    is_local_player: true,
                    is_local_first_person: true,
                    ..Default::default()
                }
            });
        lobby
    };
    let (paced, exact) = (local(), local());
    for index in 5..=12 {
        let alpha = index as f32 / 75.0;
        let mut actual = paced.frame(Some(fast_draw(index)), alpha);
        let mut expected = exact.frame(None, alpha);
        assert_eq!(actual.animation_work(), AnimationWork::default());
        assert_eq!(spent(&actual), spent(&expected));
        assert_eq!(output(&mut actual, &[1]), output(&mut expected, &[1]));
    }
}

/// A swing or reset request can change the rig before either the actor stamp or tick advances.
#[test]
fn stamped_players_wake_on_swing_start_and_reset_before_the_next_tick() {
    for distance in [4.0, 60.0] {
        let work = |lobby: &Lobby, index| {
            let actors = crate::render_frame::tests::Snapshots(&lobby.actors, 1);
            let mut frame =
                ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.2);
            frame.set_animation_lod(fast_draw(index));
            frame.sample_remote_players(&[1]);
            frame.animation_work()
        };
        let paced = || {
            let lobby = Lobby::new(1, |_| distance);
            assert_eq!(work(&lobby, 5).held, 0);
            assert_eq!(work(&lobby, 6).held, 1);
            lobby
        };
        let mut lobby = paced();
        lobby.store.mark_reset(1);
        assert_eq!(work(&lobby, 7).held, 0, "a reset wakes");

        let mut lobby = paced();
        lobby
            .store
            .start_swing(1, ACTOR_SWING_TICKS, ACTOR_SWING_TICKS);
        for index in 7..=10 {
            if index == 9 {
                lobby.tick();
            }
            let swinging = work(&lobby, index);
            assert_eq!(swinging.high, 1);
            assert_eq!(
                swinging.held,
                usize::from(index == 8 || index == 10),
                "frame {index}"
            );
        }
    }
}

/// Paired transitions across flag words (e.g. Flags bit 1 and FlagsThird bit 1) must not cancel.
#[test]
fn stamped_distant_players_wake_on_paired_flag_word_transitions_within_one_slot() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    let actor = lobby.actors.get_mut(&1).unwrap();
    actor.metadata.insert(
        ActorDataKey::Flags.wire_value(),
        ActorMetadataValue::Flags(0),
    );
    actor.metadata.insert(
        ActorDataKey::FlagsThird.wire_value(),
        ActorMetadataValue::FlagsExtended(0),
    );
    let held = |lobby: &Lobby, index, stamp| {
        let actors = crate::render_frame::tests::Snapshots(&lobby.actors, stamp);
        let mut frame = ActorRenderFrame::new(&lobby.store, &actors, [0.0; 2], lobby.camera, 0.2);
        frame.set_animation_lod(fast_draw(index));
        frame.sample_remote_players(&[1]);
        let work = frame.animation_work();
        assert_eq!(work.low_frequency, 1);
        work.held
    };
    assert_eq!(held(&lobby, 5, 1), 0);
    assert_eq!(held(&lobby, 6, 1), 1);
    let sneaking = 1_u64 << ActorFlag::Sneaking.wire_value();
    let actor = lobby.actors.get_mut(&1).unwrap();
    actor.metadata.insert(
        ActorDataKey::Flags.wire_value(),
        ActorMetadataValue::Flags(sneaking),
    );
    actor.metadata.insert(
        ActorDataKey::FlagsThird.wire_value(),
        ActorMetadataValue::FlagsExtended(sneaking),
    );
    assert_eq!(held(&lobby, 7, 2), 0);
    assert_eq!(held(&lobby, 8, 2), 1);
    lobby.actors.get_mut(&1).unwrap().metadata.insert(
        ActorDataKey::FlagsTwo.wire_value(),
        ActorMetadataValue::FlagsExtended(sneaking),
    );
    assert_eq!(held(&lobby, 9, 3), 0, "the middle word also wakes");
    assert_eq!(held(&lobby, 10, 4), 1, "unchanged words still hold");
}

#[test]
fn a_distant_player_wakes_on_equip_then_holds_the_armed_pose() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    lobby.paced(3, 0.1);
    lobby.main_hand = Some("minecraft:diamond_sword".into());
    lobby.tick();
    let mut equipped = lobby.paced(4, 0.2);
    let work = equipped.animation_work();
    assert_eq!((work.low_frequency, work.held), (1, 0));
    let sampled = equipped.layers_with_skin(1).unwrap();

    let mut next = lobby.paced(5, 0.6);
    let work = next.animation_work();
    assert_eq!((work.low_frequency, work.held, spent(&next)), (1, 1, 0));
    assert!(std::ptr::eq(&*sampled, &*next.layers_with_skin(1).unwrap()));
}

#[test]
fn near_and_local_actors_match_an_unpaced_frame_exactly() {
    for (local, blocks) in [(false, 6.0), (true, 60.0)] {
        let lobby = || {
            let mut lobby = Lobby::new(10, |id| blocks + id as f32 * 0.5);
            lobby.local = local;
            lobby.tick();
            lobby
        };
        let (mut paced, mut exact) = (lobby(), lobby());
        for index in 0..9 {
            if index % 3 == 0 {
                paced.tick();
                exact.tick();
            }
            let alpha = 0.1 + (index % 3) as f32 * 0.3;
            let (mut actual, mut expected) = (paced.paced(index, alpha), exact.frame(None, alpha));
            let work = actual.animation_work();
            assert_eq!(
                (work.high, work.crowd()),
                if local { (0, 0) } else { (10, 10) }
            );
            assert_eq!(actual.remaining_ops(), expected.remaining_ops());
            let ids = paced.ids();
            assert!(output(&mut actual, &ids) == output(&mut expected, &ids));
        }
    }
}

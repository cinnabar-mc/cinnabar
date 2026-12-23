use super::super::tests::{crowd, output};
use super::*;
use protocol_ids::{ActorDataKey, ActorFlag};

/// Beside the view ray, so distance alone picks the tier. Views look along +Z from the origin.
const ASIDE: f32 = 2.5;

/// Walking players whose opening swings have finished.
struct Lobby {
    store: ActorAnimationStore,
    actors: HashMap<u64, TestActor>,
    main_hand: Option<Arc<str>>,
    local: bool,
}

impl Lobby {
    /// Stands each id's body centre at eye level, `blocks(id)` ahead of the camera.
    fn new(count: u64, blocks: impl Fn(u64) -> f32) -> Self {
        let (store, mut actors) = crowd(count, 0);
        for (&id, actor) in &mut actors {
            actor.position = [ASIDE, -DEFAULT_HALF_HEIGHT, blocks(id)];
        }
        let mut lobby = Self {
            store,
            actors,
            main_hand: None,
            local: false,
        };
        for _ in 0..8 {
            lobby.tick();
        }
        lobby
    }

    fn tick(&mut self) {
        for actor in self.actors.values_mut() {
            actor.previous_position = actor.position;
            actor.position[0] += 0.05;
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
        let mut frame = ActorRenderFrame::new(&self.store, &self.actors, [0.0; 2], [0.0; 3], alpha);
        if let Some(lod) = lod {
            frame.set_animation_lod(lod);
        }
        frame.sample_ordered(&self.ids());
        frame
    }

    fn paced(&self, index: u64, alpha: f32) -> ActorRenderFrame<'_> {
        self.frame(
            Some(AnimationLod {
                frame: index,
                crowd: self.actors.len(),
            }),
            alpha,
        )
    }
}

fn spent(frame: &ActorRenderFrame<'_>) -> usize {
    MAX_MOLANG_OPS_PER_RENDER_FRAME - frame.remaining_ops()
}

#[test]
fn tiers_follow_distance_view_urgency_and_budgets() {
    use AnimationTier::{High, LowFrequency, Medium};
    let crowded = AnimationLod {
        frame: 0,
        crowd: CROWD + 1,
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
        (crowded, 7.0, false, false, High),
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
    assert_eq!(crowded.tier(subject(5.0, true, false), &near_full), Medium);
    assert_eq!(crowded.tier(subject(5.0, true, false), &full), LowFrequency);
    assert_eq!(crowded.tier(subject(5.0, true, true), &full), High);
}

/// Servers may number actors with gaps, which plain `id % stride` would pile onto one frame.
#[test]
fn stepped_ids_sample_once_per_stride_and_spread_over_its_frames() {
    for tier in [AnimationTier::Medium, AnimationTier::LowFrequency] {
        let stride = tier.stride();
        for step in 1..=4 {
            let ids: Vec<u64> = (1..=100).map(|id| id * step).collect();
            for &id in &ids {
                let samples = (0..stride).filter(|&frame| tier.due(id, frame)).count();
                assert_eq!(samples, 1, "id {id}");
            }
            for frame in 0..stride {
                let due = ids.iter().filter(|&&id| tier.due(id, frame)).count();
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
        assert!(ops * 2 < every, "frame {index}: {ops} of {every} ops");
        for id in paced.ids() {
            let layers = frame.layers_with_skin(id).unwrap();
            assert!(!layers.render.is_empty(), "actor {id}");
            for layer in layers.render.iter() {
                assert!(!layer.pose.is_empty());
                assert_eq!(layer.pose.len(), layer.previous_pose.len());
                for bone in layer.pose.iter().chain(layer.previous_pose.iter()) {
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
    assert_eq!(paced.store.frame_fallbacks(), 0);
}

/// A held pose must come from the current tick, or actors would snap back when a tick ends.
#[test]
fn held_frames_reuse_the_ticks_sample_then_the_next_ticks_completed_pose() {
    let mut lobby = Lobby::new(1, |_| 60.0);
    let sampled = lobby.paced(3, 0.1).layers_with_skin(1).unwrap().render;
    let sampled = sampled.into_owned();
    let mut frame = lobby.paced(4, 0.6);
    assert_eq!((frame.animation_work().held, spent(&frame)), (1, 0));
    let held = frame.layers_with_skin(1).unwrap();
    assert_eq!(&*held.render, &*sampled);
    assert!(Arc::ptr_eq(&held.render[0].pose, &sampled[0].pose));
    drop(held);
    drop(frame);
    lobby.tick();
    let mut frame = lobby.paced(5, 0.1);
    assert_eq!((frame.animation_work().held, spent(&frame)), (1, 0));
    let held = frame.layers_with_skin(1).unwrap();
    assert_eq!(&*held.render, lobby.store.get(1).unwrap().render);
    assert_ne!(held.render[0].pose, sampled[0].pose);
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
    let changes: [(&str, bool, Change); 13] = [
        ("nothing", false, |_| {}),
        ("a tick alone", false, Lobby::tick),
        ("sneaking", true, |l| set_flag(l, ActorFlag::Sneaking)),
        ("swimming", true, |l| set_flag(l, ActorFlag::Swimming)),
        ("gliding", true, |l| set_flag(l, ActorFlag::Gliding)),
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
    assert!((3..=6).all(|frame| !AnimationTier::LowFrequency.due(1, frame)));
    for (name, wakes, change) in changes {
        let mut lobby = Lobby::new(1, |_| 60.0);
        assert_eq!(lobby.paced(3, 0.1).animation_work().held, 0);
        assert_eq!(lobby.paced(4, 0.2).animation_work().held, 1);
        change(&mut lobby);
        assert_eq!(
            lobby.paced(5, 0.5).animation_work().held == 0,
            wakes,
            "{name}"
        );
    }
    let lobby = Lobby::new(1, |_| 60.0);
    lobby.paced(3, 0.1);
    let returning = lobby.paced(5, 0.3).animation_work();
    assert_eq!(returning.held, 0, "an actor back in view samples at once");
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

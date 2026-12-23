//! The Entity Distance setting limits drawn mobs only, never players or simulation.
use super::*;
use crate::presentation::actors::within_entity_distance;
use render_api::EntityDistance;

const HALF_RADIUS: f32 = render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS / 2.0;
const NEAR: [f32; 3] = [0.0, 0.0, -(HALF_RADIUS - 6.0)];
const FAR: [f32; 3] = [0.0, 0.0, -(HALF_RADIUS + 6.0)];
const PLAYERS: [u64; 2] = [1, 2];
const MOBS: [u64; 2] = [11, 12];

/// One player and one mob on each side of half the normal distance, all in view.
fn mixed_world(assets: &Arc<assets::RuntimeEntityAssets>) -> WorldStream {
    let mut stream = crowd_world(
        assets,
        PLAYERS.len() as u64,
        |id| skin(id, false),
        |id| if id == PLAYERS[0] { NEAR } else { FAR },
    );
    for (sequence, id, feet) in [(4, MOBS[0], NEAR), (5, MOBS[1], FAR)] {
        let kind = ActorKind::Entity {
            identifier: "minecraft:creeper".into(),
        };
        stream
            .submit(
                sequence,
                WorldEvent::Actor(ActorEvent::Spawn(spawn(id, kind, feet))),
            )
            .unwrap();
    }
    stream.advance_actor_interpolation_frame(3);
    stream
}

fn drawn(stream: &WorldStream, artwork: &ActorArtworkPages, caches: &mut Caches) -> Vec<u64> {
    let mut drawn: Vec<_> = caches
        .sample(stream, artwork, 0.5)
        .0
        .remotes
        .iter()
        .map(|body| body.submission.input.identity.runtime_id)
        .collect();
    drawn.sort_unstable();
    drawn
}

#[test]
fn half_distance_hides_far_mobs_but_never_players() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = mixed_world(&assets);
    for (percent, expected) in [
        (100, vec![PLAYERS[0], PLAYERS[1], MOBS[0], MOBS[1]]),
        (50, vec![PLAYERS[0], PLAYERS[1], MOBS[0]]),
    ] {
        let mut caches = Caches {
            entity_distance: EntityDistance::from_percent(percent),
            ..Default::default()
        };
        assert_eq!(
            drawn(&stream, &artwork, &mut caches),
            expected,
            "{percent}%"
        );
    }
}

/// Mod coverage draws its requested bodies at any distance, so the setting leaves them alone.
#[test]
fn half_distance_keeps_mobs_requested_by_mod_coverage() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = mixed_world(&assets);
    let mut caches = Caches {
        coverage: vec![MOBS[1]],
        entity_distance: EntityDistance::from_percent(50),
        ..Default::default()
    };
    assert!(drawn(&stream, &artwork, &mut caches).contains(&MOBS[1]));
}

#[test]
fn full_distance_adds_no_limit_and_half_distance_halves_the_candidate_cube() {
    let camera = [100.0, 50.0, -100.0];
    let half = EntityDistance::from_percent(50);
    for axis in 0..3 {
        for sign in [-1.0, 1.0] {
            let at = |offset: f32| {
                let mut position = camera;
                position[axis] += sign * offset;
                position
            };
            assert!(within_entity_distance(
                at(10_000.0),
                camera,
                EntityDistance::FULL
            ));
            assert!(within_entity_distance(at(HALF_RADIUS), camera, half));
            assert!(!within_entity_distance(at(HALF_RADIUS + 1.0), camera, half));
        }
    }
}

/// Everything interaction reads must match while a hidden mob walks, tick by tick.
#[test]
fn half_distance_leaves_motion_picks_and_hitboxes_unchanged() {
    let (assets, _) = catalog(None, true, "Geometry.default");
    let animation = actor_animation::ActorAnimationView {
        planes: [[0.0, 0.0, 0.0, 1.0]; 6],
        camera: Vec3::Y.to_array(),
        player_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
        entity_radius: render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS,
    };
    let trace = |distance| {
        let limited = views::limit_entities(animation, distance);
        assert_eq!(limited.player_distance, animation.player_distance);
        let mut stream = mixed_world(&assets);
        stream.set_actor_animation_view(Some(limited));
        stream
            .submit(
                6,
                WorldEvent::Actor(ActorEvent::Move(protocol::ActorMoveEvent {
                    dimension: 0,
                    runtime_id: MOBS[1],
                    position: [Some(3.0), None, None],
                    position_origin: protocol::ActorPositionOrigin::Feet,
                    pitch: None,
                    yaw: None,
                    head_yaw: None,
                    on_ground: Some(true),
                    teleported: false,
                    force_local_move: false,
                    player_mode: None,
                    source_tick: None,
                    interpolation: protocol::ActorInterpolation {
                        ticks: 3,
                        ..Default::default()
                    },
                })),
            )
            .unwrap();
        let mut ticks = Vec::new();
        for _ in 0..4 {
            stream.advance_actor_interpolation_frame(1);
            let authority = stream.authority();
            let mut actors: Vec<_> = authority
                .pick_candidates()
                .map(|actor| {
                    (
                        actor.runtime_id,
                        authority.pick_motion(actor),
                        actor.bounding_box(),
                        format!("{:?}", authority.pick_hit_boxes(actor)),
                    )
                })
                .collect();
            actors.sort_unstable_by_key(|(id, ..)| *id);
            ticks.push(actors);
        }
        ticks
    };
    let full = trace(EntityDistance::FULL);
    assert_eq!(full[0].len(), PLAYERS.len() + MOBS.len());
    assert_ne!(full[0], full[1], "the far mob must be moving");
    assert_eq!(trace(EntityDistance::from_percent(50)), full);
}

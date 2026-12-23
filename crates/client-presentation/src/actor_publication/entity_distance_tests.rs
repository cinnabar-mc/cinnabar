//! The Entity Distance setting limits drawn mobs only, never players or simulation.
use super::*;
use crate::presentation::actors::within_entity_distance;
use render_api::EntityDistance;

const HALF_RADIUS: f32 = render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS / 2.0;
const NEAR: [f32; 3] = [0.0, 0.0, -(HALF_RADIUS - 6.0)];
const FAR: [f32; 3] = [0.0, 0.0, -(HALF_RADIUS + 6.0)];
const PLAYERS: [u64; 2] = [1, 2];
const MOBS: [u64; 2] = [11, 12];

/// An animation view that looks everywhere, leaving only the distance limits.
const ANIMATION_VIEW: actor_animation::ActorAnimationView = actor_animation::ActorAnimationView {
    planes: [[0.0, 0.0, 0.0, 1.0]; 6],
    camera: [0.0, 1.0, 0.0],
    player_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    entity_radius: render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS,
};

/// One player and one mob on each side of half the normal distance, all in view. The mobs spawn
/// with `animation` in place.
fn mixed_world(
    assets: &Arc<assets::RuntimeEntityAssets>,
    animation: Option<actor_animation::ActorAnimationView>,
) -> WorldStream {
    let mut stream = crowd_world(
        assets,
        PLAYERS.len() as u64,
        |id| skin(id, false),
        |id| if id == PLAYERS[0] { NEAR } else { FAR },
    );
    stream.set_actor_animation_view(animation);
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
    let stream = mixed_world(&assets, None);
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

/// At half distance, spawns the mixed world with the limited animation view already in place.
/// Returns whether the far mob's pose was evaluated, and the drawn actors.
fn first_seen_at_half_distance(outlines_actors: bool, coverage: Vec<u64>) -> (bool, Vec<u64>) {
    let mut settings = ui::UserSettings::default();
    settings.video.entity_distance = EntityDistance::from_percent(50);
    let mut camera = crate::camera::CameraSettingsAuthority::default();
    camera.replace(1, &settings).unwrap();
    camera.set_outlines_actors(outlines_actors);
    let distance = camera.actor_distance();
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = mixed_world(
        &assets,
        Some(views::limit_entities(ANIMATION_VIEW, distance)),
    );
    let evaluated = stream
        .authority()
        .actor_rig(MOBS[1])
        .unwrap()
        .pose_evaluated;
    let mut caches = Caches {
        coverage,
        entity_distance: distance,
        ..Default::default()
    };
    (evaluated, drawn(&stream, &artwork, &mut caches))
}

/// Packet scenes request bodies, which must animate as well as draw past the chosen distance.
#[test]
fn half_distance_keeps_mobs_requested_by_mod_coverage() {
    let (evaluated, drawn) = first_seen_at_half_distance(true, vec![MOBS[1]]);
    assert!(evaluated, "a covered mob must animate");
    assert_eq!(drawn, [PLAYERS, MOBS].concat());
}

/// Component masks name no actor in advance and find only drawn ones, so every mob must stay.
#[test]
fn half_distance_keeps_mobs_that_component_masks_may_select() {
    let (evaluated, drawn) = first_seen_at_half_distance(true, Vec::new());
    assert!(evaluated, "a maskable mob must animate");
    assert_eq!(drawn, [PLAYERS, MOBS].concat());
    let (evaluated, drawn) = first_seen_at_half_distance(false, Vec::new());
    assert!(!evaluated, "without outlines the setting stops animation");
    assert_eq!(drawn, [PLAYERS[0], PLAYERS[1], MOBS[0]]);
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
    let trace = |distance| {
        let limited = views::limit_entities(ANIMATION_VIEW, distance);
        assert_eq!(limited.player_distance, ANIMATION_VIEW.player_distance);
        let mut stream = mixed_world(&assets, None);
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

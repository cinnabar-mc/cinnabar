//! Crowd tick mode reuses remote players' layers between ticks exactly as the full path draws them.
use super::super::reuse_tests::Frames;
use super::*;
use bevy::prelude::{Transform, Vec3, With};
use std::collections::BTreeMap;

/// Where a drawn layer's texture comes from, independent of its frame-local index.
#[derive(Debug, PartialEq)]
enum Source {
    Skin(render_api::SkinRgba8),
    Artwork(render_model::ActorArtworkLocation),
}

/// Each remote player's published layers in draw order. Skin indices are replaced by the skin
/// they select, since reused players register theirs after the players sampled in full.
fn remote_layers(
    frames: &Frames,
) -> BTreeMap<u64, Vec<(render_model::ActorRigSubmission, Option<Source>)>> {
    let batch = &frames
        .world
        .resource::<super::super::super::PreparedActorPublication>()
        .0
        .as_ref()
        .expect("published frame")
        .batch;
    let mut players: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for drawn in batch
        .submissions
        .iter()
        .filter(|drawn| drawn.input.identity.runtime_id != 1)
    {
        let mut submission = drawn.clone();
        let source = match batch.artwork.get(&drawn.input.identity) {
            Some(location) => Some(Source::Artwork(*location)),
            None if drawn.route == render_model::ActorRigRoute::NoDraw => None,
            None => {
                submission.texture_layer = 0;
                batch
                    .skin_layers
                    .get(drawn.texture_layer as usize)
                    .cloned()
                    .map(Source::Skin)
            }
        };
        // Each fixture opens its own session.
        submission.input.identity.session_id = 0;
        players
            .entry(drawn.input.identity.runtime_id)
            .or_default()
            .push((submission, source));
    }
    players
}

fn replayed(frames: &Frames) -> usize {
    frames
        .world
        .resource::<super::super::super::ActorFrameState>()
        .retained
        .replayed()
}

/// Runs a retained and a full-path world in lockstep and returns how many players the retained
/// world reused, asserting every frame draws the same remote layers. `reskin_at` changes player
/// 2's skin before that frame, between ticks.
fn lockstep(animated_skin: bool, reskin_at: Option<usize>) -> usize {
    let mut worlds = [true, false].map(|reuse| {
        let ((mut stream, equipment, artwork, input), entities) =
            super::super::native_tests::fixture_with_rotation(animated_skin);
        let sequence = spawn_remotes(&mut stream);
        let mut frames = Frames::with_fixture(((stream, equipment, artwork, input), entities));
        frames
            .world
            .resource_mut::<super::super::super::ActorFrameState>()
            .use_crowd_tick_mode(reuse);
        let mut camera = frames
            .world
            .query_filtered::<&mut Transform, With<crate::camera::FlyCamera>>();
        *camera.single_mut(&mut frames.world).unwrap() =
            Transform::from_xyz(2.5, 65.5, -6.0).looking_at(Vec3::new(2.5, 65.0, 0.0), Vec3::Y);
        (frames, sequence)
    });
    let mut reused = 0;
    // Frame lengths straddle ticks unevenly; moves land both on tick frames and between them.
    for (frame, millis) in [7u64, 13, 9, 21, 5, 17, 11, 3, 29, 8, 12, 6, 19, 4, 15, 10]
        .into_iter()
        .cycle()
        .take(64)
        .enumerate()
    {
        for (frames, sequence) in &mut worlds {
            if frame % 5 == 2 {
                let step = (frame / 5) as f32;
                for id in [2u64, 3] {
                    frames
                        .stream
                        .submit(
                            *sequence,
                            protocol::WorldEvent::Actor(protocol::ActorEvent::Move(
                                protocol::ActorMoveEvent {
                                    dimension: 0,
                                    runtime_id: id,
                                    position: [
                                        Some(id as f32 + 0.1 * step),
                                        None,
                                        Some(0.05 * step),
                                    ],
                                    position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                                    pitch: Some(5.0 * step),
                                    yaw: Some(12.0 * step),
                                    head_yaw: Some(15.0 * step),
                                    on_ground: Some(true),
                                    teleported: false,
                                    force_local_move: false,
                                    player_mode: None,
                                    source_tick: None,
                                    interpolation: protocol::ActorInterpolation {
                                        ticks: 3,
                                        force_completion: false,
                                    },
                                },
                            )),
                        )
                        .unwrap();
                    *sequence += 1;
                }
            }
            if reskin_at == Some(frame) {
                let side = render_api::CLASSIC_SKIN_SIDE as u32;
                frames
                    .stream
                    .submit(
                        *sequence,
                        protocol::WorldEvent::Actor(protocol::ActorEvent::Skin {
                            uuid: [2; 16],
                            skin: protocol::PlayerSkin::Standard(render_api::StandardSkin {
                                width: side,
                                height: side,
                                rgba8: vec![96; (side * side * 4) as usize].into(),
                                cape: None,
                                geometry: None,
                            }),
                        }),
                    )
                    .unwrap();
                *sequence += 1;
                frames.stream.prepare_actor_appearance_fixture();
            }
            frames.frame(millis, None);
        }
        let [(retained, _), (full, _)] = &worlds;
        let drawn = remote_layers(full);
        assert_eq!(
            drawn.keys().copied().collect::<Vec<_>>(),
            [2, 3],
            "frame {frame}: both remote players draw"
        );
        assert_eq!(remote_layers(retained), drawn, "frame {frame}");
        assert_eq!(replayed(full), 0);
        reused += replayed(retained);
    }
    reused
}

/// Players drawn from their completed tick reuse their layers on most frames between ticks;
/// moves return them to the full path until the next tick.
#[test]
fn crowd_tick_mode_reuses_tick_drawn_remote_players_exactly_between_ticks() {
    let reused = lockstep(false, None);
    assert!(
        reused > 32,
        "most between-tick frames reuse both players, reused {reused}"
    );
}

/// A skin change between ticks draws exactly as the full path draws it.
#[test]
fn crowd_tick_mode_matches_the_full_path_across_a_skin_change_between_ticks() {
    assert!(lockstep(false, Some(14)) > 0);
}

/// Animated persona skins sample every frame, so their players always take the full path.
#[test]
fn crowd_tick_mode_never_reuses_frame_sampled_remote_players() {
    assert_eq!(lockstep(true, None), 0);
}

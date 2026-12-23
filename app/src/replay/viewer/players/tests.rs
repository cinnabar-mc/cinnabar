use super::*;
use crate::replay::{Sample, players::PlayerFrame};
use bevy::{
    prelude::{Projection, Time},
    time::Real,
};
use client_presentation::{actor_publication::HandRigBuilder, camera::FlyCamera};
use client_world::RecordedItem;

const RECORDER: u32 = 0;
const OTHER: u32 = 5;
const STEP_MS: u64 = 70;
const SAMPLES: u64 = 40;

fn look(item: Option<&str>) -> Arc<Look> {
    let mut look = Look::default();
    look.equipment[0] = item.map(|identifier| RecordedItem {
        identifier: identifier.into(),
        metadata: 0,
        enchanted: false,
        dye_rgb: None,
        trim: None,
        block_runtime_id: 0,
    });
    Arc::new(look)
}

/// The recorder stands in the way of a first-person camera that turns third person halfway. The
/// other player walks and turns past it, leaves for a while, and holds a sword from then on.
fn clip() -> Clip {
    let looks = [look(None), look(Some("minecraft:diamond_sword"))];
    let samples = (0..SAMPLES)
        .map(|index| {
            let along = index as f32;
            let motion = Motion {
                scale: 1.0,
                on_ground: true,
                ..Motion::default()
            };
            let mut players = vec![PlayerFrame {
                player: RECORDER,
                look: Arc::clone(&looks[0]),
                motion,
            }];
            if !(15..20).contains(&index) {
                players.push(PlayerFrame {
                    player: OTHER,
                    look: Arc::clone(&looks[usize::from(index >= 20)]),
                    motion: Motion {
                        position: [along * 0.3 - 6.0, 0.0, -6.0],
                        yaw: along * 25.0 % 360.0,
                        head_yaw: along * 25.0 % 360.0,
                        swing: (along * 0.15) % 1.0,
                        ..motion
                    },
                });
            }
            Sample {
                eyes: (index < SAMPLES / 2).then_some(RECORDER),
                players,
                ..crate::replay::tests::sample(index * STEP_MS, 0.0)
            }
        })
        .collect();
    Clip {
        carrier: [0; 32],
        sky_ticks: 0,
        weather: [0.0; 2],
        samples,
        sections: Default::default(),
    }
}

fn replay_players(clip: &Clip) -> ReplayPlayers {
    let default_skin =
        client_shell::player_skin::LocalPlayerSkin::generated_default("").standard_skin();
    ReplayPlayers::new(
        clip,
        Arc::new(RuntimeAssets::diagnostic()),
        crate::tests::player_animation::entities(),
        default_skin,
    )
    .unwrap()
}

fn body(number: u32) -> u64 {
    LOCAL_RUNTIME_ID + 1 + u64::from(number)
}

#[test]
fn every_seek_puts_the_players_where_the_clip_has_them() {
    let clip = clip();
    let mut players = replay_players(&clip);
    let end = clip.duration();
    let forwards = (0..60).map(|frame| Duration::from_millis(frame * 33));
    let jumps = [2_700, 40, 1_000, 999, 1_720, 0, 1_050, 1_460, 700]
        .into_iter()
        .map(Duration::from_millis);
    for at in forwards.chain(jumps).chain([end, Duration::ZERO, end]) {
        let partial = players.seek(&clip, at);
        for number in [RECORDER, OTHER] {
            let authority = players.stream.authority();
            let actor = authority.actor(body(number)).unwrap();
            let Some((_, expected)) = clip.player_at(number, at) else {
                continue;
            };
            assert_eq!(actor.render_scale(), 1.0, "player {number} at {at:?}");
            let position = actor.interpolated_position(partial).unwrap();
            let distance = bevy::prelude::Vec3::from(position).distance(expected.position.into());
            assert!(
                distance < 0.12,
                "player {number} is {distance} blocks away at {at:?}"
            );
            let [previous, current] = authority.actor_rig(body(number)).unwrap().item_animation;
            let swing = previous.interpolate(current, partial).attack_time;
            let off = (swing - expected.swing + 0.5).rem_euclid(1.0) - 0.5;
            assert!(off.abs() < 0.12, "swing is {swing} at {at:?}: {expected:?}");
        }
    }
}

#[test]
fn a_player_the_clip_lost_is_hidden_until_it_returns() {
    let clip = clip();
    let mut players = replay_players(&clip);
    let scale = |players: &mut ReplayPlayers, ms| {
        players.seek(&clip, Duration::from_millis(ms));
        let authority = players.stream.authority();
        authority.actor(body(OTHER)).unwrap().render_scale()
    };
    for (ms, shown) in [(500, 1.0), (1_250, 0.0), (1_500, 1.0), (1_200, 0.0)] {
        assert_eq!(scale(&mut players, ms), shown, "at {ms} ms");
    }
    let held = |players: &mut ReplayPlayers, ms| {
        players.seek(&clip, Duration::from_millis(ms));
        players
            .stream
            .authority()
            .actor_equipment_in_hand(body(OTHER), protocol::ActorHandedness::Right)
            .and_then(|held| held.item.identifier.clone())
    };
    assert_eq!(
        held(&mut players, 2_000).as_deref(),
        Some("minecraft:diamond_sword")
    );
    assert_eq!(held(&mut players, 300), None);
}

#[test]
fn a_clip_with_as_many_players_as_it_can_hold_opens_and_changes_every_skin() {
    let mut clip = clip();
    let skins = [40, 200].map(|shade: u8| {
        Arc::new(Look {
            skin: Some(Arc::new(StandardSkin {
                width: 512,
                height: 512,
                rgba8: vec![shade; 512 * 512 * 4].into(),
                cape: None,
                geometry: None,
            })),
            ..Look::default()
        })
    });
    for (index, sample) in clip.samples.iter_mut().enumerate() {
        let worn = &skins[usize::from(index >= 20)];
        sample.players = (0..crate::replay::players::MAX_PLAYERS as u32)
            .map(|player| PlayerFrame {
                player,
                look: Arc::clone(worn),
                motion: Motion {
                    scale: 1.0,
                    ..Motion::default()
                },
            })
            .collect();
    }
    let mut players = replay_players(&clip);
    for (ms, shade) in [(0, 40), (2_000, 200), (300, 40)] {
        test_time::eventually("every player's skin", || {
            players.seek(&clip, Duration::from_millis(ms));
            let shown = players.stream.authority().render_players();
            players.settled()
                && shown.len() == crate::replay::players::MAX_PLAYERS
                && shown
                    .iter()
                    .all(|(_, profile)| match &profile.unwrap().skin {
                        PlayerSkin::Standard(skin) => skin.rgba8[0] == shade,
                        _ => false,
                    })
        });
    }
}

#[test]
fn players_take_the_same_light_as_the_clips_terrain() {
    let players = replay_players(&clip());
    assert_eq!(
        players.stream.solved_light_at([3.5, 70.0, -8.0]),
        Some((
            meshing::FULL_BRIGHT_BLOCK_LIGHT,
            meshing::FULL_BRIGHT_SKY_LIGHT
        ))
    );
}

fn viewer() -> App {
    let clip = clip();
    let players = replay_players(&clip);
    let entities = Arc::clone(&players.entities);
    let mut app = App::new();
    install(&mut app, players);
    app.init_resource::<render_scene::ActorRenderFrame>()
        .init_resource::<render_scene::ActorRuntimeWitness>()
        .init_resource::<Time<Real>>()
        .insert_resource(
            render_scene::ActorRenderScene::with_runtime_entity_assets_and_equipment(
                &entities,
                &[],
            )
            .unwrap(),
        )
        .insert_resource(render_scene::ActorArtworkResource(Default::default()))
        .insert_resource(HandRigBuilder::from_runtime_assets(&entities).unwrap())
        .insert_resource(Playback {
            clip,
            ..super::super::tests::playback()
        });
    app.world_mut().spawn((
        ReplayCamera,
        FlyCamera::default(),
        Projection::default(),
        Transform::from_xyz(0.0, 1.6, 6.0),
    ));
    app
}

fn drawn(app: &mut App, camera: Camera, ms: u64) -> usize {
    let mut playback = app.world_mut().resource_mut::<Playback>();
    playback.camera = camera;
    playback.at = Duration::from_millis(ms);
    app.update();
    let frame = app.world().resource::<render_scene::ActorRenderFrame>();
    let bodies: BTreeSet<u64> = frame
        .rig
        .manifest
        .iter()
        .map(|entry| entry.identity.runtime_id)
        .collect();
    bodies.len()
}

#[test]
fn opened_clips_draw_the_other_players_and_the_recorder_outside_its_own_eyes() {
    let mut app = viewer();
    test_time::eventually("the players' appearances", || {
        drawn(&mut app, Camera::Free, 1_050);
        app.world().resource::<ReplayPlayers>().settled()
    });
    for (camera, ms, count) in [
        (Camera::Free, 700, 2),
        (Camera::Recorded, 700, 1),
        (Camera::Path, 700, 2),
        (Camera::Recorded, 700, 1),
        (Camera::Free, 1_250, 1),
        (Camera::Recorded, 1_250, 0),
        (Camera::Recorded, 2_000, 2),
        (Camera::Recorded, 500, 1),
    ] {
        assert_eq!(drawn(&mut app, camera, ms), count, "{camera:?} at {ms} ms");
    }
}

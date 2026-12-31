use super::*;
use bevy::math::Vec3;
use render_model::{ActorArtworkPages, EquipmentRaster};
use render_model::{MAX_RENDERED_PLAYERS, STANDARD_SKIN_BYTES};

fn presentation(runtime_id: u64, position: [f32; 3]) -> ActorRigPresentation {
    local_diagnostic_presentation(
        7,
        0,
        runtime_id,
        render_api::PoseGeneration::new(5),
        position,
        0.0,
        0.0,
    )
    .unwrap()
}

fn artwork() -> ActorArtworkLocation {
    ActorArtworkPages::default()
        .with_equipment_rasters(&[EquipmentRaster {
            width: 1,
            height: 1,
            rgba8: Arc::from([255; 4]),
        }])
        .1[0]
        .unwrap()
}

fn pack_actor(runtime_id: u64, position: [f32; 3]) -> ActorRigPresentation {
    let mut actor = presentation(runtime_id, position);
    actor.artwork = Some(artwork());
    actor.skin_rgba8 = None;
    actor.submission.route = ActorRigRoute::Compiled;
    actor
}

fn view(direction: Vec3) -> ActorCullView {
    let camera = Vec3::new(0.0, 65.0, 0.0);
    ActorCullView {
        camera_position: camera,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(camera, direction, Vec3::Y),
        max_distance: 100.0,
    }
}

#[test]
fn admitted_bodies_match_general_selection_and_retain_the_crowd_buffer() {
    let local = presentation(1, [0.0; 3]);
    let mut remotes = vec![pack_actor(3, [1.0; 3]), presentation(2, [2.0; 3])];
    let storage = remotes.as_ptr();
    let expected = select_actor_presentations(1, true, Some(local.clone()), remotes.clone());
    let actual = select_admitted_bodies(1, true, Some(local), &mut remotes);
    assert_eq!(actual.submissions, expected.submissions);
    assert_eq!(actual.skin_layers, expected.skin_layers);
    assert_eq!(actual.artwork, expected.artwork);
    assert!(remotes.is_empty());
    assert_eq!(remotes.as_ptr(), storage);
}

#[test]
fn camera_turn_admitting_map_actors_does_not_evict_a_visible_late_actor() {
    let entity_id = MAX_RENDERED_PLAYERS as u64 + 2;
    let remotes = || {
        (1..=MAX_RENDERED_PLAYERS as u64)
            .map(|id| pack_actor(id, [0.0, 64.0, -5.0]))
            .chain([presentation(entity_id - 1, [4.0, 64.0, -4.0])])
            .chain([pack_actor(entity_id, [4.0, 64.0, -4.0])])
    };
    let narrow = select_actor_presentations_for_view(
        0,
        false,
        None,
        remotes(),
        Some(view(Vec3::new(1.0, 0.0, -0.3))),
    );
    assert_eq!(narrow.submissions.len(), 2);
    let expanded = select_actor_presentations_for_view(
        0,
        false,
        None,
        remotes(),
        Some(view(Vec3::new(0.3, 0.0, -1.0))),
    );
    assert!(expanded.submissions.iter().any(|draw| {
        draw.input.identity.runtime_id == entity_id && draw.route != ActorRigRoute::NoDraw
    }));
    assert_eq!(expanded.submissions.len(), MAX_RENDERED_PLAYERS + 2);
    assert_eq!(expanded.skin_layers.len(), 1);
}

#[test]
fn shared_player_skins_do_not_consume_one_residency_slot_per_actor() {
    let count = MAX_RENDERED_PLAYERS + 1;
    let batch = select_actor_presentations(
        0,
        false,
        None,
        (1..=count).map(|id| presentation(id as u64, [0.0, 64.0, -5.0])),
    );
    assert_eq!(batch.submissions.len(), count);
    assert_eq!(batch.skin_layers.len(), 1);
}

#[test]
fn skins_past_the_texture_budget_draw_the_default_beside_admitted_ones() {
    let skin = |value: usize| -> SkinRgba8 {
        let mut texels = vec![255; STANDARD_SKIN_BYTES];
        texels[..size_of::<usize>()].copy_from_slice(&value.to_le_bytes());
        texels.into()
    };
    let base = (1..=MAX_RENDERED_PLAYERS + 1).map(|id| {
        let mut actor = presentation(id as u64, [0.0, 64.0, -5.0]);
        actor.skin_rgba8 = Some(skin(id));
        actor
    });
    let reused_id = MAX_RENDERED_PLAYERS as u64 + 2;
    let mut reused = presentation(reused_id, [0.0, 64.0, -5.0]);
    reused.skin_rgba8 = Some(skin(1));
    let pack_id = reused_id + 1;
    let batch = select_actor_presentations(
        0,
        false,
        None,
        base.chain([reused, pack_actor(pack_id, [0.0, 64.0, -5.0])]),
    );
    assert_eq!(batch.skin_layers.len(), MAX_RENDERED_PLAYERS);
    let draw = |id| {
        batch
            .submissions
            .iter()
            .find(|draw| draw.input.identity.runtime_id == id)
            .unwrap()
    };
    let worn = |id| &batch.skin_layers[draw(id).texture_layer as usize];
    // The default takes one texture, so the two farthest players share it.
    let own = MAX_RENDERED_PLAYERS as u64 - 1;
    for id in 1..=own {
        assert_eq!(worn(id), &skin(id as usize), "player {id}");
    }
    for id in own + 1..reused_id {
        assert_eq!(worn(id), &default_actor_skin_rgba8(), "player {id}");
        assert_ne!(draw(id).route, ActorRigRoute::NoDraw);
    }
    assert_eq!(worn(reused_id), &skin(1));
    assert_eq!(draw(pack_id).route, ActorRigRoute::Compiled);

    // One player fewer fits exactly, and everyone gets their own skin back.
    let fits = (1..=MAX_RENDERED_PLAYERS).map(|id| {
        let mut actor = presentation(id as u64, [0.0, 64.0, -5.0]);
        actor.skin_rgba8 = Some(skin(id));
        actor
    });
    let batch = select_actor_presentations(0, false, None, fits);
    assert_eq!(batch.skin_layers.len(), MAX_RENDERED_PLAYERS);
    assert!(!batch.skin_layers.contains(&default_actor_skin_rgba8()));
}

#[test]
fn nondrawing_actors_do_not_reserve_skin_residency() {
    let hidden = (1..=MAX_RENDERED_PLAYERS).map(|id| {
        let mut actor = presentation(id as u64, [0.0, 64.0, -5.0]);
        actor.submission.route = ActorRigRoute::NoDraw;
        actor.skin_rgba8 = Some(vec![id as u8; STANDARD_SKIN_BYTES].into());
        actor
    });
    let visible_id = MAX_RENDERED_PLAYERS as u64 + 1;
    let batch = select_actor_presentations(
        0,
        false,
        None,
        hidden.chain([presentation(visible_id, [0.0, 64.0, -5.0])]),
    );
    assert_eq!(batch.skin_layers.len(), 1);
    assert_ne!(
        batch.submissions.last().unwrap().route,
        ActorRigRoute::NoDraw
    );
}

#[test]
fn camera_overlap_preserves_the_visible_local_body_reservation() {
    let local_id = 99;
    let batch = select_actor_presentations_for_view(
        local_id,
        true,
        Some(presentation(local_id, [0.0, 64.0, 0.0])),
        [],
        Some(view(-Vec3::Z)),
    );
    assert_eq!(batch.submissions.len(), 1);
    assert_eq!(batch.submissions[0].input.identity.runtime_id, local_id);
    assert_ne!(batch.submissions[0].route, ActorRigRoute::NoDraw);
}

/// Only unique body skins consume bytes before cosmetic layers are added.
#[test]
fn skin_bytes_and_artwork_follow_admission_order() {
    let body = presentation(1, [0.0; 3]);
    let mut batch = select_actor_presentations(
        1,
        true,
        Some(body),
        [pack_actor(2, [0.0; 3]), presentation(3, [0.0; 3])],
    );
    assert_eq!(
        batch
            .submissions
            .iter()
            .enumerate()
            .map(|(i, draw)| batch.artwork.at(i, draw.input.identity))
            .collect::<Vec<_>>(),
        [None, Some(artwork()), None]
    );
    assert_eq!(batch.artwork.len(), 1);
    let before = batch
        .skin_layers
        .iter()
        .map(|skin| skin.len())
        .sum::<usize>();
    assert_eq!(batch.artwork.skin_bytes, before);
    let skin = batch.skin_layers[0].clone();
    let bytes = skin.len();
    batch.admit_skin(skin).unwrap();
    assert_eq!(batch.artwork.skin_bytes, before + bytes);
}

use std::sync::Arc;

use super::*;

fn submission(runtime_id: u64, layer: u8, write_color: bool) -> ActorRigSubmission {
    ActorRigSubmission {
        material: render_model::ActorMaterial {
            render_state: Some(render_api::render_state::RenderState {
                write_color,
                ..assets::entity::material::UNAUTHORED_RENDER_STATE
            }),
            ..Default::default()
        },
        culling_bounds: Default::default(),
        input: render_model::ActorRigRenderInput {
            identity: render_model::ActorRenderIdentity {
                session_id: 1,
                dimension: 0,
                runtime_id,
                spawn_revision: std::num::NonZeroU64::MIN,
                ingress_sequence: 1,
                source_tick: None,
                movement_revision: 0,
                pose_generation: render_api::PoseGeneration::new(1),
                layer,
            },
            rig: render_model::EntityRigId(1),
            previous_bones: Arc::from([]),
            current_bones: Arc::from([]),
            completed_tick: 1,
            reset_generation: 0,
        },
        world_from_actor: [[0.0; 4]; 3],
        position_remainder: [0.0; 3],
        texture_layer: 0,
        route: render_model::ActorRigRoute::Compiled,
        tint: 0,
        uv_anim: render_model::IDENTITY_UV_ANIM,
        light: 0,
        overlay_rgba8: 0,
    }
}

/// Unique ids are the runtime id plus 100; `links` pairs a rider's unique id with its vehicle's.
fn riders(submissions: &[ActorRigSubmission], links: &[(i64, i64)]) -> Vec<u64> {
    closing_mask_riders(
        submissions,
        |runtime_id| Some(runtime_id as i64 + 100),
        |rider| {
            links
                .iter()
                .find(|(linked, _)| *linked == rider)
                .map(|(_, vehicle)| *vehicle)
        },
    )
}

/// A boat's passengers, and an actor riding one of them, are listed; an actor beside the boat,
/// and the rider of a boat without a mask, are not.
#[test]
fn riders_of_an_actor_with_a_closing_mask_are_listed() {
    let submissions = [
        submission(1, render_model::ACTOR_LAYER_BODY, true),
        submission(1, ACTOR_LAYER_CLOSING_MASK, false),
        submission(2, render_model::ACTOR_LAYER_BODY, true),
        submission(2, 40, true),
        submission(3, render_model::ACTOR_LAYER_BODY, true),
        submission(4, render_model::ACTOR_LAYER_BODY, true),
        submission(5, render_model::ACTOR_LAYER_BODY, true),
        submission(6, render_model::ACTOR_LAYER_BODY, true),
    ];
    assert_eq!(
        riders(&submissions, &[(102, 101), (103, 102), (106, 105)]),
        vec![2, 3]
    );
}

/// The closing layer id alone does not make a mask: an actor whose last layer there draws colour
/// has no riders listed.
#[test]
fn a_colour_layer_at_the_closing_id_lists_no_riders() {
    let submissions = [
        submission(1, ACTOR_LAYER_CLOSING_MASK, true),
        submission(2, render_model::ACTOR_LAYER_BODY, true),
    ];
    assert!(riders(&submissions, &[(102, 101)]).is_empty());
}

/// A link cycle that never reaches a masked actor ends without listing it.
#[test]
fn a_link_cycle_ends() {
    let submissions = [
        submission(1, ACTOR_LAYER_CLOSING_MASK, false),
        submission(2, render_model::ACTOR_LAYER_BODY, true),
        submission(3, render_model::ACTOR_LAYER_BODY, true),
    ];
    assert!(riders(&submissions, &[(102, 103), (103, 102)]).is_empty());
}

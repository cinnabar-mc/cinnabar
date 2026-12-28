use super::*;

/// The layer ids an actor's draws take when its controller layers write colour as listed.
fn draw_layers(writes_color: &[bool]) -> Vec<u8> {
    draw_layers_hiding(writes_color, &[])
}

/// As [`draw_layers`], with the last layer hiding the bones listed.
fn draw_layers_hiding(writes_color: &[bool], hidden_on_last: &[u32]) -> Vec<u8> {
    let presentation = crate::presentation::actors::local_diagnostic_presentation(
        1,
        0,
        1,
        render_api::PoseGeneration::new(1),
        [0.0; 3],
        0.0,
        0.0,
    )
    .unwrap();
    let mut batch =
        crate::presentation::actors::select_actor_presentations(1, true, Some(presentation), []);
    let layers: Vec<_> = writes_color
        .iter()
        .enumerate()
        .map(|(index, &write_color)| RenderTextureLayer {
            render_state: Some(render_api::render_state::RenderState {
                write_color,
                ..assets::entity::material::UNAUTHORED_RENDER_STATE
            }),
            masks: None,
            material: assets::EntityRenderMaterial::Default,
            material_state: None,
            source: 0,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0; 4],
            overlay: [0.0; 4],
            suppress_overlay: false,
            hidden_bones: if index + 1 == writes_color.len() {
                Arc::from(hidden_on_last)
            } else {
                Arc::from([])
            },
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry: None,
            previous_pose: Arc::from([]),
            pose: Arc::from([]),
            ignore_lighting: false,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin: true,
            pack: false,
        })
        .collect();
    apply_render_layers_cached(
        &mut batch,
        |_| {
            Some(actor_animation::ActorRenderLayers {
                render: Cow::Borrowed(&layers),
                visibility: Default::default(),
                skin: Cow::Borrowed(&[]),
                held_item_scale: None,
                head_rotation: None,
            })
        },
        &ActorArtworkPages::default(),
        &mut LayerPoseCache::default(),
    );
    batch
        .submissions
        .iter()
        .map(|draw| draw.input.identity.layer)
        .collect()
}

/// A boat's water hole is its last layer. Its own layer id routes it after a passenger's extra
/// layers, so the hull's depth never cuts them away.
#[test]
fn a_closing_depth_only_layer_draws_after_every_other_actors_layers() {
    let boat = draw_layers(&[true, false]);
    let passenger = draw_layers(&[true, true, true, true]);
    assert_eq!(boat[0], render_model::ACTOR_LAYER_BODY);
    assert!(
        boat[1] > *passenger.iter().max().unwrap(),
        "{boat:?} {passenger:?}"
    );
}

/// A depth-only layer that its actor draws over keeps its authored place.
#[test]
fn a_depth_only_layer_below_another_keeps_its_place() {
    assert_eq!(
        draw_layers(&[true, false, true]),
        draw_layers(&[true, true, true])
    );
    assert_eq!(draw_layers(&[false]), [render_model::ACTOR_LAYER_BODY]);
}

/// A raft keeps its boat's material groups with the water hole's bone missing, so its last
/// depth-only layer hides every bone. It draws nothing and is no closing mask.
#[test]
fn a_depth_only_layer_hiding_every_bone_is_no_closing_mask() {
    let hidden: Vec<u32> = (0..256).collect();
    assert_eq!(
        draw_layers_hiding(&[true, false], &hidden),
        draw_layers(&[true, true])
    );
}

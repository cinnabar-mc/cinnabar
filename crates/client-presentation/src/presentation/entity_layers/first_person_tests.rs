use super::*;

fn pose(bones: usize) -> Arc<[BoneTransform]> {
    vec![
        BoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            axis_scale: [1.0; 3],
        };
        bones
    ]
    .into()
}

fn layer(runtime_skin: bool, source: u32, geometry: Option<u32>) -> RenderTextureLayer {
    let pose = geometry.map_or_else(|| Arc::from([]), |_| pose(2));
    RenderTextureLayer {
        material: assets::EntityRenderMaterial::Default,
        material_state: None,
        render_state: None,
        masks: None,
        source,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0; 4],
        overlay: [0.0; 4],
        hidden_bones: Arc::from([]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry,
        previous_pose: Arc::clone(&pose),
        pose,
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin,
        pack: true,
    }
}

fn body() -> ActorRigSubmission {
    crate::presentation::actors::local_diagnostic_presentation(
        1,
        0,
        1,
        render_api::PoseGeneration::new(1),
        [0.0; 3],
        0.0,
        0.0,
    )
    .unwrap()
    .submission
}

fn artwork() -> ActorArtworkPages {
    ActorArtworkPages::default().with_pack_artwork(
        &[assets::ActorTexture {
            source: 23,
            width: 2,
            height: 2,
            pixel_sha256: [1; 32],
            rgba8: vec![255; 16].into(),
        }],
        &[],
        &Default::default(),
    )
}

/// A pack's gun is drawn beside the arms its first-person controller keeps.
#[test]
fn a_pack_gun_is_drawn_with_the_arms_its_controller_shows() {
    let body = body();
    let artwork = artwork();
    let mut arms = layer(true, 0, None);
    arms.hidden_bones = Arc::from([0, 1, 2]);
    let drawn = first_person_layers(
        &body,
        &[arms, layer(false, 23, Some(7))],
        &artwork,
        &mut LayerPoseCache::default(),
    )
    .unwrap();
    let shown = |index: usize| {
        drawn.body.as_ref().unwrap().input.current_bones[index].translation_scale[3] != 0.0
    };
    assert_eq!([0, 1, 2, 3].map(shown), [false, false, false, true]);
    let [(gun, location)] = drawn.models.as_slice() else {
        panic!("one gun: {:?}", drawn.models);
    };
    assert_eq!(
        gun.input.rig,
        layer_geometry_rig_id(render_model::pack_rig_id(0), 7)
    );
    assert_eq!(Some(*location), artwork.source_location(true, 23));
}

/// A controller hiding every bone, as a scope's view does, leaves no arm, and neither does one drawing
/// only another model; a player no controller draws keeps the built-in arms.
#[test]
fn a_pack_controller_decides_whether_an_arm_shows() {
    let body = body();
    let artwork = artwork();
    let mut hidden = layer(true, 0, None);
    hidden.hidden_bones = (0..body.input.current_bones.len() as u32).collect();
    let cache = &mut LayerPoseCache::default();
    let drawn = first_person_layers(&body, &[hidden], &artwork, cache).unwrap();
    assert!(drawn.body.is_none());
    let gun = [layer(false, 23, Some(7))];
    let drawn = first_person_layers(&body, &gun, &artwork, cache).unwrap();
    assert!(drawn.body.is_none());
    assert_eq!(drawn.models.len(), 1);
    assert!(first_person_layers(&body, &[], &artwork, cache).is_none());
}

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
        suppress_overlay: false,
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
    let shown =
        |index: usize| drawn.skins[0].input.current_bones[index].translation_scale[3] != 0.0;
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
    assert!(drawn.skins.is_empty());
    let gun = [layer(false, 23, Some(7))];
    let drawn = first_person_layers(&body, &gun, &artwork, cache).unwrap();
    assert!(drawn.skins.is_empty());
    assert_eq!(drawn.models.len(), 1);
    assert!(first_person_layers(&body, &[], &artwork, cache).is_none());
}

/// A controller drawing the player's skin with only `bone` showing.
fn skin_showing(body: &ActorRigSubmission, bone: u32) -> RenderTextureLayer {
    let mut skin = layer(true, 0, None);
    skin.hidden_bones = (0..body.input.current_bones.len() as u32)
        .filter(|&index| index != bone)
        .collect();
    skin
}

/// The bones a submission shows.
fn shown(submission: &ActorRigSubmission) -> Vec<usize> {
    let bones = submission.input.current_bones.iter().enumerate();
    bones
        .filter(|(_, bone)| bone.translation_scale[3] != 0.0)
        .map(|(index, _)| index)
        .collect()
}

/// A pack may give each arm a controller of its own; both draw, each with its own colour.
#[test]
fn every_controller_showing_the_skin_draws_it() {
    let body = body();
    let mut left = skin_showing(&body, 3);
    left.color = [1.0, 0.0, 0.0, 1.0];
    let drawn = first_person_layers(
        &body,
        &[skin_showing(&body, 2), left],
        &artwork(),
        &mut LayerPoseCache::default(),
    )
    .unwrap();
    let [right, left] = drawn.skins.as_slice() else {
        panic!("two arms: {:?}", drawn.skins);
    };
    assert_eq!([shown(right), shown(left)], [[2], [3]]);
    assert_ne!(right.tint, left.tint);
    assert_ne!(
        right.input.identity.layer, left.input.identity.layer,
        "layers sharing an identity would replace each other"
    );
    assert!(drawn.models.is_empty());
}

/// An arm posed for the camera keeps the bones some controller shows, and none when none does.
#[test]
fn a_camera_posed_arm_shows_only_what_the_controllers_show() {
    let body = body();
    let artwork = artwork();
    let cache = &mut LayerPoseCache::default();
    let mut arm = body.clone();
    let others: Vec<_> = (0..body.input.current_bones.len() as u32)
        .filter(|&bone| bone != 3)
        .collect();
    arm.input.current_bones = hide_bones(&arm.input.current_bones, &others);
    arm.input.previous_bones = Arc::clone(&arm.input.current_bones);
    let mut mask = |layers: &[RenderTextureLayer]| {
        first_person_layers(&body, layers, &artwork, cache)
            .unwrap()
            .mask(arm.clone())
    };
    let both = [skin_showing(&body, 2), skin_showing(&body, 3)];
    let kept = mask(&both).expect("the second controller shows the arm");
    assert_eq!(kept, arm);
    assert!(Arc::ptr_eq(
        &kept.input.previous_bones,
        &kept.input.current_bones
    ));
    assert!(mask(&both[..1]).is_none(), "only another bone shows");
    assert!(
        mask(&[layer(false, 23, Some(7))]).is_none(),
        "only a gun shows"
    );
    assert_eq!(
        mask(&[layer(true, 0, Some(7))]),
        Some(arm.clone()),
        "the skin on the pack's own model names other bones"
    );
}

/// Two non-depth-writing layers on one geometry, each with a distinct visible bone.
fn blended_models() -> [RenderTextureLayer; 2] {
    use render_api::render_state::{
        BlendComponent, BlendFactor, BlendOperation, BlendState, CompareFunction, DepthState,
        RenderState,
    };

    let blended = |source, destination, hidden| {
        let color = BlendComponent {
            source,
            destination,
            operation: BlendOperation::Add,
        };
        let mut model = layer(false, 23, Some(7));
        model.hidden_bones = Arc::from([hidden]);
        model.render_state = Some(RenderState {
            depth: DepthState {
                compare: Some(CompareFunction::Less),
                write: false,
                ..Default::default()
            },
            blend: Some(BlendState {
                color,
                alpha: color,
            }),
            ..Default::default()
        });
        model
    };
    [
        blended(BlendFactor::DestinationColor, BlendFactor::SourceColor, 1),
        blended(BlendFactor::SourceAlpha, BlendFactor::One, 0),
    ]
}

/// Which bones the hand draws in order after resolving the player's controllers.
fn model_order(layers: &[RenderTextureLayer]) -> Vec<Vec<usize>> {
    let drawn =
        first_person_layers(&body(), layers, &artwork(), &mut LayerPoseCache::default()).unwrap();
    drawn.models.iter().map(|(model, _)| shown(model)).collect()
}

/// A color filter must also tint the light contributed by a second controller on the same rig.
#[test]
fn first_person_additive_light_draws_before_a_color_filter() {
    let [filter, light] = blended_models();
    assert_eq!(
        model_order(&[filter.clone(), light.clone()]),
        [vec![1], vec![0]]
    );
    assert_eq!(model_order(&[light, filter]), [vec![1], vec![0]]);
}

/// Another model, a depth writer or an intervening alpha layer keeps its place.
#[test]
fn first_person_filters_do_not_reorder_unrelated_draws() {
    let [filter, light] = blended_models();
    let mut other = light.clone();
    other.geometry = Some(8);
    assert_eq!(model_order(&[filter.clone(), other]), [vec![0], vec![1]]);
    let mut writer = light.clone();
    writer.render_state.as_mut().unwrap().depth.write = true;
    assert_eq!(model_order(&[filter.clone(), writer]), [vec![0], vec![1]]);
    let mut alpha = layer(false, 23, Some(7));
    alpha.render_state = light.render_state;
    alpha.render_state.as_mut().unwrap().blend = Some(render_api::render_state::BlendState::ALPHA);
    assert_eq!(
        model_order(&[filter, alpha, light]),
        [vec![0], vec![0, 1], vec![1]]
    );
}

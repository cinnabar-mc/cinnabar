use super::*;

#[test]
fn spectator_controller_styles_runtime_skin_and_hides_body_bones() {
    let presentation = super::super::actors::local_diagnostic_presentation(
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
        super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
    let original_rig = batch.submissions[0].input.rig;
    let original_skin = batch.skin_layers[0].clone();
    let layer = RenderTextureLayer {
        masks: None,
        render_state: Some(render_api::render_state::RenderState {
            blend: Some(render_api::render_state::BlendState::ALPHA),
            ..Default::default()
        }),
        material: assets::EntityRenderMaterial::Default,
        material_state: Some(assets::EntityRenderMaterialState::default()),
        source: 0,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0, 1.0, 1.0, 0.3],
        overlay: [0.0; 4],
        suppress_overlay: false,
        hidden_bones: Arc::from([1, 2, 3, 4, 5]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry: None,
        previous_pose: Arc::from([]),
        pose: Arc::from([]),
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin: true,
        pack: false,
    };
    let layers = [layer];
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
    let body = &batch.submissions[0];
    assert_eq!(body.input.rig, original_rig);
    assert_eq!(batch.skin_layers[0], original_skin);
    assert_eq!(body.texture_layer, 0);
    assert!(batch.artwork.is_empty());
    assert_eq!(body.tint, pack_layer_tint(layers[0].color));
    assert!(body.material.raster().blend.is_some());
    assert_eq!(body.input.current_bones[0].translation_scale[3], 1.0);
    assert!(
        body.input.current_bones[1..]
            .iter()
            .all(|bone| bone.translation_scale[3] == 0.0)
    );
}

/// A player's body draws its own skin; a further controller layer naming a built catalog
/// texture, such as a pack's tracer, samples that texture instead.
#[test]
fn runtime_skin_bodies_draw_other_controller_textures_from_the_catalog() {
    let presentation = super::super::actors::local_diagnostic_presentation(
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
        super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
    let layer = |runtime_skin: bool, source: u32| RenderTextureLayer {
        render_state: None,
        masks: None,
        material: assets::EntityRenderMaterial::Default,
        material_state: None,
        source,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0; 4],
        overlay: [0.0; 4],
        suppress_overlay: false,
        hidden_bones: Arc::from([]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry: None,
        previous_pose: Arc::from([]),
        pose: Arc::from([]),
        ignore_lighting: true,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin,
        pack: true,
    };
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &[assets::ActorTexture {
            source: 23,
            width: 2,
            height: 2,
            pixel_sha256: [1; 32],
            rgba8: vec![255; 16].into(),
        }],
        &[],
        &Default::default(),
    );
    let fresh = batch.submissions.clone();
    let layers = [layer(true, 0), layer(false, 23)];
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
        &artwork,
        &mut LayerPoseCache::default(),
    );
    assert_eq!(batch.submissions.len(), 2);
    let [skin, tracer] = [&batch.submissions[0], &batch.submissions[1]];
    assert!(!batch.artwork.contains_key(&skin.input.identity));
    assert_eq!(
        batch.artwork.get(&tracer.input.identity).copied(),
        artwork.source_location(true, 23)
    );
    // The body itself keeps the runtime skin, so player passes such as capes admit it.
    batch.submissions = fresh;
    batch.artwork.clear();
    let catalog_first = [layer(false, 23)];
    apply_render_layers_cached(
        &mut batch,
        |_| {
            Some(actor_animation::ActorRenderLayers {
                render: Cow::Borrowed(&catalog_first),
                visibility: Default::default(),
                skin: Cow::Borrowed(&[]),
                held_item_scale: None,
                head_rotation: None,
            })
        },
        &artwork,
        &mut LayerPoseCache::default(),
    );
    assert!(batch.artwork.is_empty());
}

#[test]
fn runtime_skin_overlay_uses_the_first_admitted_layer_and_keeps_later_layers_independent() {
    let layer = RenderTextureLayer {
        render_state: None,
        masks: None,
        material: assets::EntityRenderMaterial::Default,
        material_state: None,
        source: 0,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0; 4],
        overlay: [1.0, 0.0, 0.0, 0.5],
        suppress_overlay: false,
        hidden_bones: Arc::from([0]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry: None,
        previous_pose: Arc::from([]),
        pose: Arc::from([]),
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin: true,
        pack: false,
    };
    for dissolve in [false, true] {
        let presentation = super::super::actors::local_diagnostic_presentation(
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
            super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
        let mut rejected = layer.clone();
        rejected.geometry = Some(0);
        rejected.overlay = [0.0, 1.0, 0.0, 0.5];
        let mut primary = layer.clone();
        rejected.ignore_lighting = !dissolve;
        primary.ignore_lighting = dissolve;
        if dissolve {
            primary.material = assets::EntityRenderMaterial::DissolveColor;
        }
        let mut extra = layer.clone();
        extra.overlay = [0.0, 0.0, 1.0, 0.5];
        let layers = [rejected, primary, extra];
        let artwork = ActorArtworkPages::default();
        let mut cache = LayerPoseCache::default();
        let baseline_light = render_model::pack_actor_light(2, 3);
        batch.submissions[0].light = baseline_light;
        let body = &batch.submissions[0];
        let original_bones = Arc::clone(&body.input.current_bones);
        let expected = if dissolve {
            0
        } else {
            pack_overlay_rgba8(layer.overlay)
        };
        let style = controller_style(body, &layers, &artwork, true);
        assert_eq!(style.overlay_rgba8, expected);
        assert_eq!(
            style.light,
            if dissolve {
                pack_actor_light_without_lightmap()
            } else {
                body.light
            }
        );
        assert_eq!(body.input.current_bones, original_bones);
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
            &artwork,
            &mut cache,
        );
        assert_eq!(batch.submissions[0].overlay_rgba8, expected);
        assert_eq!(batch.submissions[0].light, style.light);
        assert_eq!(batch.submissions[1].light, baseline_light);
        assert_eq!(
            batch.submissions[0].input.current_bones[0].translation_scale[3],
            0.0
        );
        assert_eq!(
            batch.submissions[1].overlay_rgba8,
            pack_overlay_rgba8(layers[2].overlay)
        );
    }
}

/// A pack's cosmetic controller listed ahead of the body draws its own model with its own
/// texture, while the player's body keeps the runtime skin.
#[test]
fn runtime_skin_bodies_draw_other_controller_models_beside_the_body() {
    let presentation = super::super::actors::local_diagnostic_presentation(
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
        super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
    let original_rig = batch.submissions[0].input.rig;
    let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [0.0, 0.0, 0.0, 1.0],
        axis_scale: [1.0; 3],
    }]);
    let layer = |runtime_skin: bool, source: u32, geometry: Option<u32>| RenderTextureLayer {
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
        previous_pose: if geometry.is_some() {
            Arc::clone(&pose)
        } else {
            Arc::from([])
        },
        pose: if geometry.is_some() {
            Arc::clone(&pose)
        } else {
            Arc::from([])
        },
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin,
        pack: true,
    };
    let texture = |source| assets::ActorTexture {
        source,
        width: 2,
        height: 2,
        pixel_sha256: [source as u8; 32],
        rgba8: vec![255; 16].into(),
    };
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &[texture(23), texture(24)],
        &[],
        &Default::default(),
    );
    // The cosmetic samples a second catalog texture, as a two-texture material does.
    let mut hat = layer(false, 23, Some(7));
    hat.multitexture = Some([24, 24]);
    let layers = [hat, layer(true, 0, None)];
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
        &artwork,
        &mut LayerPoseCache::default(),
    );
    assert_eq!(batch.submissions.len(), 2, "the hat model is drawn");
    let [body, hat] = [&batch.submissions[0], &batch.submissions[1]];
    assert_eq!(body.input.rig, original_rig);
    assert!(!batch.artwork.contains_key(&body.input.identity));
    assert_eq!(
        hat.input.rig,
        layer_geometry_rig_id(render_model::pack_rig_id(0), 7)
    );
    let location = batch.artwork.get(&hat.input.identity).copied().unwrap();
    assert_eq!(
        location,
        artwork
            .source_multitexture_location(true, [23, 24, 24])
            .unwrap()
    );
    assert!(
        location.multitexture.is_some(),
        "the second sampler is kept"
    );
}

/// A player whose passing controllers all draw other models keeps its skin body, with the
/// skeleton and pose the passes attaching to it read, and draws those models beside it.
#[test]
fn runtime_skin_bodies_stay_when_only_other_controller_models_pass() {
    let presentation = super::super::actors::local_diagnostic_presentation(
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
        super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
    let original = batch.submissions[0].clone();
    let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [0.0, 0.0, 0.0, 1.0],
        axis_scale: [1.0; 3],
    }]);
    let morph = RenderTextureLayer {
        material: assets::EntityRenderMaterial::Default,
        material_state: None,
        render_state: None,
        masks: None,
        source: 23,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0; 4],
        overlay: [0.0; 4],
        suppress_overlay: false,
        hidden_bones: Arc::from([]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry: Some(7),
        previous_pose: Arc::clone(&pose),
        pose,
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin: false,
        pack: true,
    };
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &[assets::ActorTexture {
            source: 23,
            width: 2,
            height: 2,
            pixel_sha256: [1; 32],
            rgba8: vec![255; 16].into(),
        }],
        &[],
        &Default::default(),
    );
    let layers = [morph];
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
        &artwork,
        &mut LayerPoseCache::default(),
    );
    assert_eq!(batch.submissions.len(), 2);
    let [body, model] = [&batch.submissions[0], &batch.submissions[1]];
    assert_eq!(body.route, original.route);
    assert_eq!(body.input.rig, original.input.rig);
    assert!(Arc::ptr_eq(
        &body.input.current_bones,
        &original.input.current_bones
    ));
    assert!(!batch.artwork.contains_key(&body.input.identity));
    assert_eq!(model.route, original.route);
    assert_eq!(
        model.input.rig,
        layer_geometry_rig_id(render_model::pack_rig_id(0), 7)
    );
    assert_eq!(model.input.identity.layer, ACTOR_LAYER_TEXTURE_BASE);
}

#[test]
fn white_is_untinted_and_other_colours_enable_the_tint_word() {
    assert_eq!(pack_layer_tint([1.0, 1.0, 1.0, 1.0]), 0);
    assert_eq!(pack_layer_tint([1.0, 0.0, 0.0, 1.0]), 0xff00_00ff);
    assert_eq!(pack_layer_tint([0.0, 0.0, 1.0, 1.0]), 0xffff_0000);
    assert_eq!(pack_layer_tint([1.0, 1.0, 1.0, 0.5]), 0x80ff_ffff);
    assert_eq!(pack_layer_tint([1.0, 0.0, 0.0, 0.5]), 0x8000_00ff);
}

/// A fresh model pose uses one shared allocation and a repeated pose uses none.
#[test]
fn converting_a_controller_pose_allocates_only_the_result() {
    let mut cache = LayerPoseCache::default();
    cache.converted.reserve(2);
    let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform::default(); 8]);
    let (converted, allocations) = test_alloc::count(|| cache.convert(&pose).unwrap());
    assert_eq!(allocations, 1);
    let (same, allocations) = test_alloc::count(|| cache.convert(&pose).unwrap());
    assert_eq!(allocations, 0);
    assert!(Arc::ptr_eq(&converted, &same));
}

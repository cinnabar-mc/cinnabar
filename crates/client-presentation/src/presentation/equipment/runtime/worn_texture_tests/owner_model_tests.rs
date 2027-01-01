//! Worn pack bones and the owner's controller models.
use super::*;
use actor_animation::{ActorAnimationVariables, BoneTransform, RenderTextureLayer};

/// An owner controller layer drawing the model at `geometry` with its only bone `height` up.
pub(super) fn model_layer(geometry: u32, height: f32) -> RenderTextureLayer {
    let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform {
        rotation: [0.0, 0.0, 0.0, 1.0],
        translation_scale: [0.0, height, 0.0, 1.0],
        axis_scale: [1.0; 3],
    }]);
    RenderTextureLayer {
        material: Default::default(),
        material_state: None,
        render_state: None,
        masks: None,
        source: 0,
        trimmed: false,
        texture_slot: 0,
        multitexture: None,
        color: [1.0; 4],
        overlay: [0.0; 4],
        suppress_overlay: false,
        hidden_bones: Arc::from([]),
        uv_anim: render_model::IDENTITY_UV_ANIM,
        geometry: Some(geometry),
        previous_pose: Arc::clone(&pose),
        pose,
        ignore_lighting: false,
        light_color_multiplier: 1.0,
        sampled_scale: None,
        runtime_skin: false,
        pack: true,
    }
}

/// `shell > head > visor`: the nested head and its child stay together on the owner bone the head
/// takes, whether the owner's body or a controller model ahead of it has that bone.
#[test]
fn a_nested_helmet_bone_stays_with_its_child_when_an_owner_model_moves() {
    let mut files = coat_pack("v.coat=0;");
    let mut geometry: serde_json::Value = serde_json::from_slice(&files[1].1).unwrap();
    let bones = geometry["minecraft:geometry"][0]["bones"]
        .as_array_mut()
        .unwrap();
    bones[0]["parent"] = "shell".into();
    let mut visor = bones[0].clone();
    visor["name"] = "visor".into();
    visor["parent"] = "head".into();
    bones.insert(0, serde_json::json!({"name":"shell","pivot":[0,0,0]}));
    bones.push(visor);
    files[1].1 = serde_json::to_vec(&geometry).unwrap();
    let (mut runtime, _) = pack_runtime(files);
    let body = player_body(&mut runtime);
    let (models, _) = pack_catalog(coat_pack("v.coat=0;"));
    let model = render_model::find_geometry_index(&models, "geometry.test.coat_helmet").unwrap();
    let owner = owner();
    let names = ["body", "head"].map(Box::<str>::from);
    let mut poses = |render: &[RenderTextureLayer]| {
        let rig = actor_animation::ActorRigSnapshot {
            render,
            animation_variables: ActorAnimationVariables::of_catalog(&models),
            ..owner_rig(&owner, &names, 1)
        };
        let drawn = runtime.layers_for(
            &body,
            &helmet(),
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha: 1.0,
                delta_seconds: 0.05,
            }),
        );
        assert_eq!(drawn.len(), 1);
        let bones = &drawn[0].submission.input.current_bones;
        [bones[1], bones[2]].map(|bone| {
            assert!(bone.translation_scale[3] * bone.axis_scale[1] > 0.0);
            bone.translation_scale[1]
        })
    };
    let still = poses(&[]);
    assert_eq!(still, [body.input.current_bones[2].translation_scale[1]; 2]);
    for height in [8.0, 24.0] {
        let [head, visor] = poses(&[model_layer(model, height)]);
        assert_eq!(head, visor, "model at {height}");
        assert_ne!(head, still[0], "both follow the model at {height}");
    }
}

/// `head > visor` with `head` a root: a binding moves both to the body bone it names, and without
/// one that the body has, both stay on the body's head.
#[test]
fn a_root_helmet_bone_takes_the_place_its_binding_names_with_its_child() {
    let worn = |binding: Option<&str>| {
        let mut files = coat_pack("v.coat=0;");
        let mut geometry: serde_json::Value = serde_json::from_slice(&files[1].1).unwrap();
        let bones = geometry["minecraft:geometry"][0]["bones"]
            .as_array_mut()
            .unwrap();
        let mut visor = bones[0].clone();
        visor["name"] = "visor".into();
        visor["parent"] = "head".into();
        bones.push(visor);
        if let Some(binding) = binding {
            bones[0]["binding"] = binding.into();
        }
        files[1].1 = serde_json::to_vec(&geometry).unwrap();
        let (mut runtime, _) = pack_runtime(files);
        let mut body = player_body(&mut runtime);
        let mut pose = body.input.current_bones.to_vec();
        for (index, bone) in pose.iter_mut().enumerate() {
            bone.translation_scale[0] = index as f32;
        }
        body.input.current_bones = pose.into();
        body.input.previous_bones = Arc::clone(&body.input.current_bones);
        let owner = owner();
        let names = ["body", "head"].map(Box::<str>::from);
        let rig = owner_rig(&owner, &names, 1);
        let drawn = runtime.layers_for(
            &body,
            &helmet(),
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha: 1.0,
                delta_seconds: 0.05,
            }),
        );
        assert_eq!(drawn.len(), 1);
        let bones = &drawn[0].submission.input.current_bones;
        [bones[0], bones[1]].map(|bone| {
            assert!(bone.translation_scale[3] * bone.axis_scale[1] > 0.0);
            bone.translation_scale[0]
        })
    };
    assert_eq!(worn(Some("'body'")), [1.0; 2]);
    for on_head in [
        None,
        Some("q.item_slot_to_bone_name(c.item_slot)"),
        Some("'tail'"),
    ] {
        assert_eq!(worn(on_head), [2.0; 2], "{on_head:?}");
    }
}

/// `shell > head > visor`: a binding to the head's own body bone keeps the head's authored place,
/// and the visor continues from it.
#[test]
fn a_nested_helmet_bone_bound_to_its_own_body_bone_stays_with_its_child() {
    let worn = |binding: Option<&str>| {
        let mut files = coat_pack("v.coat=0;");
        let mut geometry: serde_json::Value = serde_json::from_slice(&files[1].1).unwrap();
        let bones = geometry["minecraft:geometry"][0]["bones"]
            .as_array_mut()
            .unwrap();
        bones[0]["parent"] = "shell".into();
        let mut visor = bones[0].clone();
        visor["name"] = "visor".into();
        visor["parent"] = "head".into();
        bones.insert(0, serde_json::json!({"name":"shell","pivot":[0,0,0]}));
        bones.push(visor);
        if let Some(binding) = binding {
            bones[1]["binding"] = binding.into();
        }
        files[1].1 = serde_json::to_vec(&geometry).unwrap();
        let (mut runtime, _) = pack_runtime(files);
        let body = player_body(&mut runtime);
        let owner = owner();
        let names = ["body", "head"].map(Box::<str>::from);
        let rig = owner_rig(&owner, &names, 1);
        let drawn = runtime.layers_for(
            &body,
            &helmet(),
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha: 1.0,
                delta_seconds: 0.05,
            }),
        );
        assert_eq!(drawn.len(), 1);
        let bones = &drawn[0].submission.input.current_bones;
        [bones[1], bones[2]].map(|bone| {
            assert!(bone.translation_scale[3] * bone.axis_scale[1] > 0.0);
            bone.translation_scale[1]
        })
    };
    let [copied, continued] = worn(None);
    assert_eq!(copied, continued);
    for binding in ["'head'", "q.item_slot_to_bone_name(c.item_slot)"] {
        let [head, visor] = worn(Some(binding));
        assert_eq!(head, visor, "{binding}");
        assert_ne!(head, copied, "{binding} keeps the authored place");
    }
}

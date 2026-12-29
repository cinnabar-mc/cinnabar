use super::*;

#[test]
fn inherited_skeleton_metadata_preserves_defaults_without_copying_cubes() {
    let model = assets::parse_skin_geometry(
        r#"{"geometry":{"default":"geometry.fixture"}}"#,
        r#"{"format_version":"1.12.0","minecraft:geometry":[{
            "description":{"identifier":"geometry.fixture"},
            "bones":[{"name":"head","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]}]
        }]}"#,
    )
    .unwrap()
    .unwrap();
    let mut base = bone_metadata(&model.bones[0]);
    assert!(base.cubes.is_empty());
    assert!(base.texture_meshes.is_empty());
    let mut child = model.bones[0].clone();
    child.pivot = Some([1.0, 2.0, 3.0].map(|v| assets::EntityGeometryScalar::new(v).unwrap()));
    child.rotation = Some([4.0, 5.0, 6.0].map(|v| assets::EntityGeometryScalar::new(v).unwrap()));
    child.binding = Some("query.fixture".into());
    overlay_bone(&mut base, &child);
    assert_eq!(base.pivot, child.pivot);
    assert_eq!(base.rotation, child.rotation);
    assert_eq!(base.binding, child.binding);
    assert!(base.cubes.is_empty());
    child.reset = Some(true);
    overlay_bone(&mut base, &child);
    assert!(base.cubes.is_empty());
    child.cubes = Box::default();
    overlay_bone(&mut base, &child);
    assert!(base.cubes.is_empty());
    let (bones, names) = skeleton(&[base]).unwrap();
    assert_eq!(names[0].as_ref(), "head");
    assert_eq!(bones[0].pivot, [-1.0, 2.0, 3.0]);
    assert_eq!(bones[0].rotation, [4.0, 5.0, 6.0]);
    assert!(bones[0].has_binding_expression);
}

/// An alternate model overrides its parent's bone and repeats a name in different case.
fn inherited_layer_catalog(tail: &str) -> Arc<RuntimeEntityAssets> {
    let mut compiled = crate::render_frame::tests::add_layer_geometry(
        crate::test_support::counting_random_compiled("minecraft:test"),
    );
    let parent = compiled.geometries[0].clone();
    let child = &mut compiled.geometries[1];
    let bone = |name: &str| assets::EntityGeometryBone {
        name: name.into(),
        ..parent.bones[0].clone()
    };
    child.inherits = Some(assets::EntityGeometryInheritance {
        identifier: parent.identifier.clone(),
        resolution: assets::EntityDependencyResolution::Catalog,
    });
    child.bones = vec![bone("wing"), bone("RightItem"), bone(tail), bone("WING")].into();
    Arc::new(RuntimeEntityAssets::from_compiled(compiled.with_unresolved_admissions()).unwrap())
}

#[test]
fn merged_bone_indices_follow_the_inherited_skeleton_order() {
    let assets = inherited_layer_catalog("tail");
    let (_, names) = resolve_bones(&assets, 1).unwrap();
    assert_eq!(names.len(), 3);
    for (index, name) in names.iter().enumerate() {
        assert_eq!(merged_bone_index(&assets, 1, name), Some(index));
    }
    assert_eq!(merged_bone_index(&assets, 1, "RIGHTITEM"), Some(0));
    assert_eq!(merged_bone_index(&assets, 1, "absent"), None);
}

#[test]
fn attachables_use_the_prepared_layer_for_hits_and_misses_until_pack_replacement() {
    use crate::attachment::OwnerSkeleton;

    let actor = TestActor::default();
    let mut store = ActorAnimationStore::with_assets(crate::test_support::counting_random_assets());
    store.set_pack(Some((inherited_layer_catalog("tail"), vec![0])));
    store.insert(1, 0, &actor);
    store.advance_tick(
        &HashMap::from([(actor.runtime_id, actor.clone())]),
        None,
        None,
        true,
        false,
        |_| ActorTickContext::default(),
    );
    let rig = store.get(actor.runtime_id).unwrap();
    let body = OwnerSkeleton::body(&[], &[], rig.bone_names);
    let owner = body.with_layers(&rig);
    let before = MERGED_BONE_LOOKUPS.get();
    assert!(owner.on_model("RIGHTITEM"));
    assert!(owner.on_model("Wing"));
    assert!(owner.on_model("TAIL"));
    assert!(!owner.has("absent"));

    let on_model = |render: &[RenderTextureLayer], name| {
        body.with_layers(&ActorRigSnapshot { render, ..rig })
            .on_model(name)
    };
    let layer = &rig.render[0];
    let mut body_first = [layer.clone(), layer.clone()];
    body_first[0].geometry = None;
    assert!(!on_model(&body_first, "rightItem"));
    assert!(on_model(&body_first, "wing"));
    let mut short = [layer.clone()];
    short[0].previous_pose = layer.previous_pose[..2].into();
    assert!(on_model(&short, "wing"));
    assert!(!on_model(&short, "tail"));
    short[0].pose = layer.pose[..1].into();
    assert!(on_model(&short, "RIGHTITEM"));
    assert!(!on_model(&short, "wing"));
    short[0].texture_slot = 1;
    assert!(!on_model(&short, "rightItem"));
    assert_eq!(MERGED_BONE_LOOKUPS.get(), before);

    // A living actor can still have its old pose when the same model index changes catalogs.
    store.set_pack(Some((inherited_layer_catalog("fin"), vec![0])));
    let rig = store.get(actor.runtime_id).unwrap();
    let owner = OwnerSkeleton::body(&[], &[], rig.bone_names).with_layers(&rig);
    assert!(owner.on_model("fin"));
    assert!(!owner.has("tail"));
}

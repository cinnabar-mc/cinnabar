use super::*;
use assets::block_entity_geometry::heads::HeadModel;

const SOURCE: &str = include_str!("fixtures/cube_defaults.geo.json");

#[test]
fn named_model_parts_keep_palette_indices_when_drawing_in_key_order() {
    let geometry = super::super::fixture::masked_parts();
    let parts = geometry
        .vertices
        .iter()
        .map(|vertex| vertex.bone_index)
        .collect::<Vec<_>>();
    assert_eq!(parts, [vec![1; 12], vec![0; 6]].concat());
    assert_eq!(geometry.bone_pivots.len(), 2);
}

#[test]
fn named_parent_registers_its_children_before_the_next_root() {
    let catalog = catalog_from_source(
        r#"{"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.original_hierarchy","texture_width":8,"texture_height":8},
        "bones":[
            {"name":"z_child","parent":"A_PARENT","cubes":[{"origin":[2,0,0],"size":[1,1,1],"uv":[0,0]}]},
            {"name":"a_parent","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]},
            {"name":"m_other","cubes":[{"origin":[4,0,0],"size":[1,1,1],"uv":[0,0]}]}
        ]}]}"#,
    );
    let index = find_geometry_index(&catalog, "geometry.original_hierarchy").unwrap() as usize;
    let geometry = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
    let parts = geometry
        .vertices
        .iter()
        .map(|vertex| vertex.bone_index)
        .collect::<Vec<_>>();
    assert_eq!(parts, [vec![1; 36], vec![0; 36], vec![2; 36]].concat());
}

#[test]
fn texture_mesh_models_keep_cube_bind_poses() {
    let catalog = catalog_from_source(
        r#"{"format_version":"1.12.0","minecraft:geometry":[{
        "description":{"identifier":"geometry.bound_cube","texture_width":8,"texture_height":8},
        "bones":[{"name":"body","pivot":[0,4,0],"bind_pose_rotation":[90,0,0],
            "cubes":[{"origin":[-1,0,-2],"size":[2,8,4],"uv":[0,0]}]}]}]}"#,
    );
    let index = find_geometry_index(&catalog, "geometry.bound_cube").unwrap() as usize;
    let texture = assets::EquipmentTexture {
        identifier: "test:bound_cube".into(),
        width: 8,
        height: 8,
        rgba8: vec![255; 8 * 8 * 4].into(),
    };
    let positions = |vertices: &[super::super::ActorRigVertex]| {
        vertices
            .iter()
            .map(|vertex| vertex.position)
            .collect::<Vec<_>>()
    };
    let attachable = crate::attachable_geometry(&catalog, index, EntityRigId(0), &texture).unwrap();
    let entity = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
    assert_eq!(positions(&attachable.vertices), positions(&entity.vertices));
}

/// Compiles only original geometry into a normally admitted catalog, without local game assets.
fn catalog() -> RuntimeEntityAssets {
    catalog_from_source(SOURCE)
}

/// Compiles one original geometry document with the required empty source families.
fn catalog_from_source(source: &str) -> RuntimeEntityAssets {
    let scratch = tempfile::tempdir().unwrap();
    for family in [
        "entity",
        "models/entity",
        "animations",
        "animation_controllers",
        "render_controllers",
        "textures/entity",
    ] {
        std::fs::create_dir_all(scratch.path().join(family)).unwrap();
    }
    std::fs::write(
        scratch.path().join("models/entity/defaults.geo.json"),
        source,
    )
    .unwrap();
    let compiled = pack_entity_compiler::compile_entity_assets(
        scratch.path(),
        include_bytes!("../../../../assets/vanilla-source.json"),
    )
    .unwrap();
    RuntimeEntityAssets::from_compiled(compiled).unwrap()
}

/// Checks actual rendered extents in authored pixel units, after the renderer's X reflection.
fn assert_bounds(vertices: &[super::super::ActorRigVertex], min: [f32; 3], max: [f32; 3]) {
    for axis in 0..3 {
        let low = vertices
            .iter()
            .map(|vertex| vertex.position[axis] * 16.0)
            .fold(f32::INFINITY, f32::min);
        let high = vertices
            .iter()
            .map(|vertex| vertex.position[axis] * 16.0)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            (low - min[axis]).abs() < 1e-5,
            "axis {axis}: {low} != {}",
            min[axis]
        );
        assert!(
            (high - max[axis]).abs() < 1e-5,
            "axis {axis}: {high} != {}",
            max[axis]
        );
    }
}

#[test]
fn compiled_and_skin_cubes_share_resolved_defaults_overrides_and_inheritance() {
    let catalog = catalog();
    for (name, count) in [
        ("geometry.defaults", 2),
        ("geometry.derived_defaults", 3),
        ("geometry.sparse_defaults", 2),
    ] {
        let index = find_geometry_index(&catalog, name).unwrap() as usize;
        let mesh = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
        let patch = serde_json::json!({"geometry":{"default":name}}).to_string();
        let skin = assets::parse_skin_geometry(&patch, SOURCE)
            .unwrap()
            .unwrap();
        let skin_mesh = skin_geometry(&skin, EntityRigId(0)).unwrap();
        assert_eq!(
            mesh.vertices, skin_mesh.vertices,
            "bounds, face orientation and UVs: {name}"
        );
        let texture = assets::EquipmentTexture {
            identifier: "textures/test/defaults".into(),
            width: 16,
            height: 16,
            rgba8: vec![255; 16 * 16 * 4].into(),
        };
        let equipment = super::super::texture_mesh::attachable_geometry(
            &catalog,
            index,
            EntityRigId(0),
            &texture,
        )
        .unwrap();
        assert_eq!(
            equipment.vertices, mesh.vertices,
            "attachable cube path: {name}"
        );
        assert_eq!(mesh.vertices.len(), count * 36);
        let inherited_inflate = if count == 3 { 0.5 } else { 0.25 };
        assert_bounds(
            &mesh.vertices[..36],
            [
                -2.0 - inherited_inflate,
                1.0 - inherited_inflate,
                -inherited_inflate,
            ],
            [
                inherited_inflate,
                3.0 + inherited_inflate,
                2.0 + inherited_inflate,
            ],
        );
        let second_inflate = if name == "geometry.defaults" {
            0.0
        } else {
            inherited_inflate
        };
        assert_bounds(
            &mesh.vertices[36..72],
            [-6.0 - second_inflate, 1.0 - second_inflate, -second_inflate],
            [
                -4.0 + second_inflate,
                3.0 + second_inflate,
                2.0 + second_inflate,
            ],
        );

        let bones = resolve_geometry_bones(&catalog, index).unwrap();
        let head = bones
            .iter()
            .find(|bone| bone.name.eq_ignore_ascii_case("head"))
            .unwrap();
        assert_eq!(
            head.inflate.unwrap().get(),
            if count == 3 { 0.5 } else { 0.25 }
        );
        assert_eq!(head.mirror, Some(count == 2));
        let mut geometry = catalog.geometries()[index].clone();
        geometry.bones = bones.into();
        let head_model = HeadModel::build_tree(&geometry, Some("head"), 1.0, false).unwrap();
        assert_eq!(head_model.boxes.len(), count);
        assert_eq!(head_model.boxes[0].spec.inflate, inherited_inflate);
        assert_eq!(head_model.boxes[1].spec.inflate, second_inflate);
        if count == 3 {
            assert_bounds(&mesh.vertices[72..], [-10.5, 0.5, -0.5], [-7.5, 3.5, 2.5]);
            assert_eq!(head_model.boxes[2].spec.inflate, 0.5);
        }
    }
}

#[test]
fn eligibility_uses_the_same_explicit_zero_inflate_as_mesh_generation() {
    let catalog = catalog();
    let index = find_geometry_index(&catalog, "geometry.plane_defaults").unwrap() as usize;
    assert!(assets::neutral_actor_geometry_uvs_are_supported(
        catalog.geometries(),
        index
    ));
    assert_eq!(
        assets::neutral_actor_geometry_sampled_texels(catalog.geometries(), index, 2, 2),
        Some(vec![true; 4])
    );
    let mesh = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
    assert_eq!(mesh.vertices.len(), 12);
    assert!(mesh.vertices.iter().all(|vertex| vertex.position[2] == 0.0));
}

#[test]
fn compiled_fin_defaults_and_overrides_validate_every_face_that_gained_area() {
    let catalog = catalog();
    for (name, inflate, supported, vertices) in [
        ("geometry.fin_bone_default", 0.1, false, 36),
        ("geometry.fin_cube_inflate", 0.1, false, 36),
        ("geometry.fin_explicit_zero", 0.0, true, 12),
    ] {
        let index = find_geometry_index(&catalog, name).unwrap() as usize;
        let geometry = &catalog.geometries()[index];
        assert_eq!(geometry.bones[0].cubes[0].inflate.get(), inflate, "{name}");
        assert_eq!(
            assets::neutral_actor_geometry_uvs_are_supported(catalog.geometries(), index),
            supported,
            "UVs on the resolved cube: {name}"
        );
        let mesh = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
        assert_eq!(mesh.vertices.len(), vertices, "drawable faces: {name}");
        let patch = serde_json::json!({"geometry":{"default":name}}).to_string();
        let skin = assets::parse_skin_geometry(&patch, SOURCE)
            .unwrap()
            .unwrap();
        assert_eq!(
            mesh.vertices,
            skin_geometry(&skin, EntityRigId(0)).unwrap().vertices
        );
    }
}

/// An armour shell inherits its cubes before a derived bone expands them around the skin.
#[test]
fn inherited_armour_inflation_keeps_the_shell_outside_the_player_body() {
    let source = r#"{"format_version":"1.8.0",
        "geometry.armour_base":{"texturewidth":32,"textureheight":32,"bones":[{
            "name":"body","pivot":[0,24,0],
            "cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[0,0]}]}]},
        "geometry.armour_shell:geometry.armour_base":{"bones":[{"name":"body","inflate":1.0}]}
    }"#;
    let catalog = catalog_from_source(source);
    let index = find_geometry_index(&catalog, "geometry.armour_shell").unwrap() as usize;
    let mesh = entity_geometry(&catalog, index, EntityRigId(0)).unwrap();
    assert_bounds(&mesh.vertices, [-5.0, 11.0, -3.0], [5.0, 25.0, 3.0]);
}

/// Loads a single bone through server-pack normalization and the entity carrier.
fn pack_catalog_with_bone(bone: serde_json::Value) -> RuntimeEntityAssets {
    let geometry = serde_json::json!({"format_version": "1.16.0", "minecraft:geometry": [{
        "description": {
            "identifier": "geometry.fixture", "texture_width": 64, "texture_height": 64
        },
        "bones": [bone]
    }]});
    let entity = serde_json::json!({"format_version": "1.10.0", "minecraft:client_entity": {
        "description": {
            "identifier": "fixture:model", "geometry": {"default": "geometry.fixture"},
            "textures": {"default": "textures/entity/fixture"},
            "render_controllers": ["controller.render.fixture"]
        }
    }});
    let controller = serde_json::json!({"format_version": "1.8.0", "render_controllers": {
        "controller.render.fixture": {"geometry": "Geometry.default", "textures": ["Texture.default"]}
    }});
    let mut texture = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))
        .write_to(&mut texture, image::ImageFormat::Png)
        .unwrap();
    let compiled = pack_entity_compiler::compile_entity_pack(vec![
        (
            "entity/fixture.json".into(),
            entity.to_string().into_bytes(),
        ),
        (
            "models/entity/fixture.geo.json".into(),
            geometry.to_string().into_bytes(),
        ),
        (
            "render_controllers/fixture.json".into(),
            controller.to_string().into_bytes(),
        ),
        ("textures/entity/fixture.png".into(), texture.into_inner()),
    ])
    .unwrap()
    .unwrap();
    let bytes = assets::encode_entity_blob(&compiled.assets).unwrap();
    RuntimeEntityAssets::decode(&bytes).unwrap()
}

#[test]
fn pack_outline_faces_inward_around_the_textured_cube() {
    let pixel = serde_json::json!({"uv": [63, 63], "uv_size": [1, 1]});
    let runtime = pack_catalog_with_bone(serde_json::json!({
        "name": "root", "cubes": [
            {"origin": [-4, -4, -4], "size": [8, 8, 8], "uv": [0, 0]},
            {"origin": [4.5, 4.5, 4.5], "size": [-9, -9, -9], "uv": {
                "north": pixel, "south": pixel, "east": pixel, "west": pixel,
                "up": pixel, "down": pixel
            }}
        ]
    }));
    let built = entity_geometry(&runtime, 0, EntityRigId(0)).unwrap();
    assert_eq!(built.vertices.len(), 72);
    // Both cubes are centered at the origin. A front face points away from it on
    // the textured cube and toward it on the single-texel outline.
    let mut outline_triangles = 0;
    for triangle in built.vertices.as_chunks::<3>().0 {
        let [a, b, c] = [0, 1, 2].map(|i| glam::Vec3::from_array(triangle[i].position));
        let normal = (b - a).cross(c - a).normalize();
        let outline = triangle[0].uv[0] >= 63.0 / 64.0;
        outline_triangles += usize::from(outline);
        let distance = if outline { -4.5 } else { 4.0 };
        assert_eq!(normal.dot(a) * 16.0, distance);
    }
    assert_eq!(outline_triangles, 12);
}

#[test]
fn pack_signed_cube_box_uv_keeps_distinct_face_regions() {
    for mirror in [false, true] {
        let runtime = pack_catalog_with_bone(serde_json::json!({
            "name": "root", "cubes": [
                {"origin": [4, -4, 4], "size": [-8, 8, -8], "mirror": mirror, "uv": [0, 0]}
            ]
        }));
        let built = entity_geometry(&runtime, 0, EntityRigId(0)).unwrap();
        assert_eq!(built.vertices.len(), 36);
        // North, south, down, up, east and west in draw order, in 64x64 atlas texels.
        let regions = [
            [8.0, 8.0, 16.0, 16.0],
            [24.0, 8.0, 32.0, 16.0],
            [16.0, 0.0, 24.0, 8.0],
            [8.0, 0.0, 16.0, 8.0],
            [0.0, 8.0, 8.0, 16.0],
            [16.0, 8.0, 24.0, 16.0],
        ];
        for (face, expected) in built.vertices.as_chunks::<6>().0.iter().zip(regions) {
            let mut bounds = [f32::INFINITY, f32::INFINITY, 0.0, 0.0];
            for vertex in face {
                let [u, v] = vertex.uv.map(|coordinate| coordinate * 64.0);
                bounds = [
                    bounds[0].min(u),
                    bounds[1].min(v),
                    bounds[2].max(u),
                    bounds[3].max(v),
                ];
                let position = glam::Vec3::from_array(vertex.position);
                let normal = glam::Vec3::from_array(vertex.normal);
                assert_eq!(position.dot(normal), 0.25);
            }
            assert_eq!(bounds, expected, "mirror = {mirror}");
        }
    }
}

#[test]
fn pack_signed_cube_collapse_keeps_drawable_siblings_with_positive_depth() {
    assert_pack_signed_cube_collapse_keeps_drawable_siblings([-2, -2, 8], 1.0);
}

#[test]
fn pack_signed_cube_collapse_keeps_drawable_siblings_with_negative_depth() {
    assert_pack_signed_cube_collapse_keeps_drawable_siblings([-1, -1, -3], 0.5);
}

/// Compares the rig and held mesh with a pack containing only the drawable cube.
fn assert_pack_signed_cube_collapse_keeps_drawable_siblings(size: [i32; 3], inflate: f32) {
    let ordinary = serde_json::json!({"origin": [-4, -4, -4], "size": [8, 8, 8], "uv": [0, 0]});
    let control = pack_catalog_with_bone(serde_json::json!({"name": "root", "cubes": [ordinary]}));
    let expected = super::pack_geometries(&control);
    let body = expected
        .iter()
        .find(|geometry| geometry.id == super::super::pack_rig_id(0))
        .expect("fixture has a bound body rig");
    assert_eq!(body.vertices.len(), 36);
    let runtime = pack_catalog_with_bone(serde_json::json!({
        "name": "root", "cubes": [
            ordinary,
            {"origin": [0, 0, 0], "size": size, "inflate": inflate, "uv": [0, 0]}
        ]
    }));
    assert_eq!(super::pack_geometries(&runtime), expected, "size {size:?}");
    let texture = assets::EquipmentTexture {
        identifier: "fixture".into(),
        width: 64,
        height: 64,
        rgba8: Arc::from(vec![255; 64 * 64 * 4]),
    };
    let held = super::super::attachable_geometry(&runtime, 0, EntityRigId(0), &texture).unwrap();
    assert_eq!(held.vertices, body.vertices, "size {size:?}");
}

/// Geometry made only of a polygon mesh keeps it through the pack compile and the carrier, and
/// draws on an entity and as a held attachable.
#[test]
fn pack_entity_with_only_a_polygon_mesh_draws() {
    let runtime = pack_catalog_with_bone(serde_json::json!({
        "name": "root", "pivot": [0, 0, 0], "poly_mesh": {
            "normalized_uvs": true,
            "positions": [[-8, 0, 0], [8, 0, 0], [8, 16, 0], [-8, 16, 0]],
            "normals": [[0, 0, -1]],
            "uvs": [[0, 0], [1, 0], [1, 1], [0, 1]],
            "polys": [[[0, 0, 0], [1, 0, 1], [2, 0, 2], [3, 0, 3]]]
        }
    }));
    let built = entity_geometry(&runtime, 0, EntityRigId(0)).unwrap();
    assert_eq!(built.vertices.len(), 6);
    assert_eq!(built.vertices[0].position, [0.5, 0.0, 0.0]);
    // Held attachables build through their own mesher.
    let texture = assets::EquipmentTexture {
        identifier: "fixture".into(),
        width: 64,
        height: 64,
        rgba8: Arc::from(vec![255; 64 * 64 * 4]),
    };
    let held = super::super::attachable_geometry(&runtime, 0, EntityRigId(0), &texture).unwrap();
    assert_eq!(held.vertices.len(), 6);
    assert_eq!(held.vertices[0].position, [0.5, 0.0, 0.0]);
}

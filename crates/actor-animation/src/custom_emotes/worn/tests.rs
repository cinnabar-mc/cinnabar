use super::*;
use render_model::{ActorRigGeometry, DIAGNOSTIC_RIG_ID, geometry_from_bones};

fn bones(json: &str) -> Vec<EntityGeometryBone> {
    let model = format!(
        r#"{{"format_version":"1.12.0","minecraft:geometry":[{{"description":{{
            "identifier":"geometry.worn","texture_width":64,"texture_height":32}},"bones":{json}}}]}}"#
    );
    assets::parse_skin_geometry(r#"{"geometry":{"default":"geometry.worn"}}"#, &model)
        .unwrap()
        .unwrap()
        .bones
        .to_vec()
}

fn mesh(bones: &[EntityGeometryBone]) -> ActorRigGeometry {
    geometry_from_bones(bones, (64, 32), DIAGNOSTIC_RIG_ID).unwrap()
}

/// Cut ends reach a little past their texture.
const HALF_TEXEL: f32 = 0.5 / 32.0;
/// Higher pieces are this much wider at most.
const HAIR: f32 = 0.05 / 16.0;

#[test]
fn inflated_armor_keeps_its_shape_and_texture_when_cut() {
    let source = bones(
        r#"[{"name":"leftLeg","pivot":[1.9,12,0],"cubes":[
            {"origin":[-0.1,0,-2],"size":[4,12,4],"uv":[0,16],"inflate":1,"mirror":true}]}]"#,
    );
    let model = fold(&source).unwrap();
    assert_eq!(
        model.bones.iter().map(|b| &*b.name).collect::<Vec<_>>(),
        ["leftLeg", "leftLeg.cinnabar_knee", "leftLeg.cinnabar_ankle"]
    );
    let (whole, cut) = (mesh(&source), mesh(&model.bones));
    // Vertices come in face order: down, up, then four sides of two triangles each.
    let quads = |mesh: &ActorRigGeometry| {
        mesh.vertices
            .chunks(6)
            .map(<[_]>::to_vec)
            .collect::<Vec<_>>()
    };
    let side = |quad: &[render_model::ActorRigVertex]| quad[0].normal[1].abs() < 0.5;
    for quad in quads(&cut).iter().filter(|quad| side(quad)) {
        let authored = quads(&whole)
            .into_iter()
            .find(|whole| {
                (0..3).all(|axis| (whole[0].normal[axis] - quad[0].normal[axis]).abs() < 1e-4)
            })
            .unwrap();
        for vertex in quad {
            // The authored corner in the same column gives this column's texture edge.
            let at = |top: bool| {
                authored
                    .iter()
                    .find(|corner| {
                        (corner.position[0] - vertex.position[0]).abs() < HAIR
                            && (corner.position[2] - vertex.position[2]).abs() < HAIR
                            && (corner.position[1] > 0.4) == top
                    })
                    .expect("cuts keep the inflated outline")
            };
            let (top, bottom) = (at(true), at(false));
            let along =
                (vertex.position[1] - bottom.position[1]) / (top.position[1] - bottom.position[1]);
            for axis in 0..2 {
                let expected = bottom.uv[axis] + (top.uv[axis] - bottom.uv[axis]) * along;
                assert!(
                    (vertex.uv[axis] - expected).abs() < HALF_TEXEL,
                    "{vertex:?}"
                );
            }
        }
    }
    let end = |mesh: &ActorRigGeometry| {
        let quad = quads(mesh)
            .into_iter()
            .filter(|quad| quad[0].normal[1] < -0.5)
            .min_by(|a, b| a[0].position[1].total_cmp(&b[0].position[1]))
            .unwrap();
        quad.iter().map(|v| (v.position, v.uv)).collect::<Vec<_>>()
    };
    assert_eq!(end(&cut), end(&whole), "the sole keeps its texture");
}

#[test]
fn cut_ends_reach_past_the_ends_of_every_thinner_layer() {
    let ends = |inflate: f32| {
        let source = bones(&format!(
            r#"[{{"name":"leftLeg","pivot":[1.9,12,0],"cubes":[
                {{"origin":[-0.1,0,-2],"size":[4,12,4],"uv":[0,16],"inflate":{inflate}}}]}}]"#
        ));
        let model = fold(&source).unwrap();
        let width = |bone: usize| model.bones[bone].cubes[0].size[0].get();
        assert!(width(0) > width(1) && width(1) > width(2), "sides overlap");
        [0, 1, 2].map(|bone| {
            let cube = &model.bones[bone].cubes[0];
            let bottom = cube.origin[1].get();
            [bottom, bottom + cube.size[1].get()]
        })
    };
    // The thigh, shin and foot of the skin's outer layer, inflated by 0.25 after the cut.
    let mut inner = [[4.75, 12.25], [1.75, 7.25], [-0.25, 4.25]];
    for inflate in [0.0, 0.5, 1.0] {
        let outer = ends(inflate);
        assert!(outer[0][0] < inner[0][0], "thigh: {outer:?}");
        assert!(outer[1][0] < inner[1][0] && outer[1][1] > inner[1][1]);
        assert!(outer[2][1] > inner[2][1], "foot: {outer:?}");
        inner = outer;
    }
}

#[test]
fn rotated_pieces_move_whole_and_unbent_parts_stay_put() {
    let source = bones(
        r#"[{"name":"head","pivot":[0,24,0],"cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]},
            {"name":"rightLeg","pivot":[-1.9,12,0]},
            {"name":"greave","parent":"rightLeg","pivot":[-1.9,5,0],"cubes":[
                {"origin":[-4,3,-3],"size":[4,3,1],"uv":[0,0],"rotation":[20,0,0]},
                {"origin":[-4,8,-3],"size":[4,3,1],"uv":[0,0],"rotation":[20,0,0]}]}]"#,
    );
    let model = fold(&source).unwrap();
    assert_eq!(model.bones[0], source[0]);
    assert_eq!(model.bones[2].cubes[..], source[2].cubes[1..]);
    assert_eq!(model.bones[3].cubes[..], source[2].cubes[..1]);
    assert_eq!(
        model.folded,
        [FoldedBone {
            source: 2,
            limb: "rightleg",
            joint: "rightleg.cinnabar_knee".into(),
            offset: -6.0 / 16.0,
            copied: Box::default(),
        }]
    );
    assert!(fold(&source[..1]).is_none(), "a helmet has nothing to bend");
}

#[test]
fn an_angled_spike_bends_with_the_joint_it_ends_up_beside() {
    let source = bones(
        r#"[{"name":"rightArm","pivot":[-5,22,0],"cubes":[
            {"origin":[-9,14,-1],"size":[2,8,2],"uv":[0,0],"pivot":[-8,14,0],"rotation":[0,0,90]}]}]"#,
    );
    let model = fold(&source).unwrap();
    assert!(
        model.bones[0].cubes.is_empty(),
        "upright, it reaches past the elbow"
    );
    assert_eq!(&*model.folded[0].joint, "rightarm.cinnabar_elbow");
}

/// The joint that bends the spike of `rightArm > mount > spike` on a body with `extra` besides
/// its limbs, given the angles of the cube, its bone and that bone's parent.
fn spike_joint(cube: &str, angles: [&str; 3], names: [&str; 2], extra: &[&str]) -> Option<String> {
    let [on_cube, on_bone, on_parent] = angles;
    let [mount, spike] = names;
    let source = bones(&format!(
        r#"[{{"name":"rightArm","pivot":[-5,22,0]}},
            {{"name":"{mount}","parent":"rightArm","pivot":[-8,14,0],"rotation":{on_parent}}},
            {{"name":"{spike}","parent":"{mount}","pivot":[-8,14,0],"rotation":{on_bone},"cubes":[
                {{{cube},"uv":[0,0],"pivot":[-8,14,0],"rotation":{on_cube}}}]}}]"#
    ));
    let model = fold(&source)?;
    assert_eq!(model.bones[3].cubes, source[2].cubes, "it moves whole");
    assert_eq!(mesh(&model.bones).vertices.len(), 36, "it draws once");
    let has = |bone: &str| extra.iter().any(|extra| extra.eq_ignore_ascii_case(bone));
    let (joint, offset) = model.folded[0].bend(has);
    if joint == "rightarm" {
        assert_eq!(offset, 0.0, "it follows the upper arm unbent");
        return None;
    }
    Some(joint.trim_start_matches("rightarm.cinnabar_").to_owned())
}

const TALL: &str = r#""origin":[-9,14,-1],"size":[2,8,2]"#;
const STILL: &str = "[0,0,0]";

#[test]
fn angled_bones_place_their_cubes_like_angled_cubes() {
    let joint = |cube: &str, on_cube: &str, on_bone: &str, on_parent: &str| {
        let angles = [on_cube, on_bone, on_parent];
        spike_joint(cube, angles, ["mount", "spike"], &["rightSleeve"])
    };
    let elbow = Some("elbow".to_owned());
    assert_eq!(joint(TALL, "[0,0,90]", STILL, STILL), elbow);
    assert_eq!(joint(TALL, STILL, "[0,0,90]", STILL), elbow);
    assert_eq!(joint(TALL, STILL, STILL, "[0,0,90]"), elbow);
    assert_eq!(joint(TALL, STILL, "[0,0,45]", "[0,0,45]"), elbow);
    assert_eq!(joint(TALL, STILL, "[0,0,-90]", "[0,0,90]"), None);
    // One way about X lowers this one and the other lifts it.
    let long = r#""origin":[-9,16,-9],"size":[2,2,8]"#;
    for (angle, expected) in [("[60,0,0]", Some("wrist")), ("[-60,0,0]", None)] {
        let expected = expected.map(str::to_owned);
        assert_eq!(joint(long, angle, STILL, STILL), expected, "cube {angle}");
        assert_eq!(joint(long, STILL, angle, STILL), expected, "bone {angle}");
        assert_eq!(joint(long, STILL, STILL, angle), expected, "parent {angle}");
    }
}

/// A bone the body also has copies its pose, which clears its own angle and leaves its parents.
#[test]
fn angles_do_not_place_cubes_under_bones_the_body_poses() {
    let turned = "[0,0,90]";
    let elbow = Some("elbow".to_owned());
    let sleeve = |angles, body: &[&str]| spike_joint(TALL, angles, ["mount", "rightSleeve"], body);
    assert_eq!(sleeve([STILL, turned, STILL], &["RIGHTSLEEVE"]), None);
    assert_eq!(sleeve([STILL, STILL, turned], &["RIGHTSLEEVE"]), None);
    assert_eq!(sleeve([turned, STILL, STILL], &["RIGHTSLEEVE"]), elbow);
    assert_eq!(sleeve([STILL, turned, STILL], &[]), elbow, "no such bone");
    // Under such a bone only the angles between it and the cube remain.
    let under = |angles, body: &[&str]| spike_joint(TALL, angles, ["rightSleeve", "spike"], body);
    assert_eq!(under([STILL, STILL, turned], &["rightsleeve"]), None);
    assert_eq!(under([STILL, turned, STILL], &["rightsleeve"]), elbow);
    let undone = [STILL, turned, "[0,0,-90]"];
    assert_eq!(under(undone, &["rightsleeve"]), elbow);
    assert_eq!(under(undone, &[]), None);
}

/// Cubes that part ways only on some bodies stay separate pieces, and each one draws.
#[test]
fn cubes_that_only_some_bodies_bend_apart_stay_separate() {
    let source = bones(
        r#"[{"name":"rightArm","pivot":[-5,22,0]},
            {"name":"rightSleeve","parent":"rightArm","pivot":[-8,14,0],"rotation":[0,0,90],"cubes":[
                {"origin":[-9,14,-1],"size":[2,8,2],"uv":[0,0]},
                {"origin":[-9,12,-1],"size":[2,4,2],"uv":[0,0]}]}]"#,
    );
    let model = fold(&source).unwrap();
    let joints = |has: bool| {
        let bend = |piece: &FoldedBone| piece.bend(|_| has).0.to_owned();
        model.folded.iter().map(bend).collect::<Vec<_>>()
    };
    let elbow = "rightarm.cinnabar_elbow";
    assert_eq!(joints(true), ["rightarm", elbow]);
    assert_eq!(joints(false), [elbow, elbow]);
    assert_eq!(mesh(&model.bones).vertices.len(), 2 * 36);
}

#[test]
fn a_limb_takes_the_bodys_angle_instead_of_its_own() {
    let arm = |rotation: &str| {
        bones(&format!(
            r#"[{{"name":"rightArm","pivot":[-5,22,0],"rotation":{rotation},"cubes":[
                {{"origin":[-8,12,-2],"size":[4,12,4],"uv":[40,16]}}]}}]"#
        ))
    };
    let cubes = |source: &[EntityGeometryBone]| {
        let bones = fold(source).unwrap().bones;
        bones.into_iter().map(|bone| bone.cubes).collect::<Vec<_>>()
    };
    assert_eq!(cubes(&arm("[0,0,30]")), cubes(&arm("[0,0,0]")));
}

#[test]
fn an_undrawn_angled_cube_does_not_keep_the_rest_from_bending() {
    let mut source = bones(
        r#"[{"name":"leftLeg","pivot":[1.9,12,0],
            "cubes":[{"origin":[-0.1,0,-2],"size":[4,12,4],"uv":[0,16]}]},
            {"name":"marker","parent":"leftLeg","pivot":[1.9,2,0],"cubes":[
                {"origin":[0,1,0],"size":[1,1,1],"uv":[0,0],"rotation":[20,0,0]}]}]"#,
    );
    source[1].never_render = Some(true);
    let model = fold(&source).unwrap();
    assert_eq!(model.folded.len(), 2);
    assert_eq!(model.bones[1], source[1]);
}

#[test]
fn cut_pieces_keep_the_order_of_vanilla_armor_layers() {
    let source = bones(
        r#"[{"name":"body","pivot":[0,24,0],"cubes":[
                {"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16],"inflate":1.01}]},
            {"name":"leftArm","parent":"body","pivot":[5,22,0],"cubes":[
                {"origin":[4,12,-2],"size":[4,12,4],"uv":[40,16],"inflate":1}]}]"#,
    );
    let model = fold(&source).unwrap();
    let front = |limb: &str| {
        let bones = model
            .bones
            .iter()
            .filter(|bone| bone.name.starts_with(limb));
        bones
            .map(|bone| bone.cubes[0].origin[2].get())
            .collect::<Vec<_>>()
    };
    let (torso, sleeve) = (front("body"), front("leftArm"));
    assert_eq!((torso.len(), sleeve.len()), (2, 3));
    for torso in torso {
        assert!(
            sleeve.iter().all(|sleeve| torso < *sleeve),
            "{torso} {sleeve:?}"
        );
    }
}

#[test]
fn polygon_and_texture_meshes_stay_on_their_own_bone() {
    let mut source = bones(
        r#"[{"name":"leftLeg","pivot":[1.9,12,0],
            "cubes":[{"origin":[-0.1,0,-2],"size":[4,12,4],"uv":[0,16]}],
            "poly_mesh":{"positions":[[0,0,0],[1,0,0],[0,1,0]],"normals":[[0,0,1]],
                "uvs":[[0,0]],"polys":[[[0,0,0],[1,0,0],[2,0,0]]]}}]"#,
    );
    source[0].texture_meshes = Box::new([assets::EntityGeometryTextureMesh {
        local_pivot: [Scalar::ZERO; 3],
        position: [Scalar::ZERO; 3],
        rotation: [Scalar::ZERO; 3],
        scale: assets::EntityGeometryTextureMesh::DEFAULT_SCALE,
        use_pixel_depth: true,
        texture: "default".into(),
    }]);
    let model = fold(&source).unwrap();
    assert!(source[0].poly_mesh.is_some());
    assert_eq!(model.bones[0].poly_mesh, source[0].poly_mesh);
    assert_eq!(model.bones[0].texture_meshes, source[0].texture_meshes);
    assert_eq!(model.bones.len(), 3);
    for piece in &model.bones[1..] {
        assert!(piece.poly_mesh.is_none() && piece.texture_meshes.is_empty());
    }
}

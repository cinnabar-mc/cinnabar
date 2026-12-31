//! A trimmed piece's own controllers decide whether its trim is drawn and over which texture.
use super::*;
use serde_json::{Value, json};

const GOLD: [u8; 4] = [220, 180, 20, 255];
const TRIM_MASK: [u8; 4] = [100, 100, 100, 255];
const TRIMMED: &str = "variable.has_trim ? variable.trim_path : Texture.plain";

/// A textured controller with the fixture helmet's geometry and material.
fn controller(textures: Value) -> Value {
    json!({"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":textures})
}

/// The fixture helmet under `attached` controller references to `controllers`, with trim artwork.
fn trim_pack(attached: Value, controllers: Value) -> Vec<(Box<str>, Vec<u8>)> {
    let mut files = coat_pack("v.coat=0;");
    let mut definition: Value = serde_json::from_slice(&files[0].1).unwrap();
    definition["minecraft:attachable"]["description"]["render_controllers"] = attached;
    files[0].1 = serde_json::to_vec(&definition).unwrap();
    files[2].1 = serde_json::to_vec(&json!({
        "format_version":"1.8.0","render_controllers":controllers
    }))
    .unwrap();
    for (path, color) in [
        ("sentry", TRIM_MASK),
        ("color_palettes/trim_palette", TRIM_MASK),
        ("color_palettes/gold", GOLD),
    ] {
        files.push((format!("textures/trims/{path}.png").into(), texture(color)));
    }
    files
}

/// The fixture helmet with a gold trim.
fn trimmed_helmet() -> ActorEquipmentInput {
    let mut input = helmet();
    input.armor[0].as_mut().unwrap().trim = Some(render_api::ItemTrim {
        material: "gold".into(),
        pattern: "sentry".into(),
    });
    input
}

/// Draws the trimmed helmet once: its base texel and the first texel of any trim over it.
fn drawn_trim(files: Vec<(Box<str>, Vec<u8>)>) -> Option<([u8; 4], Option<[u8; 4]>)> {
    let (mut runtime, pages) = pack_runtime(files);
    let body = player_body(&mut runtime);
    let input = trimmed_helmet();
    let drawn = layers(&mut runtime, &body, &owner(), &input, 1);
    let draw = drawn.first()?;
    let trim = runtime
        .trim_raster(
            input.armor[0].as_ref().unwrap(),
            &pages,
            draw.location,
            draw.submission.input.rig,
            None,
            Some(draw.submission.input.identity),
        )
        .map(|(raster, _)| raster.rgba8[..4].try_into().unwrap());
    Some((selected_pixel(&pages, draw), trim))
}

#[test]
fn a_second_controller_keeps_the_trimmed_base_piece() {
    let files = trim_pack(
        json!(["controller.render.base", "controller.render.overlay"]),
        json!({
            "controller.render.base": controller(json!([TRIMMED])),
            "controller.render.overlay": controller(json!(["Texture.painted"])),
        }),
    );
    assert_eq!(drawn_trim(files), Some((PLAIN, Some(GOLD))));
}

#[test]
fn a_controller_disabled_for_trimmed_pieces_stays_hidden() {
    let files = trim_pack(
        json!([{"controller.render.base": "!variable.has_trim"}]),
        json!({"controller.render.base": controller(json!(["Texture.plain"]))}),
    );
    assert_eq!(drawn_trim(files), None);
}

#[test]
fn a_controller_that_draws_only_the_trim_shows_it() {
    let files = trim_pack(
        json!([
            {"controller.render.trimmed": "variable.has_trim"},
            {"controller.render.base": "!variable.has_trim"}
        ]),
        json!({
            "controller.render.trimmed":
                controller(json!(["variable.trim_path", "Texture.painted"])),
            "controller.render.base": controller(json!(["Texture.plain"])),
        }),
    );
    assert_eq!(drawn_trim(files), Some((PLAIN, Some(GOLD))));
}

#[test]
fn a_controller_that_ignores_the_trim_shows_none() {
    for textures in [
        json!(["Texture.painted"]),
        json!(["variable.has_trim ? Texture.painted : Texture.plain"]),
    ] {
        let files = trim_pack(
            json!(["controller.render.base"]),
            json!({"controller.render.base": controller(textures)}),
        );
        assert_eq!(drawn_trim(files), Some((PAINTED, None)));
    }
}

#[test]
fn a_trim_advances_authored_clocks_once_per_draw() {
    let mut files = trim_pack(
        json!(["controller.render.base"]),
        json!({"controller.render.base": controller(json!([TRIMMED]))}),
    );
    let mut definition: Value = serde_json::from_slice(&files[0].1).unwrap();
    let description = &mut definition["minecraft:attachable"]["description"];
    description["animations"] = json!({"spin":"animation.test.spin"});
    description["scripts"]["animate"] = json!(["spin"]);
    files[0].1 = serde_json::to_vec(&definition).unwrap();
    let mut model: Value = serde_json::from_slice(&files[1].1).unwrap();
    model["minecraft:geometry"][0]["bones"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"crest","parent":"head","pivot":[0,32,0],
            "cubes":[{"origin":[-1,32,-1],"size":[2,2,2],"uv":[0,0]}]}));
    files[1].1 = serde_json::to_vec(&model).unwrap();
    files.push((
        "animations/spin.json".into(),
        serde_json::to_vec(
            &json!({"format_version":"1.8.0","animations":{"animation.test.spin":{
                "loop":true,"animation_length":100,"anim_time_update":"query.anim_time + 0.05",
                "bones":{"crest":{"rotation":["query.anim_time * 90.0",0,0]}}
            }}}),
        )
        .unwrap(),
    ));
    let crest = |input: &ActorEquipmentInput| -> Vec<_> {
        let (mut runtime, _) = pack_runtime(files.clone());
        let body = player_body(&mut runtime);
        let owner = owner();
        (1..=3)
            .map(|tick| {
                let drawn = layers(&mut runtime, &body, &owner, input, tick);
                drawn[0].submission.input.current_bones[1]
            })
            .collect()
    };
    let plain = crest(&helmet());
    assert_ne!(plain[0], plain[1], "the crest spins");
    assert_eq!(crest(&trimmed_helmet()), plain);
}

/// A retained base draw still takes the current head pose, light, damage and trim.
#[test]
fn moving_enchanted_helmet_keeps_its_mesh_and_refreshes_the_draw() {
    let files = trim_pack(
        json!(["controller.render.base"]),
        json!({"controller.render.base": controller(json!([TRIMMED]))}),
    );
    let (mut runtime, pages) = startup_runtime(files);
    let mut body = player_body(&mut runtime);
    let mut input = trimmed_helmet();
    input.armor[0].as_mut().unwrap().enchanted = true;
    let owner = owner();
    let names = [Box::<str>::from("head")];
    let rig = owner_rig(&owner, &names, 12);
    let draw = |runtime: &mut EquipmentRuntime,
                body: &render_model::ActorRigSubmission,
                input: &ActorEquipmentInput,
                frame_alpha| {
        runtime.begin_frame();
        runtime.begin_shield_frame();
        runtime
            .layers_for_profile(
                body,
                input,
                render_api::CombatVisuals::Legacy112,
                Some(EquipmentAnimation {
                    owner: &owner,
                    rig: &rig,
                    frame_alpha,
                    delta_seconds: 0.001,
                }),
            )
            .layers
            .to_vec()
    };
    let first = draw(&mut runtime, &body, &input, 0.25);
    assert_eq!(first.len(), 1);
    body.world_from_actor[0][3] += 2.0;
    body.light = render_model::pack_actor_light(3, 9);
    body.overlay_rgba8 = render_model::pack_overlay_rgba8(render_api::BEDROCK_112.hurt_overlay);
    Arc::make_mut(&mut body.input.current_bones)[2].translation_scale[0] += 1.0;
    let moved = draw(&mut runtime, &body, &input, 0.75);
    assert_eq!(runtime.armor_draw_hits(), 1);
    let worn = &moved[0].submission;
    assert_eq!(worn.world_from_actor, body.world_from_actor);
    assert_eq!(worn.light, body.light);
    assert_eq!(worn.overlay_rgba8, body.overlay_rgba8);
    assert_eq!(worn.input.current_bones[0], body.input.current_bones[2]);
    assert_eq!(worn.material.kind, assets::EntityRenderMaterial::Glint);
    assert!(worn.material.glint.time_seconds > first[0].submission.material.glint.time_seconds);
    let (trim, _) = runtime
        .trim_raster(
            input.armor[0].as_ref().unwrap(),
            &pages,
            moved[0].location,
            worn.input.rig,
            None,
            Some(worn.input.identity),
        )
        .unwrap();
    assert_eq!(&trim.rgba8[..4], &GOLD);

    input.armor[0].as_mut().unwrap().trim = None;
    let plain = draw(&mut runtime, &body, &input, 0.8);
    assert_eq!(selected_pixel(&pages, &plain[0]), PLAIN);
    assert_eq!(
        runtime.armor_draw_hits(),
        1,
        "the controller left the trimmed texture"
    );
    input.armor[0].as_mut().unwrap().identifier = "fixture:missing_helmet".into();
    assert!(draw(&mut runtime, &body, &input, 0.9).is_empty());
    runtime.set_pack_layer(None);
    let reloaded = draw(&mut runtime, &body, &helmet(), 0.95);
    assert_eq!(reloaded.len(), 1);
    assert_eq!(
        runtime.armor_draw_hits(),
        1,
        "pack replacement discards prior selections"
    );
}

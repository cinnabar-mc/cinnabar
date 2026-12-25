//! Stock-shaped armour on a moving player costs nothing between changes to what it draws.
use super::*;
use serde_json::{Value, json};

const HEAD: usize = 2;

/// The fixture helmet authored as stock armour is: a definition only players select, an always
/// playing offset clip and a texture that gives way to a trim.
fn stock_shaped_pack() -> Vec<(Box<str>, Vec<u8>)> {
    let mut files = coat_pack("v.coat=0;");
    accept_trims(&mut files);
    let mut ordinary: Value = serde_json::from_slice(&files[0].1).unwrap();
    let description = &mut ordinary["minecraft:attachable"]["description"];
    description["scripts"] = json!({"animate": ["offset"]});
    description["animations"] = json!({"offset": "animation.test.offset"});
    let mut player = ordinary.clone();
    let description = &mut player["minecraft:attachable"]["description"];
    description["identifier"] = "minecraft:iron_helmet.player".into();
    description["item"] =
        json!({"minecraft:iron_helmet": "query.owner_identifier == 'minecraft:player'"});
    files[0].1 = serde_json::to_vec(&ordinary).unwrap();
    files.push((
        "attachables/coat_helmet.player.json".into(),
        serde_json::to_vec(&player).unwrap(),
    ));
    files.push((
        "animations/offset.json".into(),
        serde_json::to_vec(&json!({"format_version": "1.8.0", "animations": {
            "animation.test.offset": {"loop": true, "bones": {"head": {"position": [
                "query.get_root_locator_offset('armor_offset.helmet', 0)", 0, 0
            ]}}}
        }}))
        .unwrap(),
    ));
    files
}

/// Every frame has its own tick fraction, so work keyed by it repeats for the whole crowd.
#[test]
fn stock_shaped_armour_on_a_moving_player_allocates_nothing_between_changes() {
    let (mut runtime, _) = startup_runtime(stock_shaped_pack());
    let mut body = player_body(&mut runtime);
    let mut turned = body.input.current_bones.to_vec();
    turned[HEAD].translation_scale[0] = 1.0;
    body.input.current_bones = turned.into();
    let (owner, input) = (owner(), helmet());
    let names = [
        "root",
        "body",
        "head",
        "rightArm",
        "leftArm",
        "rightItem",
        "leftItem",
    ]
    .map(Box::<str>::from);
    let mut draw = |tick, frame_alpha| {
        let rig = owner_rig(&owner, &names, tick);
        runtime.begin_frame();
        let layers = runtime.layers_for(
            &body,
            &input,
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha,
                delta_seconds: 0.004,
            }),
        );
        assert_eq!(layers.len(), 1);
        let drawn = &layers[0].submission.input;
        assert_eq!(drawn.previous_bones[0], body.input.previous_bones[HEAD]);
        assert_eq!(drawn.current_bones[0], body.input.current_bones[HEAD]);
    };
    for tick in 1..4 {
        draw(tick, 0.5);
    }
    let ((), allocations) = test_alloc::count(|| {
        for tick in 4..8 {
            for alpha in [0.1, 0.3, 0.6, 0.9] {
                draw(tick, alpha);
            }
        }
    });
    assert_eq!(allocations, 0);
}

/// Draws `input` on `count` players and returns each one's rig and artwork.
fn dress_crowd(
    runtime: &mut EquipmentRuntime,
    input: &ActorEquipmentInput,
    count: u64,
) -> Vec<(
    render_model::EntityRigId,
    render_model::ActorArtworkLocation,
)> {
    let body = player_body(runtime);
    (0..count)
        .map(|index| {
            let mut owner = owner();
            owner.runtime_id += index;
            let drawn = layers(runtime, &body, &owner, input, 1);
            assert_eq!(drawn.len(), 1, "player {index}");
            (drawn[0].submission.input.rig, drawn[0].location)
        })
        .collect()
}

/// Stock armour asks only for a player, so a crowd searches the catalogs once per item, and a
/// replaced pack is searched again.
#[test]
fn a_crowd_shares_one_search_for_each_stock_item() {
    let (mut runtime, base_pages) = startup_runtime(stock_shaped_pack());
    let startup = dress_crowd(&mut runtime, &helmet(), 40);
    assert_eq!(runtime.player_selection_searches(), 1);
    assert!(startup.iter().all(|drawn| *drawn == startup[0]));

    let (entities, catalog) = pack_catalog(stock_shaped_pack());
    let (_, locations) =
        base_pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    let packed = dress_crowd(&mut runtime, &helmet(), 40);
    assert_eq!(runtime.player_selection_searches(), 2);
    assert_ne!(packed[0], startup[0], "the pack's definition draws instead");
    assert!(packed.iter().all(|drawn| *drawn == packed[0]));
}

/// A condition that reads the slot or the player's own state is answered for every player.
#[test]
fn owner_specific_definitions_are_never_shared() {
    let item = "minecraft:iron_chestplate";
    let (mut runtime, base_pages) = startup_runtime(owner_armour_pack(item, false));
    let (entities, catalog) = pack_catalog(owner_armour_pack(item, true));
    let (_, locations) =
        base_pages.with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    dress_crowd(&mut runtime, &worn_armour(item, 1), 5);
    assert_eq!(runtime.player_selection_searches(), 5);
}

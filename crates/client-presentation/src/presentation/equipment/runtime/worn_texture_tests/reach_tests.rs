//! The measured reach must hold every vertex the equipment routes draw, whatever they animate.

use super::*;
use crate::presentation::equipment::JavaGrip;
use bevy::math::{Quat, Vec3};
use render_model::{ActorRigGeometry, EntityRigId, equipment_geometry, equipment_rig_id};
use std::collections::BTreeMap;

/// Meshes by rig id, as the actor scene would register them.
type Meshes = BTreeMap<EntityRigId, ActorRigGeometry>;

/// Every catalog model under the id equipment draws it with.
fn catalog_meshes(entities: &assets::RuntimeEntityAssets) -> Meshes {
    (0..entities.geometries().len())
        .filter_map(|index| {
            let id = equipment_rig_id(index as u32);
            Some((id, equipment_geometry(entities, index, id)?))
        })
        .collect()
}

/// One stack of `identifier` drawn as its sprite or attachable.
fn item(identifier: &str) -> WornItem {
    let mut item = helmet().armor[0].take().unwrap();
    item.identifier = Arc::from(identifier);
    item.grip = assets::item::grip::builtin_item_grip(identifier);
    item.kind = HeldKind::Sprite;
    item
}

/// Draws `input` on a body whose bones all sit at the origin, and requires its reach to be finite
/// and to hold every drawn vertex. Returns how many layers drew.
fn assert_reach_holds(
    runtime: &mut EquipmentRuntime,
    meshes: &mut Meshes,
    input: &ActorEquipmentInput,
    flags: u64,
    use_ticks: u32,
) -> usize {
    let body = player_body(runtime);
    let mut owner = owner();
    owner.metadata.insert(0, ActorMetadataValue::Flags(flags));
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
    let mut rig = owner_rig(&owner, &names, 1);
    rig.hand[1].use_ticks = use_ticks;
    let reach = runtime.reach(input, &rig);
    assert!(reach.is_finite(), "built-in equipment has a known reach");
    let drawn = runtime
        .layers_for(
            &body,
            input,
            Some(EquipmentAnimation {
                owner: &owner,
                rig: &rig,
                frame_alpha: 1.0,
                delta_seconds: simulation_clock::TICK_DURATION.as_secs_f32(),
            }),
        )
        .to_vec();
    for geometry in runtime.take_pending_geometries() {
        meshes.insert(geometry.id, geometry);
    }
    for layer in &drawn {
        let input = &layer.submission.input;
        let mesh = &meshes[&input.rig];
        for vertex in mesh.vertices.iter() {
            let bone = vertex.bone_index as usize;
            let pose = input.current_bones[bone];
            let scale = Vec3::from_slice(&pose.axis_scale[..3]) * pose.translation_scale[3];
            let offset =
                Vec3::from_array(vertex.position) - Vec3::from_array(mesh.bone_pivots[bone]);
            let point = Vec3::from_slice(&pose.translation_scale[..3])
                + Quat::from_array(pose.rotation) * (offset * scale);
            assert!(
                point.length() <= reach + 1e-4,
                "layer {} draws {} blocks from its bone, past the {reach} it is hidden by",
                input.identity.layer,
                point.length()
            );
        }
    }
    drawn.len()
}

#[test]
fn worn_armor_reach_holds_its_drawn_model() {
    let (entities, _) = pack_catalog(coat_pack("v.coat=0;"));
    let mut meshes = catalog_meshes(&entities);
    let (mut runtime, _) = startup_runtime(coat_pack("v.coat=0;"));
    assert_eq!(
        assert_reach_holds(&mut runtime, &mut meshes, &helmet(), 0, 0),
        1
    );
}

#[test]
fn server_pack_armor_is_measured_and_a_replaced_pack_is_measured_again() {
    let (mut runtime, _) = pack_runtime(coat_pack("v.coat=0;"));
    let owner = owner();
    let names = [Box::<str>::from("head")];
    let rig = owner_rig(&owner, &names, 1);
    let first = runtime.reach(&helmet(), &rig);
    assert!(first > 0.0 && first.is_finite());

    let mut files = coat_pack("v.coat=0;");
    let mut model: serde_json::Value = serde_json::from_slice(&files[1].1).unwrap();
    model["minecraft:geometry"][0]["bones"][0]["cubes"][0]["size"] = serde_json::json!([8, 40, 8]);
    files[1].1 = serde_json::to_vec(&model).unwrap();
    let (entities, catalog) = pack_catalog(files);
    let (_, locations) = render_model::ActorArtworkPages::default()
        .with_equipment_rasters(&EquipmentRuntime::pack_rasters(&catalog));
    runtime.set_pack_layer(Some((entities, Some(catalog), locations)));
    assert!(
        runtime.reach(&helmet(), &rig) > first,
        "the taller model must not keep the old measurement"
    );
}

/// Stack wear and frame changes preserve measurements while skeleton changes rebind them.
#[test]
fn wearers_share_reaches_across_frames_until_models_change() {
    let (mut runtime, _) = startup_runtime(coat_pack("v.coat=0;"));
    let owner = owner();
    let head = [Box::<str>::from("head")];
    let rig = owner_rig(&owner, &head, 1);
    let kit = ActorEquipmentInput {
        main: Some(item("minecraft:iron_sword")),
        ..helmet()
    };
    let first = runtime.reach(&kit, &rig);
    assert!(first > 0.0 && first.is_finite());
    assert_eq!(runtime.measured_reaches(), 2);

    let mut battered = kit.clone();
    for stack in [&mut battered.main, &mut battered.armor[0]] {
        let stack = stack.as_mut().unwrap();
        stack.identifier = Arc::from(&*stack.identifier);
        stack.damage = Some(40);
        stack.enchanted = true;
    }
    assert_eq!(runtime.reach(&battered, &rig), first);
    let body = [Box::<str>::from("body")];
    assert_eq!(
        runtime.reach(&kit, &owner_rig(&owner, &body, 1)),
        f32::INFINITY,
        "shared armor still follows each wearer's own bones"
    );
    assert_eq!(runtime.measured_reaches(), 2);

    let swapped = ActorEquipmentInput {
        armor: [Some(item("minecraft:golden_helmet")), None, None, None],
        off: kit.main.clone(),
        ..Default::default()
    };
    runtime.reach(&swapped, &rig);
    assert_eq!(
        runtime.measured_reaches(),
        4,
        "another item or hand is measured on its own"
    );
    runtime.begin_frame();
    assert_eq!(runtime.reach(&kit, &rig), first);
    assert_eq!(runtime.measured_reaches(), 4);
    runtime.set_show_custom_item_models(false);
    runtime.set_show_custom_item_models(true);
    assert_eq!(runtime.reach(&kit, &rig), first);
    assert_eq!(runtime.measured_reaches(), 6);
}

/// Checks the built-in models against the installed vanilla carriers, which no fixture replaces.
#[test]
fn installed_equipment_never_draws_past_its_reach() {
    let (Some(entities), Some(icons), Some(equipment)) = (
        super::super::local_carrier("vanilla-v1.mcbeent"),
        super::super::local_carrier("vanilla-v1.mcbeico"),
        super::super::local_carrier("vanilla-v1.mcbeeqp"),
    ) else {
        return;
    };
    let entities = Arc::new(assets::RuntimeEntityAssets::decode(&entities).unwrap());
    let mut meshes = catalog_meshes(&entities);
    let (mut runtime, _, _) = EquipmentRuntime::build(
        entities,
        Some(Arc::new(
            assets::RuntimeEquipmentCatalog::decode(&equipment).unwrap(),
        )),
        Arc::new(assets::RuntimeIconCatalog::decode(&icons).unwrap()),
        None,
        None,
        render_model::ActorArtworkPages::default(),
    );
    let mut inputs = Vec::new();
    for (identifier, authored) in [
        ("minecraft:diamond_sword", false),
        ("minecraft:ender_pearl", false),
        ("minecraft:fishing_rod", false),
        ("minecraft:bow", true),
        ("minecraft:crossbow", true),
        ("minecraft:shield", true),
        ("minecraft:trident", true),
    ] {
        let main = ActorEquipmentInput {
            main: Some(item(identifier)),
            ..Default::default()
        };
        let java = ActorEquipmentInput {
            java: Some(JavaGrip { blocking: true }),
            ..main.clone()
        };
        let off = ActorEquipmentInput {
            off: Some(item(identifier)),
            ..Default::default()
        };
        inputs.extend([(main, authored), (java, false), (off, false)]);
    }
    let wings = ActorEquipmentInput {
        armor: [None, Some(item("minecraft:elytra")), None, None],
        ..Default::default()
    };
    inputs.push((wings, true));
    // Idle, sneaking, using an item and gliding select the authored poses.
    for flags in [0, 1 << 1, 1 << 4, 1 << 32] {
        for (input, authored) in &inputs {
            for use_ticks in [0, 5, 20] {
                let drawn = assert_reach_holds(&mut runtime, &mut meshes, input, flags, use_ticks);
                assert!(
                    drawn > 0 || !authored,
                    "{input:?} must draw the built-in model its reach allows for"
                );
            }
        }
    }
}

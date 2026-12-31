//! Geometry component fields a server sends beside the identifier: UV locks and culling rules.

use assets::{
    MODEL_QUAD_FLAG_CULL_CONDITION_MASK, MODEL_QUAD_FLAG_CULL_FACE_MASK,
    MODEL_QUAD_FLAG_CULL_SAME_BLOCK, MODEL_QUAD_FLAG_CULL_SAME_LAYER, MODEL_QUAD_FLAG_FACE_MASK,
    MODEL_QUAD_FLAG_IGNORE_OPAQUE, ModelQuad,
};
use protocol::CustomUvLock;

use super::*;
use crate::{CompiledBlockOverlay, test_support::view_with_files};

/// A pack-supplied model in the engine's own namespace, inset from every block boundary.
const PLATE: &str = r#"{"format_version": "1.12.0", "minecraft:geometry": [{
    "description": {"identifier": "minecraft:geometry.plate", "texture_width": 16, "texture_height": 16},
    "bones": [
        {"name": "top", "cubes": [{"origin": [-6, 2, -6], "size": [12, 12, 12], "uv": {
            "up": {"uv": [0, 0], "uv_size": [8, 8]}, "north": {"uv": [0, 0], "uv_size": [4, 8]}}}]},
        {"name": "side", "cubes": [
            {"origin": [-6, 2, -6], "size": [1, 1, 1], "uv": {"east": {"uv": [0, 0], "uv_size": [1, 1]}}},
            {"origin": [-6, 2, -6], "size": [1, 1, 1], "uv": {"east": {"uv": [0, 0], "uv_size": [1, 1]}}}]}
    ]}]}"#;

const RULES: &str = r#"{"format_version": "1.20.60", "minecraft:block_culling_rules": {
    "description": {"identifier": "test:culling.plate"}, "rules": [
        {"geometry_part": {"bone": "top"}, "direction": "up"},
        {"geometry_part": {"bone": "top", "cube": 0, "face": "north"}, "direction": "north",
         "condition": "same_block", "cull_against_full_and_opaque": false},
        {"geometry_part": {"bone": "side", "cube": 1, "face": "east"}, "direction": "north",
         "condition": "same_culling_layer"},
        {"geometry_part": {"bone": "side", "cube": 0, "face": "east"}, "direction": "sideways"}
    ]}}"#;

/// Compiles one-state blocks drawing the plate with these geometry fields.
fn compile(states: Vec<CustomVisualComponents>) -> CompiledBlockOverlay {
    let view = view_with_files(
        PLATE.as_bytes(),
        r#"{"texture_data": {"lucky": {"textures": "textures/blocks/lucky"}}}"#,
        &[("block_culling/plate.json", RULES.as_bytes())],
    );
    let blocks = states
        .into_iter()
        .enumerate()
        .map(|(index, components)| {
            let base = CustomVisualComponents {
                geometry: Some("minecraft:geometry.plate".into()),
                materials: materials("lucky"),
                ..components
            };
            let visuals = CustomBlockVisuals {
                base,
                ..Default::default()
            };
            block(&format!("test:plate{index}"), 1, visuals)
        })
        .collect::<Vec<_>>();
    let blocks = CustomBlocks {
        blocks: blocks.into(),
        ..Default::default()
    };
    compile_block_overlay(&view, &blocks, false, None).unwrap()
}

fn turned(quarters: i32) -> Option<CustomTransformation> {
    Some(CustomTransformation {
        rotation: [0, quarters, 0],
        ..Default::default()
    })
}

fn quads(compiled: &CompiledBlockOverlay, visual: usize) -> &[ModelQuad] {
    let visual = compiled.overlay.visuals[visual];
    let template = compiled.overlay.model_templates[visual.model_template as usize];
    &compiled.overlay.model_quads[template.quad_start as usize..][..template.quad_count as usize]
}

/// The top face's UVs by position, whichever corner order they arrive in.
fn top(quads: &[ModelQuad]) -> Vec<([i16; 3], [u16; 2])> {
    let up = quads
        .iter()
        .find(|quad| quad.flags & MODEL_QUAD_FLAG_FACE_MASK == 2)
        .unwrap();
    let mut corners = up.positions.into_iter().zip(up.uvs).collect::<Vec<_>>();
    corners.sort_unstable();
    corners
}

#[test]
fn uv_lock_keeps_a_turned_top_upright_for_the_named_bones() {
    let locked = |geometry_uv_lock, quarters| CustomVisualComponents {
        geometry_uv_lock,
        transformation: turned(quarters),
        ..Default::default()
    };
    let compiled = compile(vec![
        locked(CustomUvLock::None, 0),
        locked(CustomUvLock::None, 1),
        locked(CustomUvLock::All, 1),
        locked(CustomUvLock::Bones(["top".into()].into()), 3),
        locked(CustomUvLock::Bones(["side".into()].into()), 1),
    ]);
    let upright = top(quads(&compiled, 0));
    let unlocked = top(quads(&compiled, 1));
    assert_ne!(unlocked, upright);
    assert_eq!(top(quads(&compiled, 2)), upright);
    assert_eq!(top(quads(&compiled, 3)), upright);
    assert_eq!(top(quads(&compiled, 4)), unlocked);
}

#[test]
fn culling_rules_name_their_part_direction_and_condition() {
    let culled = |layer: Option<&str>, quarters| CustomVisualComponents {
        geometry_culling: Some("test:culling.plate".into()),
        geometry_culling_layer: layer.map(Into::into),
        transformation: turned(quarters),
        ..Default::default()
    };
    let compiled = compile(vec![
        culled(Some("test:layer"), 0),
        culled(Some("test:layer"), 1),
        culled(None, 0),
        CustomVisualComponents::default(),
    ]);
    let mask = MODEL_QUAD_FLAG_CULL_FACE_MASK
        | MODEL_QUAD_FLAG_CULL_CONDITION_MASK
        | MODEL_QUAD_FLAG_IGNORE_OPAQUE;
    // Model face ids: 2 is up, 3 west and 5 north; a Y quarter turn takes north to west.
    let flags = |visual| {
        quads(&compiled, visual)
            .iter()
            .map(|quad| quad.flags & mask)
            .collect::<Vec<_>>()
    };
    let (north, west) = (5 << 4, 3 << 4);
    let own = MODEL_QUAD_FLAG_CULL_SAME_BLOCK | MODEL_QUAD_FLAG_IGNORE_OPAQUE;
    assert_eq!(
        flags(0),
        [
            2 << 4,
            north | own,
            0,
            north | MODEL_QUAD_FLAG_CULL_SAME_LAYER
        ]
    );
    assert_eq!(
        flags(1),
        [
            2 << 4,
            west | own,
            0,
            west | MODEL_QUAD_FLAG_CULL_SAME_LAYER
        ]
    );
    assert_eq!(flags(3), [0; 4]);
    let groups = &compiled.overlay.cull_groups;
    assert_eq!(groups[0][1], groups[1][1]);
    assert_ne!(groups[0][0], groups[1][0]);
    assert_eq!([groups[2][1], groups[3][1]], [0, 0]);
}

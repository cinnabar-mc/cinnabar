use assets::{MODEL_QUAD_FLAG_FACE_MASK, ModelQuad};
use protocol::CustomUvLock;
use serde_json::json;

use super::*;
use crate::CompiledBlockOverlay;

/// A plate with independent texture regions on two bones.
fn compile(uv_start: u32, uv_height: i32, states: &[(CustomUvLock, i32)]) -> CompiledBlockOverlay {
    let geometry = json!({
        "format_version": "1.12.0",
        "minecraft:geometry": [{
            "description": {"identifier": "geometry.uv_plate", "texture_width": 16, "texture_height": 16},
            "bones": [
                {"name": "top", "cubes": [{
                    "origin": [-6, 2, -6], "size": [12, 12, 12],
                    "uv": {"up": {"uv": [uv_start, 0], "uv_size": [8, uv_height]}}
                }]},
                {"name": "side", "cubes": [{
                    "origin": [-6, 2, -6], "size": [1, 1, 1],
                    "uv": {"east": {"uv": [0, 0], "uv_size": [2, 1]}}
                }]}
            ]
        }]
    });
    let view = view_with_geometry(geometry.to_string().as_bytes());
    let blocks = states
        .iter()
        .enumerate()
        .map(|(index, (lock, quarters))| {
            block(
                &format!("test:plate{index}"),
                1,
                CustomBlockVisuals {
                    base: CustomVisualComponents {
                        geometry: Some("geometry.uv_plate".into()),
                        materials: materials("lucky"),
                        geometry_uv_lock: lock.clone(),
                        ..turn(*quarters)
                    },
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>();
    let blocks = CustomBlocks {
        blocks: blocks.into(),
        ..Default::default()
    };
    compile_block_overlay(&view, &blocks, false, None).expect("overlay")
}

fn top(compiled: &CompiledBlockOverlay, visual: usize) -> ModelQuad {
    let visual = compiled.overlay.visuals[visual];
    let template = compiled.overlay.model_templates[visual.model_template as usize];
    let start = template.quad_start as usize;
    compiled.overlay.model_quads[start..][..template.quad_count as usize]
        .iter()
        .copied()
        .find(|quad| quad.flags & MODEL_QUAD_FLAG_FACE_MASK == 2)
        .expect("top quad")
}

#[test]
fn a_named_bone_keeps_its_texture_orientation() {
    let compiled = compile(
        0,
        8,
        &[
            (CustomUvLock::None, 0),
            (CustomUvLock::None, 1),
            (CustomUvLock::All, 1),
            (CustomUvLock::Bones(["top".into()].into()), 3),
            (CustomUvLock::Bones(["side".into()].into()), 1),
        ],
    );
    let oriented_corners = |visual| {
        let quad = top(&compiled, visual);
        let mut corners = quad.positions.into_iter().zip(quad.uvs).collect::<Vec<_>>();
        corners.sort_unstable();
        corners
    };
    let upright = oriented_corners(0);
    let unlocked = oriented_corners(1);
    assert_ne!(unlocked, upright);
    assert_eq!(oriented_corners(2), upright);
    assert_eq!(oriented_corners(3), upright);
    assert_eq!(oriented_corners(4), unlocked);
}

#[test]
fn rotation_preserves_a_wrapped_uv_rectangle() {
    let states = [(CustomUvLock::All, 1)];
    let wrapped = top(&compile(16, 4, &states), 0);
    // The turn maps the four corners to (4,-8), (0,-8), (0,0), and (4,0).
    // Moving them all down by 16 texels preserves the interpolation at the seam.
    assert_eq!(
        std::array::from_fn(|corner| (wrapped.positions[corner], wrapped.uvs[corner])),
        [
            ([32, 224, 224], [1024, 2048]),
            ([224, 224, 224], [0, 2048]),
            ([224, 224, 32], [0, 4096]),
            ([32, 224, 32], [1024, 4096]),
        ]
    );
}

#[test]
fn mirrored_uv_rectangles_keep_their_orientation_on_both_quarter_turns() {
    let states = [(CustomUvLock::All, 1), (CustomUvLock::All, 3)];
    let compiled = compile(0, -4, &states);
    // Mirroring V reverses the turn in texture space while keeping the vertex turn.
    assert_eq!(
        top(&compiled, 0).uvs,
        [[5120, 2048], [4096, 2048], [4096, 0], [5120, 0]]
    );
    assert_eq!(
        top(&compiled, 1).uvs,
        [[3072, 2048], [4096, 2048], [4096, 4096], [3072, 4096]]
    );
}

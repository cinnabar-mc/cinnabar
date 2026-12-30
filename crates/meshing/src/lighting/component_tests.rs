use assets::{BlockOverlay, MATERIAL_FLAG_NORMAL_DIMMING, Material, ModelQuad, ModelTemplate};

use super::super::{TemplateLighting, bake_template};
use super::*;

const BLOCK: [i32; 3] = [4, 5, 6];

/// Cells whose solidity and light depend on their offset from the lit block.
struct Scene {
    smooth: bool,
    solid: fn([i32; 3]) -> bool,
    light: fn([i32; 3]) -> [u8; 2],
}

impl Scene {
    fn new(solid: fn([i32; 3]) -> bool, light: fn([i32; 3]) -> [u8; 2]) -> Self {
        Self {
            smooth: true,
            solid,
            light,
        }
    }
}

fn from_block(coordinate: [i32; 3]) -> [i32; 3] {
    std::array::from_fn(|axis| coordinate[axis] - BLOCK[axis])
}

impl LightingInputs for Scene {
    fn smooth_lighting(&self) -> bool {
        self.smooth
    }

    fn occludes(&self, coordinate: [i32; 3]) -> bool {
        (self.solid)(from_block(coordinate))
    }

    fn sample(&self, coordinate: [i32; 3]) -> MeshLightSample {
        let [block, sky] = (self.light)(from_block(coordinate));
        MeshLightSample::try_new(block, sky).unwrap()
    }
}

/// Block light that rises by 4 a cell towards the east, under full sky light.
fn light_rising_east([x, _, _]: [i32; 3]) -> [u8; 2] {
    [(8 + 4 * x) as u8, 15]
}

fn wall_to_the_west([x, _, _]: [i32; 3]) -> bool {
    x < 0
}

/// An upward face at height `y`, wound north-west, south-west, south-east, north-east.
fn top_face(y: i16, [west, east]: [i16; 2], [north, south]: [i16; 2]) -> [[i16; 3]; 4] {
    [
        [west, y, north],
        [west, y, south],
        [east, y, south],
        [east, y, north],
    ]
}

/// Block light, sky light and darkness of each corner of one face, baked through a template as
/// a component block's model is.
fn bake(inputs: &Scene, positions: [[i16; 3]; 4], flags: u32, emitting: bool) -> [[u16; 3]; 4] {
    let base = assets::RuntimeAssets::diagnostic();
    let template = base.model_templates().len() as u32;
    let overlay = BlockOverlay {
        materials: vec![Material {
            flags: MATERIAL_FLAG_NORMAL_DIMMING | flags,
            ..Material::unvaried()
        }],
        model_templates: vec![ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }],
        model_quads: vec![ModelQuad {
            positions,
            uvs: [[0; 2]; 4],
            material: 0,
            flags: assets::BlockFace::Up.model_quad_face_id(),
        }],
        base_texture_pages: base.texture_pages().len() as u32,
        ..Default::default()
    };
    let assets = base.with_block_overlay(1, &overlay).unwrap();
    let mut baked = Vec::new();
    assert!(bake_template(
        inputs,
        &assets,
        BLOCK,
        template,
        0,
        1,
        TemplateLighting::Authored(emitting),
        &mut baked
    ));
    baked[0]
        .samples()
        .map(|sample| [sample & 15, sample >> 4 & 15, sample >> 8])
}

// A face inside one quarter of its block still shades across its corners.
#[test]
fn small_faces_grade_across_their_own_corners() {
    let scene = Scene::new(wall_to_the_west, light_rising_east);
    let corners = bake(&scene, top_face(128, [16, 112], [96, 160]), 0, false);
    assert_eq!(
        corners,
        [[8, 15, 111], [8, 15, 111], [9, 15, 58], [9, 15, 58]]
    );
}

// Whole faces keep the ordinary four-cell occlusion, and average light over the open cells.
#[test]
fn whole_faces_average_the_four_cells_at_each_corner() {
    let whole = top_face(256, [0, 256], [0, 256]);
    let open = Scene::new(|_| false, light_rising_east);
    assert_eq!(
        bake(&open, whole, 0, false),
        [[6, 15, 0], [6, 15, 0], [10, 15, 0], [10, 15, 0]]
    );
    // Walls on both sides of a corner hide the cell behind them.
    let cornered = Scene::new(|[x, _, z]| x < 0 || z < 0, light_rising_east);
    assert_eq!(
        bake(&cornered, whole, 0, false),
        [[8, 15, 136], [8, 15, 102], [10, 15, 0], [10, 15, 102]]
    );
}

// Without occlusion, or past the largest smooth size, one light fills the face.
#[test]
fn unoccluded_and_oversized_faces_take_the_brightest_cell_along_their_normal() {
    let above = Scene::new(
        wall_to_the_west,
        |[_, y, _]| if y == 1 { [5, 3] } else { [9, 1] },
    );
    let whole = top_face(256, [0, 256], [0, 256]);
    assert_eq!(
        bake(&above, whole, MATERIAL_FLAG_DISABLE_AO, false),
        [[9, 3, 0]; 4]
    );
    let oversized = top_face(256, [0, 400], [0, 400]);
    assert_eq!(bake(&above, oversized, 0, false), [[9, 3, 0]; 4]);
}

// The emitting flag shares its bit with darkness, so an emitter must not darken itself.
#[test]
fn emitting_blocks_carry_no_flag_with_smooth_lighting_on_or_off() {
    let mut scene = Scene::new(|_| false, |_| [7, 15]);
    for smooth in [true, false] {
        scene.smooth = smooth;
        let corners = bake(&scene, top_face(128, [16, 112], [96, 160]), 0, true);
        assert_eq!(corners, [[7, 15, 0]; 4], "smooth={smooth}");
    }
}

// Faces on one sample cell share its surroundings; a face elsewhere must gather its own.
#[test]
fn kept_surroundings_follow_the_sample_cell() {
    let scene = Scene::new(wall_to_the_west, light_rising_east);
    let faces = [
        top_face(128, [16, 112], [96, 160]),
        top_face(64, [128, 240], [16, 80]),
        top_face(256, [0, 256], [0, 256]),
        top_face(128, [16, 112], [96, 160]),
    ];
    let mut kept = None;
    for face in faces {
        assert_eq!(
            bake_quad(&scene, BLOCK, face, 0, &mut kept),
            bake_quad(&scene, BLOCK, face, 0, &mut None)
        );
    }
}

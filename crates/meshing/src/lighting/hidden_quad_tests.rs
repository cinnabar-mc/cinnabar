use std::cell::RefCell;

use assets::{BlockOverlay, MODEL_QUAD_FLAG_INHERITED_SHADE, ModelTemplate};

use super::*;

const BLOCK: [i32; 3] = [4, 5, 6];
const FACELESS_QUAD: usize = 6;

/// Light and occlusion that differ from cell to cell, recording every cell a bake reads.
struct VariedInputs {
    smooth: bool,
    reads: RefCell<Vec<[i32; 3]>>,
}

impl VariedInputs {
    fn new(smooth: bool) -> Self {
        Self {
            smooth,
            reads: RefCell::default(),
        }
    }
}

impl LightingInputs for VariedInputs {
    fn smooth_lighting(&self) -> bool {
        self.smooth
    }

    fn occludes(&self, [x, y, z]: [i32; 3]) -> bool {
        self.reads.borrow_mut().push([x, y, z]);
        (x * 5 + y * 3 + z * 7).rem_euclid(4) == 0
    }

    fn sample(&self, [x, y, z]: [i32; 3]) -> MeshLightSample {
        self.reads.borrow_mut().push([x, y, z]);
        MeshLightSample::try_new(
            (x * 3 + y * 5 + z).rem_euclid(16) as u8,
            (x + y * 7 + z * 11).rem_euclid(16) as u8,
        )
        .unwrap()
    }
}

/// A full cuboid, a faceless quad, an inset cuboid and the two detail quads that inherit its
/// shade.
fn quads() -> Vec<ModelQuad> {
    let faces = [
        (Face::NegativeX, 3),
        (Face::PositiveX, 4),
        (Face::NegativeY, 1),
        (Face::PositiveY, 2),
        (Face::NegativeZ, 5),
        (Face::PositiveZ, 6),
    ];
    let quad = |positions, flags| ModelQuad {
        positions,
        uvs: [[0; 2]; 4],
        material: 0,
        flags,
    };
    let full = faces.map(|(face, id)| quad(cube_face_positions(face), id));
    let inset = faces[2..].iter().map(|&(face, id)| {
        quad(
            cube_face_positions(face).map(|corner| corner.map(|axis| 64 + axis / 2)),
            id,
        )
    });
    full.into_iter()
        .chain([quad([[128, 0, 128]; 4], 0)])
        .chain(inset)
        .chain([quad([[128, 0, 128]; 4], MODEL_QUAD_FLAG_INHERITED_SHADE); 2])
        .collect()
}

fn template_assets(quads: &[ModelQuad]) -> (RuntimeAssets, u32) {
    let base = RuntimeAssets::diagnostic();
    let template = base.model_templates().len() as u32;
    let assets = base
        .with_block_overlay(
            1,
            &BlockOverlay {
                materials: vec![assets::Material::unvaried()],
                model_templates: vec![ModelTemplate {
                    quad_start: 0,
                    quad_count: quads.len() as u32,
                    flags: 0,
                }],
                model_quads: quads.to_vec(),
                base_texture_pages: base.texture_pages().len() as u32,
                ..Default::default()
            },
        )
        .unwrap();
    (assets, template)
}

/// The record of one quad baked on its own, before any shade is inherited.
fn bake_alone(inputs: &VariedInputs, quad: ModelQuad, rotation: u32) -> PackedQuadLighting {
    model_quad_face(quad, rotation).map_or_else(
        || lighting_at(inputs.sample(BLOCK)),
        |face| {
            bake_quad_with(
                inputs,
                BLOCK,
                face,
                quad.positions
                    .map(|position| crate::overlays::turn_model_position(position, rotation)),
                QuadLightingPath::Template,
                true,
            )
        },
    )
}

/// Under every visibility mask a drawn quad keeps the record of a bake that lights the whole
/// template, shade inherited from drawn faces included, and a hidden quad reads no cell.
#[test]
fn drawn_quads_keep_their_light_and_hidden_quads_read_none() {
    let quads = quads();
    let (assets, template) = template_assets(&quads);
    let before = lighting_at(MeshLightSample::try_new(1, 2).unwrap());
    for (smooth, rotation) in [(true, 0), (true, 1), (true, 6), (false, 0), (false, 3)] {
        let (whole, reads): (Vec<_>, Vec<_>) = quads
            .iter()
            .map(|&quad| {
                let inputs = VariedInputs::new(smooth);
                let record = bake_alone(&inputs, quad, rotation);
                (record, inputs.reads.into_inner())
            })
            .unzip();
        assert_ne!(whole[FACELESS_QUAD], PackedQuadLighting::default());
        for visible in 0..1_u32 << quads.len() {
            let mut expected = whole.clone();
            detail::inherit_detail_lighting(&quads, rotation, visible, &mut expected);
            let inputs = VariedInputs::new(smooth);
            let mut actual = vec![before];
            assert!(bake_template(
                &inputs,
                &assets,
                BLOCK,
                template,
                rotation,
                visible,
                TemplateLighting::Authored(true),
                &mut actual,
            ));
            assert_eq!(actual.len(), 1 + quads.len());
            assert_eq!(actual[0], before);
            let drawn = |index: &usize| visible & (1 << index) != 0;
            for index in (0..quads.len()).filter(drawn) {
                assert_eq!(
                    actual[1 + index],
                    expected[index],
                    "smooth={smooth} rotation={rotation} visible={visible:b} quad={index}"
                );
            }
            let expected_reads: Vec<_> = (0..quads.len())
                .filter(drawn)
                .flat_map(|index| reads[index].iter().copied())
                .collect();
            assert_eq!(inputs.reads.into_inner(), expected_reads);
        }
    }
}

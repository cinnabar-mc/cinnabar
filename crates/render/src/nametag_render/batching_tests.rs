//! Draw counts and record order of label batches.

use super::*;

fn batches_of(records: &[NametagRecord]) -> Vec<NametagBatch> {
    let mut batches = Vec::new();
    record_batches(records, &mut batches);
    batches
}

/// Ordinary one-line labels share one draw however many there are; tested labels keep the
/// plate and glyph draws that differ in depth writes.
#[test]
fn a_crowd_of_ordinary_labels_collapses_to_one_draw() {
    const CROWD: usize = 128;
    let crowd = |depth_tested| {
        let plate = NametagRecord {
            depth_tested,
            ..default()
        };
        [plate, NametagRecord { text: 1, ..plate }].repeat(CROWD)
    };
    let ranges = |records: &[NametagRecord]| {
        batches_of(records)
            .into_iter()
            .map(|batch| batch.records)
            .collect::<Vec<_>>()
    };
    let whole = 0..2 * CROWD as u32;
    assert_eq!(ranges(&crowd(0)), std::slice::from_ref(&whole));
    assert_eq!(
        ranges(&crowd(1)),
        whole.map(|index| index..index + 1).collect::<Vec<_>>()
    );
}

/// Every record's depth state is prewarmed.
#[test]
fn prewarmed_depth_states_cover_every_record_kind() {
    for depth_tested in [0, 1] {
        for text in [0, 1, render_model::NAMETAG_ANNOTATION_TEXT] {
            let record = NametagRecord {
                depth_tested,
                text,
                ..default()
            };
            assert!(NametagDepth::ALL.contains(&NametagDepth::of(&record)));
        }
    }
}

/// Overlapping translucent labels rasterize as if each record were drawn alone, in order.
#[test]
fn batched_labels_match_one_draw_per_record() {
    use crate::gpu_snapshot::{Draw, Gpu, RasterState};
    use bevy::math::{Mat4, Vec3};
    let Some(gpu) = Gpu::for_fixture("batched nametag labels") else {
        return;
    };
    let source = shader::from_wesl(include_str!("../nametag.wesl"), "batched label fixture");
    let source = crate::shader_source::standalone(source.source.as_str(), &["NAMETAG_GAMMA_BLEND"]);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("unused flat-quad atlas"),
        size: Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::TEXTURE_BINDING,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let atlas = texture.create_view(&default());
    let sampler = gpu.device.create_sampler(&default());
    let clock = gpu.buffer(&[0.75, 1.0], BufferUsages::UNIFORM);
    let uniform = gpu.buffer(
        &crate::gpu_snapshot::view(Mat4::IDENTITY, Vec3::ZERO),
        BufferUsages::UNIFORM,
    );
    // Labels 2 and 5 are tested; label 5 sits behind label 2 to exercise its depth writes.
    let records = (0..8_u32)
        .flat_map(|label| {
            let tint = label as f32 / 8.;
            let plate = NametagRecord {
                anchor: [tint - 0.5, 0.3 - tint * 0.6, 0.9 - tint * 0.8],
                rect: [-14., -8., 14., 8.],
                uv: [0., 0., -1., -1.],
                color: [tint, 0.2, 1. - tint, 0.25],
                depth_tested: u32::from(label % 3 == 2),
                ..default()
            };
            let glyph = NametagRecord {
                rect: [-10., -5., 10., 5.],
                color: [1. - tint, 1., tint, 0.7],
                text: 1,
                ..plate
            };
            [plate, glyph]
        })
        .collect::<Vec<_>>();
    let render = |records: &[NametagRecord], ranges: Vec<Range<u32>>, instance: u32| {
        let buffer = gpu.buffer(bytemuck::cast_slice(records), BufferUsages::STORAGE);
        let bindings = [
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&atlas),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: clock.as_entire_binding(),
            },
        ];
        let mut state = RasterState::default();
        state
            .instance_ranges
            .resize(ranges.len(), instance..instance + 1);
        let draws = ranges
            .into_iter()
            .map(|range| {
                let first = &records[range.start as usize];
                let tested = first.depth_tested != 0;
                state.depth_compares.push(if tested {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::Always
                });
                Draw {
                    fragment: "nametag_fragment",
                    vertices: range.start * 6..range.end * 6,
                    bindings: &bindings,
                    blend: Some(NAMETAG_BLEND),
                    write_depth: tested && first.text != 0,
                }
            })
            .collect::<Vec<_>>();
        gpu.render_with_state(&source, "nametag_vertex", &draws, state)
    };
    let batches = batches_of(&records);
    assert!(batches.len() < records.len());
    let batched = render(
        &records,
        batches.into_iter().map(|batch| batch.records).collect(),
        0,
    );
    let separate = render(
        &records,
        (0..records.len() as u32)
            .map(|index| index..index + 1)
            .collect(),
        0,
    );
    assert!(
        separate
            .as_chunks::<4>()
            .0
            .iter()
            .any(|pixel| *pixel != separate[..4]),
        "the labels are visible"
    );
    assert!(batched == separate, "batching changed label pixels");

    // A stale glyph in the second depth batch must use the plate's precise moving transform.
    let moved = [records[4], records[5]].map(|record| NametagRecord {
        anchor: [0.25, -0.25, 0.7],
        anchor_motion: [0.25, -0.125, 0., 0.25],
        anchor_remainder: [0.0625, 0.03125, 0.],
        facing: NametagRecord::billboard_facing(Vec3::new(0.2, 0.1, -1.)),
        ..record
    });
    let resident = [moved[0], records[5]];
    assert!(transform_only(&resident, &moved));
    let reference = render(&moved, vec![0..1, 1..2], 0);
    let sampled = moved.map(|record| NametagRecord {
        anchor: [0.375, -0.3125, 0.7],
        anchor_motion: [0.; 4],
        ..record
    });
    assert!(render(&sampled, vec![0..1, 1..2], 0) == reference);
    assert!(render(&resident, vec![0..1, 1..2], 0) != reference);
    assert!(render(&resident, vec![0..1, 1..2], 1) == reference);
}

#[test]
fn records_batch_only_adjacent_identical_depth_states() {
    let plate = NametagRecord::default();
    let glyph = NametagRecord { text: 1, ..plate };
    let tested_plate = NametagRecord {
        depth_tested: 1,
        ..plate
    };
    let tested_glyph = NametagRecord {
        depth_tested: 1,
        ..glyph
    };
    let batches = batches_of(&[plate, glyph, glyph, tested_plate, tested_glyph]);
    assert_eq!(
        batches,
        [
            NametagBatch {
                records: 0..3,
                depth: NametagDepth::Through
            },
            NametagBatch {
                records: 3..4,
                depth: NametagDepth::TestedPlate
            },
            NametagBatch {
                records: 4..5,
                depth: NametagDepth::TestedText
            },
        ]
    );
}

#[test]
fn complete_labels_keep_their_interleaved_depth_passes_in_draw_order() {
    let plate = NametagRecord::default();
    let dim = NametagRecord { text: 1, ..plate };
    let full = NametagRecord {
        depth_tested: 1,
        ..dim
    };
    let batches = batches_of(&[plate, dim, full, plate, dim, full]);
    assert_eq!(
        batches.iter().map(|batch| batch.depth).collect::<Vec<_>>(),
        [
            NametagDepth::Through,
            NametagDepth::TestedText,
            NametagDepth::Through,
            NametagDepth::TestedText
        ]
    );
    assert_eq!(
        batches
            .into_iter()
            .flat_map(|batch| batch.records)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5]
    );
}

#[test]
fn multiline_material_batches_visit_every_record_once_in_the_sorted_phase() {
    let plate = NametagRecord::default();
    let glyph = NametagRecord { text: 1, ..plate };
    let mut records = [
        plate, glyph, glyph, plate, glyph, plate, glyph, glyph, glyph,
    ];
    for record in &mut records[5..] {
        record.depth_tested = 1;
    }
    let batches = batches_of(&records);
    let mut phase_index = 0;
    let mut visited = Vec::new();
    while phase_index < batches.len() {
        let phase = phase_batch_range(phase_index);
        visited.extend(batches[phase.start as usize].records.clone());
        // SortedRenderPhase::render_range advances by the phase batch length.
        phase_index += phase.len();
    }
    assert_eq!(visited, (0..records.len() as u32).collect::<Vec<_>>());
}

use super::*;
use render_model::NAMETAG_BLOCKS_PER_FONT_PIXEL;

fn batches_of(records: &[NametagRecord]) -> Vec<NametagBatch> {
    let mut batches = Vec::new();
    record_batches(records, &mut batches);
    batches
}

#[test]
fn records_reupload_on_the_first_frame_and_each_scene_change_only() {
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::{IntoSystem, System};
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut world = World::new();
    world.insert_resource(RenderDevice::from(device));
    world.insert_resource(RenderQueue::new(queue));
    let plate = NametagRecord::default();
    let glyph = NametagRecord { text: 1, ..plate };
    world.insert_resource(NametagSceneResource(
        render_model::NametagScene {
            records: vec![plate, glyph],
            ..default()
        }
        .into(),
    ));
    world.run_system_once(init_nametag_gpu).unwrap();
    let mut system = IntoSystem::into_system(prepare_nametags);
    system.initialize(&mut world);
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 2);
    assert_eq!(world.resource::<NametagGpu>().batches.len(), 2);

    // An unchanged scene leaves the uploaded state alone.
    world.resource_mut::<NametagGpu>().total = 0;
    system.run((), &mut world).unwrap();
    assert_eq!(world.resource::<NametagGpu>().total, 0);

    world.resource_mut::<NametagSceneResource>().records = vec![glyph];
    system.run((), &mut world).unwrap();
    let gpu = world.resource::<NametagGpu>();
    assert_eq!(gpu.total, 1);
    assert_eq!(
        gpu.batches,
        [NametagBatch {
            records: 0..1,
            depth_tested: false,
            text: true
        }]
    );
}

// Storage layout and shared geometry, with no glyph-to-plate separation.
#[test]
fn shader_mirrors_the_record_layout_scale_and_lift() {
    let source = include_str!("../nametag.wesl");
    assert_eq!(std::mem::size_of::<NametagRecord>(), 80);
    assert!(source.contains("BLOCKS_PER_FONT_PIXEL: f32 = NAMETAG_SCALE_VALUE;"));
    assert!(source.contains("record.line_lift"));
    assert!(!source.contains("TEXT_LIFT_BLOCKS"));
}

#[test]
fn records_batch_only_adjacent_identical_native_material_modes() {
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
                records: 0..1,
                depth_tested: false,
                text: false
            },
            NametagBatch {
                records: 1..3,
                depth_tested: false,
                text: true
            },
            NametagBatch {
                records: 3..4,
                depth_tested: true,
                text: false
            },
            NametagBatch {
                records: 4..5,
                depth_tested: true,
                text: true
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
        batches
            .iter()
            .map(|batch| (batch.depth_tested, batch.text))
            .collect::<Vec<_>>(),
        [
            (false, false),
            (false, true),
            (true, true),
            (false, false),
            (false, true),
            (true, true)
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

#[test]
fn encoded_blending_selects_the_matching_attachment_and_shader() {
    for hdr in [false, true] {
        for msaa in [Msaa::Off, Msaa::Sample4] {
            for enhanced in [false, true] {
                let gamma_blend =
                    crate::chunk::transparent::gamma_pass::admitted(hdr, msaa, enhanced);
                for text in [false, true] {
                    let mut descriptor = RenderPipelineDescriptor {
                        fragment: Some(FragmentState {
                            targets: vec![Some(ColorTargetState {
                                format: render_scene::SCENE_COLOR_FORMAT,
                                blend: Some(BlendState::ALPHA_BLENDING),
                                write_mask: ColorWrites::ALL,
                            })],
                            ..default()
                        }),
                        depth_stencil: Some(DepthStencilState {
                            format: CORE_3D_DEPTH_FORMAT,
                            depth_write_enabled: Some(false),
                            depth_compare: Some(CompareFunction::Always),
                            stencil: default(),
                            bias: default(),
                        }),
                        ..default()
                    };
                    NametagPipelineSpecializer
                        .specialize(
                            NametagPipelineKey {
                                msaa,
                                hdr,
                                gamma_blend,
                                depth_tested: false,
                                text,
                            },
                            &mut descriptor,
                        )
                        .unwrap();
                    let fragment = descriptor.fragment.unwrap();
                    let target = fragment.targets[0].as_ref().unwrap();
                    let base = if hdr {
                        render_scene::SCENE_HDR_FORMAT
                    } else {
                        render_scene::SCENE_COLOR_FORMAT
                    };
                    assert_eq!(
                        target.format,
                        if gamma_blend {
                            base.remove_srgb_suffix()
                        } else {
                            base
                        }
                    );
                    assert_eq!(target.blend, Some(NAMETAG_BLEND));
                    assert_eq!(
                        fragment.shader_defs.contains(&"NAMETAG_GAMMA_BLEND".into()),
                        gamma_blend
                    );
                }
            }
        }
    }
}

#[test]
fn java_label_passes_write_depth_only_for_tested_text_without_bias() {
    for msaa in [Msaa::Off, Msaa::Sample2, Msaa::Sample4, Msaa::Sample8] {
        for depth_tested in [false, true] {
            for text in [false, true] {
                let mut descriptor = RenderPipelineDescriptor {
                    fragment: Some(FragmentState {
                        targets: vec![Some(ColorTargetState {
                            format: render_scene::SCENE_COLOR_FORMAT,
                            blend: Some(BlendState::ALPHA_BLENDING),
                            write_mask: ColorWrites::ALL,
                        })],
                        ..default()
                    }),
                    depth_stencil: Some(DepthStencilState {
                        format: CORE_3D_DEPTH_FORMAT,
                        depth_write_enabled: Some(false),
                        depth_compare: Some(CompareFunction::Always),
                        stencil: default(),
                        bias: default(),
                    }),
                    ..default()
                };
                NametagPipelineSpecializer
                    .specialize(
                        NametagPipelineKey {
                            msaa,
                            hdr: false,
                            gamma_blend: false,
                            depth_tested,
                            text,
                        },
                        &mut descriptor,
                    )
                    .unwrap();
                let depth = descriptor.depth_stencil.unwrap();
                assert_eq!(depth.depth_write_enabled, Some(text && depth_tested));
                assert_eq!(
                    depth.depth_compare,
                    Some(if depth_tested {
                        CompareFunction::GreaterEqual
                    } else {
                        CompareFunction::Always
                    })
                );
                assert_eq!(depth.bias.constant, 0);
                assert_eq!(depth.bias.slope_scale, 0.0);
                assert_eq!(depth.bias.clamp, 0.0);
            }
        }
    }
}

#[test]
fn screen_alignment_keeps_world_scale_anchor_and_multiline_lift() {
    use bevy::math::{EulerRot, Quat, Vec3};
    let record = NametagRecord {
        anchor: [1.0, 2.5, -5.0],
        rect: [0.0, 0.0, 1.0, 1.0],
        ..default()
    };
    for rotation in [
        Quat::IDENTITY,
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.3),
    ] {
        let corners = record
            .world_corners(rotation)
            .unwrap()
            .map(Vec3::from_array);
        assert_eq!(corners[0].to_array(), record.anchor);
        assert!(((corners[1] - corners[0]).length() - NAMETAG_BLOCKS_PER_FONT_PIXEL).abs() < 1e-6);
        assert!(((corners[3] - corners[0]).length() - NAMETAG_BLOCKS_PER_FONT_PIXEL).abs() < 1e-6);
        let lifted = NametagRecord {
            line_lift: 0.25,
            ..record
        }
        .world_corners(rotation)
        .unwrap()
        .map(Vec3::from_array);
        for (single, multi) in corners.into_iter().zip(lifted) {
            assert!((multi - single - Vec3::Y * 0.25).length() < 1e-6);
        }
    }
}

/// Mirrors the shader's view-uniform columns without the CPU's quaternion rotation.
fn shader_world_corners(
    record: &NametagRecord,
    world_from_view: bevy::math::Mat4,
) -> [bevy::math::Vec3; 4] {
    use bevy::math::Vec3;
    let anchor = Vec3::from_array(record.anchor);
    let right = world_from_view.x_axis.truncate().normalize();
    let up = world_from_view.y_axis.truncate().normalize();
    let [x0, y0, x1, y1] = record.rect;
    [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|[x, y]| {
        anchor + Vec3::Y * record.line_lift + (right * x - up * y) * NAMETAG_BLOCKS_PER_FONT_PIXEL
    })
}

#[test]
fn cpu_screen_alignment_matches_the_shader_for_camera_rotations_and_tag_positions() {
    use bevy::math::{EulerRot, Mat4, Quat, Vec3};
    let record = NametagRecord {
        anchor: [1.0, 2.5, -5.0],
        rect: [-21.0, -1.0, 21.0, 9.0],
        line_lift: 0.25,
        ..default()
    };
    for rotation in [
        Quat::IDENTITY,
        Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
        Quat::from_rotation_y(std::f32::consts::PI),
        Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
        Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2),
        Quat::from_euler(EulerRot::YXZ, 0.7, -0.4, 0.3),
        Quat::from_euler(EulerRot::YXZ, -2.1, 1.2, -0.6),
    ] {
        for eye in [Vec3::ZERO, Vec3::new(3.0, 2.0, -1.0)] {
            for scale in [Vec3::ONE, Vec3::new(2.0, 3.0, 4.0)] {
                let world_from_view = Mat4::from_scale_rotation_translation(scale, rotation, eye);
                for offset in [
                    Vec3::ZERO,
                    Vec3::new(0.0, 0.0, -5.0),
                    Vec3::new(4.75, 0.0, -5.0),
                    Vec3::new(-4.75, 4.75, -5.0),
                    Vec3::new(4.75, -4.75, -5.0),
                ] {
                    let tag = NametagRecord {
                        anchor: (eye + rotation * offset).to_array(),
                        ..record
                    };
                    let cpu = tag.world_corners(rotation).unwrap().map(Vec3::from_array);
                    for (cpu, shader) in cpu
                        .into_iter()
                        .zip(shader_world_corners(&tag, world_from_view))
                    {
                        assert!(
                            (cpu - shader).length() < 1e-6,
                            "rotation {rotation:?}, eye {eye:?}, scale {scale:?}, offset {offset:?}: CPU {cpu:?}, shader {shader:?}"
                        );
                    }
                }
            }
        }
    }
}

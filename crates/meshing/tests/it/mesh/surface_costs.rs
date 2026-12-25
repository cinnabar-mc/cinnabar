/// The Connected Glass policy: an edge or corner tile shows where the glass outline passes it.
fn connected_glass_clauses() -> Vec<meshing::surface::CoverageClause> {
    use meshing::surface::{CoverageClause, NeighbourCondition};
    let mut clauses = Vec::new();
    for v in 0..3i8 {
        for u in 0..3i8 {
            if u == 1 && v == 1 {
                continue;
            }
            let (du, dv) = (u - 1, v - 1);
            let offsets: Vec<[i8; 3]> = if du == 0 {
                vec![[0, dv, 0]]
            } else if dv == 0 {
                vec![[du, 0, 0]]
            } else {
                vec![[du, 0, 0], [0, dv, 0], [du, dv, 0]]
            };
            for offset in offsets {
                for condition in [
                    NeighbourCondition {
                        offset,
                        present: false,
                    },
                    NeighbourCondition {
                        offset: [offset[0], offset[1], 1],
                        present: true,
                    },
                ] {
                    clauses.push(CoverageClause {
                        tiles: 1 << (u + v * 3),
                        conditions: vec![
                            NeighbourCondition {
                                offset: [0, 0, 1],
                                present: false,
                            },
                            condition,
                        ],
                    });
                }
            }
        }
    }
    clauses
}

#[test]
#[ignore = "benchmark: offline connected surface timing"]
fn connected_surface_mesh_timing() {
    let fixture = compiled_stained_glass_fixture();
    let clauses = connected_glass_clauses();
    let mut states = vec![fixture.clear, fixture.red, fixture.blue];
    states.extend(1_000_000..1_000_014);
    let rules: Vec<_> = states
        .iter()
        .map(|&state| meshing::surface::SurfaceRule {
            states: vec![state],
            border: 16,
            clauses: clauses.clone(),
        })
        .collect();
    type Shape = fn(u8, u8, u8) -> bool;
    let shapes: [(&str, Shape); 6] = [
        ("solid", |_, _, _| true),
        ("wall", |_, _, z| z == 8),
        ("floor", |_, y, _| y == 8),
        ("hollow", |x, y, z| {
            [x, y, z].iter().any(|&v| v == 2 || v == 13)
                && [x, y, z].iter().all(|v| (2..14).contains(v))
        }),
        ("sparse", |x, y, z| x % 4 == 0 && y % 4 == 0 && z % 4 == 0),
        ("checker", |x, y, z| (x + y + z) % 2 == 0),
    ];
    let air = sub_chunk(vec![packed_storage(1, &[fixture.air, fixture.cube], &[])]);
    for (glass_name, glass) in [("stained", fixture.red), ("clear", fixture.clear)] {
        for (name, shape) in shapes {
            let mut placements = Vec::new();
            for x in 0..16 {
                for y in 0..16 {
                    for z in 0..16 {
                        if shape(x, y, z) {
                            placements.push(([x, y, z], 1));
                        }
                    }
                }
            }
            let source = sub_chunk(vec![packed_storage(1, &[fixture.air, glass], &placements)]);
            let mut neighbourhood = world::MeshNeighbourhood::new(&source);
            for x in -1..=1 {
                for y in -1..=1 {
                    for z in -1..=1 {
                        if [x, y, z] != [0; 3] {
                            assert!(neighbourhood.insert([x, y, z], &air));
                        }
                    }
                }
            }
            let mut report = Vec::new();
            for rules in [&[][..], &rules[..]] {
                let mesh = || {
                    meshing::mesh_sub_chunk_in_neighbourhood_with_options(
                        &BlockClassifier::new(fixture.air),
                        &fixture.assets,
                        NetworkIdMode::Sequential,
                        &neighbourhood,
                        &meshing::lighting::FullBrightLightSampler,
                        meshing::MeshOptions {
                            surface_rules: rules,
                            ..Default::default()
                        },
                    )
                };
                let mut times: Vec<_> = (0..60)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        std::hint::black_box(mesh());
                        start.elapsed()
                    })
                    .collect();
                times.sort();
                let built = mesh();
                report.push((
                    times[30],
                    built.model_draw_refs().len(),
                    built.transparent_model_draw_refs().len(),
                ));
            }
            println!(
                "{glass_name}/{name}: blocks={} off={:?} on={:?}",
                placements.len(),
                report[0],
                report[1]
            );
        }
    }
}

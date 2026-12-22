/// Remeshing after a neighbouring block, a neighbouring section or the light changes, on one
/// worker's scratch, gives every drawn slab quad the record of a bake that lights all six.
#[test]
fn remeshed_slab_quads_keep_full_light_as_neighbours_hide_and_reveal_them() {
    let fixture = compiled_slab_fixture();
    let classifier = BlockClassifier::new(fixture.air);
    let section = |placements: &[([u8; 3], usize)]| {
        sub_chunk(vec![packed_storage(
            2,
            &[fixture.air, fixture.lower, fixture.cube],
            placements,
        )])
    };
    let slabs = [([8, 8, 8], 1), ([15, 3, 4], 1)];
    let open = section(&slabs);
    let covered = section(&[slabs[0], slabs[1], ([8, 7, 8], 2), ([7, 8, 8], 2)]);
    let empty = section(&[]);
    let wall = section(&[([0, 3, 4], 2)]);
    let dim = |[x, y, z]: [i32; 3]| {
        MeshLightSample::try_new((x + z).rem_euclid(7) as u8, (y + z).rem_euclid(9) as u8).unwrap()
    };
    let lit = |[x, y, z]: [i32; 3]| {
        MeshLightSample::try_new((x * 3 + y).rem_euclid(16) as u8, (z + y).rem_euclid(16) as u8)
            .unwrap()
    };
    let mut scratch = meshing::MeshScratch::default();
    let mut remesh = |center: &SubChunk, east: &SubChunk, bright: bool| {
        let mut neighbourhood = MeshNeighbourhood::new(center);
        assert!(neighbourhood.insert([1, 0, 0], east));
        let sampler: &dyn Fn([i32; 3]) -> MeshLightSample = if bright { &lit } else { &dim };
        let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_scratch(
            &classifier,
            &fixture.assets,
            NetworkIdMode::Sequential,
            &neighbourhood,
            &sampler,
            meshing::MeshOptions::default(),
            &mut scratch,
        );
        assert_eq!(mesh.model_refs().len(), slabs.len());
        assert_eq!(mesh.model_lighting().len(), 6 * slabs.len());
        mesh.model_refs()
            .iter()
            .map(|reference| {
                let [transform, template, base, visible] = reference.words();
                let block = [0, 4, 8].map(|shift| ((transform >> shift) & 15) as i32);
                let whole = meshing::bake_template_lighting_with_sampler(
                    &classifier,
                    &fixture.assets,
                    NetworkIdMode::Sequential,
                    &neighbourhood,
                    &sampler,
                    block,
                    template,
                    0,
                )
                .unwrap();
                for quad in (0..6).filter(|quad| visible & (1 << quad) != 0) {
                    assert_eq!(
                        mesh.model_lighting()[base as usize + quad],
                        whole[quad],
                        "block={block:?} quad={quad}"
                    );
                }
                visible
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(remesh(&open, &empty, true), [0b11_1111, 0b11_1111]);
    assert_eq!(remesh(&covered, &empty, true), [0b11_1010, 0b11_1111]);
    assert_eq!(remesh(&covered, &wall, true), [0b11_1010, 0b11_1101]);
    assert_eq!(remesh(&covered, &wall, false), [0b11_1010, 0b11_1101]);
    assert_eq!(remesh(&open, &wall, false), [0b11_1111, 0b11_1101]);
    assert_eq!(remesh(&open, &empty, false), [0b11_1111, 0b11_1111]);
}

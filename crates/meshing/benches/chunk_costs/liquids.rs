use super::*;

#[path = "../../tests/support/liquid_fixtures.rs"]
mod fixtures;

/// Surrounds a section with copies of itself between uniform layers of loaded sections.
fn sea_column<'a>(
    center: &'a SubChunk,
    above: &'a SubChunk,
    below: &'a SubChunk,
) -> MeshNeighbourhood<'a> {
    let mut neighbourhood = MeshNeighbourhood::new(center);
    for offset in MeshNeighbourhood::liquid_sample_offsets().filter(|&offset| offset != [0; 3]) {
        let neighbour = [below, center, above][(offset[1] + 1) as usize];
        assert!(neighbourhood.insert(offset, neighbour));
    }
    neighbourhood
}

/// Measures complete liquid meshing, including memo setup and the empty-section fast path.
pub(super) fn meshing_liquids(c: &mut Criterion) {
    let assets = fixtures::runtime_assets();
    let classifier = BlockClassifier::new(fixtures::AIR);
    let mut group = c.benchmark_group("meshing/liquids");
    let ocean = fixtures::scene("ocean");
    let surface = fixtures::scene("surface");
    let air = fixtures::chunk(&[fixtures::values(|_| fixtures::AIR)]);
    let isolated = fixtures::SCENES.map(|name| (name, fixtures::scene(name)));
    let isolated = isolated
        .iter()
        .map(|(name, center)| (*name, MeshNeighbourhood::new(center)));
    let loaded = [
        ("loaded_ocean", &ocean, &ocean),
        ("loaded_surface", &surface, &air),
    ]
    .map(|(name, center, above)| (name, sea_column(center, above, &ocean)));
    for (name, neighbourhood) in isolated.chain(loaded) {
        let mesh = mesh_sub_chunk_in_neighbourhood(&classifier, &assets, MODE, &neighbourhood);
        let fingerprint = mesh
            .liquid_quads()
            .iter()
            .flat_map(|quad| quad.words())
            .chain(
                mesh.liquid_lighting()
                    .iter()
                    .flat_map(|lighting| lighting.samples().map(u32::from)),
            )
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, word| {
                (hash ^ u64::from(word)).wrapping_mul(0x100_0000_01b3)
            });
        eprintln!(
            "liquid fixture {name}: {} quads, {} lighting records, fingerprint={fingerprint:016x}",
            mesh.liquid_quads().len(),
            mesh.liquid_lighting().len()
        );
        group.bench_function(name, |b| {
            b.iter(|| {
                black_box(mesh_sub_chunk_in_neighbourhood(
                    black_box(&classifier),
                    black_box(&assets),
                    MODE,
                    black_box(&neighbourhood),
                ))
            })
        });
    }
    group.finish();
}

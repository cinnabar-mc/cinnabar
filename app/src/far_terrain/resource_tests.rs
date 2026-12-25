use super::tests::{far_terrain_app, flat};
use super::*;
use far_terrain::{ColumnSummary, SurfacePalette};

/// A pack switch keeps the visit and its cached columns, and redraws them in its colours.
#[test]
fn a_pack_switch_recolours_cached_terrain_in_place() {
    const PACKS: [[u8; 3]; 2] = [[90, 140, 60], [200, 30, 70]];
    let position = ColumnPos::new(30, 0);
    let ground = ColumnSummary::decode(&flat(64).bytes).unwrap();
    let material = ground.spans(0, 0)[0].material;
    let mut app = far_terrain_app(64);
    app.update();
    app.world_mut()
        .resource_mut::<FarTerrain>()
        .cache
        .store()
        .admit(position, &ground);
    for (pack, rgb) in (1..).zip(PACKS) {
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .terrain_resource_identity = [pack; 32];
        app.world_mut().resource_mut::<FarTerrain>().fixture_palette =
            Some(SurfacePalette::fixed([(material, rgb)]));
        test_time::eventually("the column is drawn in the pack's colours", || {
            app.update();
            let far = app.world().resource::<FarTerrain>();
            far.tiles.ready_mesh(position).is_some_and(|mesh| {
                mesh.colours
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|texel| texel[..3] == rgb)
            })
        });
        let mut far = app.world_mut().resource_mut::<FarTerrain>();
        assert_eq!(
            far.cache.store().encoded(position).unwrap().hash,
            flat(64).hash
        );
    }
}

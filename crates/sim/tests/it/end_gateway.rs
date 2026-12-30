use sim::{Aabb, CollisionRegistry, CollisionWorld, PaletteWorld, Vec3};
use world::{
    BlockUpdate, ChunkKey, ChunkStore, END_DIMENSION_ID, OVERWORLD_DIMENSION_ID, SubChunkKey,
};

const AIR: u32 = 0;
const GATEWAY: u32 = 1;

/// An End gateway blocks everyone outside the End. Inside it only a mount is stopped.
#[test]
fn end_gateways_let_only_players_in_the_end_through() {
    let mut registry = CollisionRegistry::new();
    registry.register(AIR, []).unwrap();
    registry.register(GATEWAY, []).unwrap();
    assert!(registry.set_end_gateway(GATEWAY));
    for (dimension, blocks_player) in [(OVERWORLD_DIMENSION_ID, true), (END_DIMENSION_ID, false)] {
        let mut store = ChunkStore::new();
        store
            .mark_chunk_loaded(ChunkKey::new(dimension, 0, 0))
            .unwrap();
        store
            .update_block(
                SubChunkKey::new(dimension, 0, 0, 0),
                BlockUpdate::new(4, 4, 4, 0, GATEWAY),
                AIR,
            )
            .unwrap();
        let world = PaletteWorld::for_movement(&store, &registry, dimension);
        let cell = Aabb::new(Vec3::new(4.0, 4.0, 4.0), Vec3::new(5.0, 5.0, 5.0));
        let body = Aabb::new(Vec3::new(4.2, 4.0, 3.9), Vec3::new(4.8, 5.8, 4.5));
        let expected = |blocked: bool| if blocked { vec![cell] } else { Vec::new() };
        assert_eq!(
            world.collision_boxes(body).unwrap().value,
            expected(blocks_player),
            "player in dimension {dimension}"
        );
        let boat: Vec<_> = world
            .collision_boxes_for_boat(body)
            .unwrap()
            .value
            .iter()
            .map(|collider| collider.aabb)
            .collect();
        assert_eq!(boat, expected(true), "boat in dimension {dimension}");
    }
}

//! Whole publications of crowded item scenes whose artwork stays the same between frames.
use super::*;
use bevy::{ecs::system::SystemState, prelude::World};

/// Publications of each scene after the one that builds its models.
const REPEATS: usize = 8;

/// Creates one-pixel startup artwork for the first `kinds` registered items.
fn icons(kinds: usize) -> (UiPresentationRuntime, Vec<protocol::ItemRegistryEntry>) {
    let mut entries = protocol::vanilla_item_registry().to_vec();
    entries.retain(|entry| {
        entry.identifier.as_ref() != assets::gui_item::SHIELD_IDENTIFIER
            && assets::icon::dial::DIAL_STRIPS
                .iter()
                .all(|strip| strip.item != entry.identifier.as_ref())
    });
    entries.truncate(kinds);
    assert_eq!(entries.len(), kinds);
    entries.sort_by(|a, b| a.identifier.cmp(&b.identifier));
    let sprites: Vec<_> = (0..kinds)
        .map(|kind| assets::IconSprite {
            width: 1,
            height: 1,
            rgba8: Arc::from([kind as u8, (kind >> 8) as u8, 40, 255]),
        })
        .collect();
    let catalog = entries
        .iter()
        .enumerate()
        .map(|(kind, entry)| assets::IconEntry {
            identifier: entry.identifier.as_ref().into(),
            metadata: 0,
            sprite: kind as u32,
        })
        .collect::<Vec<_>>();
    let catalog = assets::RuntimeIconCatalog::decode(
        &assets::encode_icon_catalog([5; 32], &sprites, &catalog).unwrap(),
    )
    .unwrap();
    let icons = UiPresentationRuntime::with_hud_and_icons(
        ui_engine::test_support::fixture_font(),
        client_ui::test_support::fixture_hud(),
        Arc::new(catalog),
    )
    .unwrap();
    (icons, entries)
}

/// `count` framed items cycling through `entries`, each centred at its own index on every axis.
fn framed_items(
    entries: &[protocol::ItemRegistryEntry],
    count: usize,
) -> render_scene::StaticItemPlacementsResource {
    let placements = (0..count)
        .map(|index| render_model::StaticItemPlacement {
            shield_pattern: None,
            trim: None,
            allow_block_models: true,
            identifier: Arc::clone(&entries[index % entries.len()].identifier),
            metadata: 0,
            potted_block: None,
            carried_block: None,
            world_from_item: render_model::dropped_item_transform([index as f32; 3], 0.0, 0.5),
            world_from_block: None,
            light: None,
        })
        .collect();
    render_scene::StaticItemPlacementsResource(render_model::StaticItemPlacements(placements))
}

/// Spawns drop number `id`, counted from zero in spawn order.
fn drop_item(stream: &mut WorldStream, id: u64, network_id: i32, position: [f32; 3]) {
    stream
        .submit(
            id + 1,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: id as i64 + 7,
                runtime_id: id + 7,
                kind: protocol::ActorKind::Entity {
                    identifier: "minecraft:item".into(),
                },
                position,
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: protocol::NetworkItemStack {
                    network_id,
                    count: 1,
                    ..Default::default()
                },
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
}

/// Publishes `drops` dropped and `framed` framed items of `kinds` kinds, checking that repeated
/// frames neither move an instance nor rebuild a model. Returns how many instances were drawn.
fn repeated_publications(kinds: usize, drops: usize, framed: usize) -> usize {
    let (icons, entries) = icons(kinds);
    let mut stream = stream(false, 1);
    for id in 0..drops as u64 {
        let position = [(id % 16) as f32, 2.0, (id / 16) as f32];
        let network_id = entries[id as usize % kinds].network_id;
        drop_item(&mut stream, id, network_id, position);
    }
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    world.insert_resource(framed_items(&entries, framed));
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let mut publish = |world: &mut World| {
        publisher.get_mut(world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (Some(([0.0; 3], 30.0)), None),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        (scene.models_revision, scene.instances.clone())
    };
    let first = publish(&mut world);
    for _ in 0..REPEATS {
        assert_eq!(publish(&mut world), first);
    }
    first.1.len()
}

#[test]
fn repeated_frames_of_drops_and_frames_keep_the_published_scene() {
    assert_eq!(repeated_publications(16, 60, 40), 100);
}

#[test]
fn repeated_frames_past_the_atlas_limit_keep_the_published_scene() {
    let kinds = render_model::MAX_ITEM_LAYERS + 20;
    assert_eq!(
        repeated_publications(kinds, kinds, 0),
        render_model::MAX_ITEM_LAYERS - 1
    );
}

/// Turning the camera culls and reveals items without republishing the item atlas.
#[test]
fn culled_placements_draw_nothing_but_keep_their_artwork() {
    let (icons, entries) = icons(3);
    let stream = stream(false, 1);
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    world.insert_resource(framed_items(&entries, 3));
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let view = ActorCullView {
        clip_from_world: glam::Mat4::IDENTITY,
        camera_position: glam::Vec3::ZERO,
        max_distance: 100.0,
    };
    let mut publish = |culled: &[usize]| {
        let mut holders = render_scene::CulledItemPlacementsResource::default();
        holders.begin(Some(view.clip_from_world));
        for &index in culled {
            let center = index as f32;
            holders.cull(index..index + 1, [center - 1.0; 3], [center + 1.0; 3]);
        }
        world.insert_resource(holders);
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (None, Some(view)),
            Default::default(),
            (None, Default::default()),
        );
        let scene = world.resource::<DroppedItemScene>();
        let drawn: Vec<_> = scene
            .instances
            .iter()
            .map(|instance| instance.world_from_item[0][3])
            .collect();
        (drawn, scene.models_revision, Arc::clone(&scene.models))
    };
    let (all, revision, models) = publish(&[]);
    assert_eq!(all, [0.0, 1.0, 2.0]);
    for (culled, expected) in [
        (&[1][..], &[0.0, 2.0][..]),
        (&[0, 1, 2][..], &[][..]),
        (&[][..], &[0.0, 1.0, 2.0][..]),
    ] {
        let (drawn, current, resident) = publish(culled);
        assert_eq!(drawn, expected);
        assert_eq!(current, revision, "culling {culled:?} rebuilt the atlas");
        assert_eq!(resident, models);
    }
}

/// Hides only the drops past the chosen distance and brings them back with their spawn pose.
#[test]
fn entity_distance_hides_far_drops_and_restores_them_unchanged() {
    let (icons, entries) = icons(1);
    let mut stream = stream(false, 1);
    let half = render_model::ACTOR_CANDIDATE_RADIUS_BLOCKS / 2.0;
    // The last drop lies past the mob limit, where the full distance still draws drops.
    let depths = [half - 6.0, half + 6.0, half * 2.0 + 6.0];
    for (id, depth) in depths.into_iter().enumerate() {
        drop_item(
            &mut stream,
            id as u64,
            entries[0].network_id,
            [0.0, 2.0, depth],
        );
    }
    let mut world = World::new();
    world.init_resource::<DroppedItemScene>();
    let mut publisher = SystemState::<DroppedItemPublisher<'_, '_>>::new(&mut world);
    let view = ActorCullView {
        clip_from_world: glam::Mat4::IDENTITY,
        camera_position: glam::Vec3::ZERO,
        max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    };
    let mut publish = |percent, heading| {
        publisher.get_mut(&mut world).unwrap().publish(
            Some(&icons),
            Some(&stream),
            None,
            (Some(([0.0; 3], heading)), Some(view)),
            DroppedItemFrame {
                entity_distance: render_api::EntityDistance::from_percent(percent),
                ..Default::default()
            },
            (None, Default::default()),
        );
        let mut drawn = world.resource::<DroppedItemScene>().instances.to_vec();
        drawn.sort_by(|a, b| a.world_from_item[2][3].total_cmp(&b.world_from_item[2][3]));
        drawn
    };
    let full = publish(100, 30.0);
    assert_eq!(full.len(), depths.len());
    assert_eq!(publish(50, 30.0), full[..1]);
    assert_eq!(publish(100, 120.0), full);
}

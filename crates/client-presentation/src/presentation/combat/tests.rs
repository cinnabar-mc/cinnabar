//! Original synthetic actors for combat presentation contracts.
use super::*;
use chunk_pipeline::WorldStream;
use protocol::{ActorEvent, ActorSpawnEvent, ActorStatusEvent, ActorStatusKind, WorldEvent};
use std::sync::Arc;

/// Creates one ordinary player without installed artwork or a live account.
pub(crate) fn player_stream() -> WorldStream {
    actor_stream(
        2,
        protocol::ActorKind::Player {
            uuid: [1; 16],
            username: "fixture".into(),
        },
        None,
    )
}

/// Creates actor 2 without metadata, optionally replacing its body with a pack fixture.
fn actor_stream(
    local_runtime_id: u64,
    kind: protocol::ActorKind,
    pack_entities: Option<Arc<assets::RuntimeEntityAssets>>,
) -> WorldStream {
    let bootstrap = protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: local_runtime_id,
        local_player_unique_id: local_runtime_id as i64,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    };
    let mut stream = if let Some(entities) = pack_entities {
        let mut stream = WorldStream::new_with_asset_sets(
            bootstrap,
            Arc::new(assets::RuntimeAssets::diagnostic()),
            Arc::clone(&entities),
            [0.0, 64.0, 0.0],
            None,
        );
        let rig_ids = (0..entities.rig_geometries().len() as u32).collect();
        stream.set_pack_entities(Some((entities, rig_ids)));
        stream
    } else {
        WorldStream::new(bootstrap)
    };
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind,
                position: [0.0, 64.0, 0.0],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: Arc::from([]),
                attributes: Arc::from([]),
                properties: Arc::from([]),
                links: Arc::from([]),
            })),
        )
        .unwrap();
    stream
}

/// Delivers one accepted actor event in its requested sequence.
pub(crate) fn event(stream: &mut WorldStream, sequence: u64, kind: ActorStatusKind) {
    stream
        .submit(
            sequence,
            WorldEvent::Actor(ActorEvent::Status(ActorStatusEvent {
                runtime_id: 2,
                kind,
                data: 0,
            })),
        )
        .unwrap();
}

#[test]
fn overlays_remain_flat_for_positive_ticks_and_restart_on_real_damage() {
    let mut stream = player_stream();
    for profile in [CombatVisuals::Legacy112, CombatVisuals::Modern] {
        event(&mut stream, 2, ActorStatusKind::Hurt);
        let expected = overlay(stream.authority().actor(2).unwrap(), profile);
        assert_ne!(expected, 0);
        for _ in 0..BEDROCK_112.hurt_ticks {
            assert_eq!(
                overlay(stream.authority().actor(2).unwrap(), profile),
                expected
            );
            stream.advance_actor_interpolation_frame(1);
        }
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        event(&mut stream, 3, ActorStatusKind::Hurt);
        stream.advance_actor_interpolation_frame(7);
        event(&mut stream, 4, ActorStatusKind::Hurt);
        let actor = stream.authority().actor(2).unwrap();
        assert_eq!(actor.status.hurt_time, BEDROCK_112.hurt_ticks);
        assert_eq!(overlay(actor, profile), expected);
        event(&mut stream, 5, ActorStatusKind::HurtWithoutDamage);
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        event(&mut stream, 6, ActorStatusKind::Death);
        assert_eq!(
            overlay(stream.authority().actor(2).unwrap(), profile),
            expected
        );
        event(&mut stream, 7, ActorStatusKind::SpawnAlive);
        assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
        // Start a fresh session so the next profile's events are independent.
        stream = player_stream();
    }
    let mut stream = player_stream();
    event(&mut stream, 2, ActorStatusKind::Hurt);
    let actor = stream.authority().actor(2).unwrap();
    assert_eq!(
        overlay(actor, CombatVisuals::Legacy112),
        pack_overlay_rgba8(BEDROCK_112.hurt_overlay)
    );
    assert_eq!(
        overlay(actor, CombatVisuals::Modern),
        pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA])
    );
}

/// Creates a replacement body with a single controller and optional damage tint.
fn pack_body(identifier: &str, hurt: bool) -> (WorldStream, render_model::ActorArtworkPages) {
    let mut controller = serde_json::json!({
        "geometry":"Geometry.default","materials":[{"*":"Material.default"}],
        "textures":["Texture.default"],"ignore_lighting":true
    });
    if hurt {
        controller["is_hurt_color"] = serde_json::json!({"r":0,"g":0,"b":0,"a":0});
    }
    let mut texture = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([30, 40, 50, 255]))
        .write_to(&mut texture, image::ImageFormat::Png)
        .unwrap();
    let pack = pack_entity_compiler::compile_actor_pack(vec![
        ("textures/fixture.png".into(), texture.into_inner()),
        ("entity/fixture.json".into(), serde_json::to_vec(&serde_json::json!({
            "format_version": "1.10.0", "minecraft:client_entity": {"description": {
                "identifier": identifier, "materials": {"default": "entity"},
                "textures": {"default": "textures/fixture"},
                "geometry": {"default": "geometry.fixture"},
                "render_controllers": ["controller.render.fixture"]
            }}
        })).unwrap()),
        ("models/entity/fixture.geo.json".into(), br#"{
            "format_version":"1.12.0","minecraft:geometry":[{
                "description":{"identifier":"geometry.fixture","texture_width":16,"texture_height":16},
                "bones":[{"name":"body","pivot":[0,0,0],"cubes":[{"origin":[0,0,0],"size":[4,4,4],"uv":[0,0]}]}]
            }]
        }"#.to_vec()),
        ("render_controllers/fixture.json".into(), serde_json::to_vec(&serde_json::json!({
            "format_version":"1.8.0","render_controllers":{"controller.render.fixture":controller}
        })).unwrap()),
    ])
    .unwrap()
    .unwrap();
    let artwork = render_model::ActorArtworkPages::default().with_pack_artwork(
        &pack.textures,
        &pack.bindings,
        &Default::default(),
    );
    let entities = Arc::new(assets::RuntimeEntityAssets::from_compiled(pack.entities).unwrap());
    let stream = actor_stream(
        1,
        protocol::ActorKind::Entity {
            identifier: identifier.into(),
        },
        Some(entities),
    );
    (stream, artwork)
}

#[test]
fn transparent_hurt_color_cancels_the_inherited_flash_on_body_and_equipment() {
    use crate::presentation::{actors, entity_layers};

    for authored in [false, true] {
        let (mut stream, artwork) = pack_body("custom:target", authored);
        event(&mut stream, 2, ActorStatusKind::Hurt);
        stream.advance_actor_interpolation_frame(1);
        let world = stream.authority();
        let actor = world.actor(2).unwrap();
        let rig = world.actor_rig(2).unwrap();
        let body = actors::entity_rig_presentation(&rig, actor, &artwork, 1.0).unwrap();
        let mut batch = actors::select_actor_presentations(1, false, None, [body]);
        let mut frame = world.actor_render_frame(1.0);
        let sampled = frame.layers_with_skin(2).unwrap();
        let body = &batch.submissions[0];
        assert_ne!(body.overlay_rgba8, 0);
        let expected = if authored { 0 } else { body.overlay_rgba8 };
        let style = entity_layers::controller_style(body, &sampled.render, &artwork, false);
        entity_layers::apply_render_layers_cached(
            &mut batch,
            |_| Some(sampled.clone()),
            &artwork,
            &mut Default::default(),
        );
        assert_eq!(batch.submissions[0].overlay_rgba8, expected);
        assert_eq!(style.overlay_rgba8, expected);
    }
}

#[test]
fn wither_spawn_fade_reaches_pack_body_without_authored_overlay() {
    use crate::presentation::{actors, entity_layers};

    let (mut stream, artwork) = pack_body(assets::facts::VanillaEntity::Wither.identifier(), false);
    stream
        .submit(
            2,
            WorldEvent::Actor(ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                runtime_id: 2,
                dimension: 0,
                tick: 0,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: protocol_ids::ActorDataKey::InvulnerableTicks.wire_value(),
                    value: protocol::ActorMetadataValue::Short(150),
                }]),
                properties: Arc::from([]),
            })),
        )
        .unwrap();
    for (ticks, expected) in [
        (40, pack_overlay_rgba8([1.0, 1.0, 1.0, 0.7])),
        (60, pack_overlay_rgba8([1.0, 1.0, 1.0, 0.25])),
        (40, 0),
    ] {
        stream.advance_actor_interpolation_frame(ticks);
        let world = stream.authority();
        let actor = world.actor(2).unwrap();
        let rig = world.actor_rig(2).unwrap();
        let body = actors::entity_rig_presentation(&rig, actor, &artwork, 1.0).unwrap();
        let mut batch = actors::select_actor_presentations(1, false, None, [body]);
        let mut frame = world.actor_render_frame(1.0);
        let sampled = frame.layers_with_skin(2).unwrap();
        assert_eq!(sampled.render.len(), 1);
        assert!(sampled.render[0].pack);
        assert_eq!(sampled.render[0].overlay, [0.0; 4]);
        entity_layers::apply_render_layers_cached(
            &mut batch,
            |_| Some(sampled.clone()),
            &artwork,
            &mut Default::default(),
        );
        assert_eq!(batch.submissions.len(), 1);
        let body = &batch.submissions[0];
        assert_ne!(body.route, render_model::ActorRigRoute::NoDraw);
        assert!(batch.artwork.contains_key(&body.input.identity));
        assert_eq!(
            body.light,
            render_model::pack_actor_light_without_lightmap()
        );
        assert!(body.material.allows_overlay());
        assert_eq!(body.overlay_rgba8, expected);
    }
}

#[test]
fn wither_death_uses_white_without_invulnerability_metadata() {
    let mut stream = actor_stream(
        1,
        protocol::ActorKind::Entity {
            identifier: assets::facts::VanillaEntity::Wither.identifier().into(),
        },
        None,
    );
    let profile = CombatVisuals::Modern;
    event(&mut stream, 2, ActorStatusKind::Hurt);
    assert_eq!(
        overlay(stream.authority().actor(2).unwrap(), profile),
        pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA])
    );
    event(&mut stream, 3, ActorStatusKind::Death);
    assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
    for (ticks, alpha) in [(20, 0.1), (80, 0.5), (100, 1.0), (1, 1.0)] {
        stream.advance_actor_interpolation_frame(ticks);
        for profile in [CombatVisuals::Legacy112, CombatVisuals::Modern] {
            assert_eq!(
                overlay(stream.authority().actor(2).unwrap(), profile),
                pack_overlay_rgba8([1.0, 1.0, 1.0, alpha])
            );
        }
    }
    event(&mut stream, 4, ActorStatusKind::SpawnAlive);
    assert_eq!(overlay(stream.authority().actor(2).unwrap(), profile), 0);
}

#[test]
fn custom_wither_inherits_the_white_death_overlay_only_with_the_native_base() {
    let white = pack_overlay_rgba8([1.0, 1.0, 1.0, 0.5]);
    let red = pack_overlay_rgba8([1.0, 0.0, 0.0, client_world::HURT_OVERLAY_ALPHA]);
    for (base, expected) in [
        (assets::facts::VanillaEntity::Wither.identifier(), white),
        ("", red),
    ] {
        let mut stream = actor_stream(
            1,
            protocol::ActorKind::Entity {
                identifier: "custom:wither".into(),
            },
            None,
        );
        stream
            .submit(
                2,
                WorldEvent::Actor(ActorEvent::Identifiers(protocol::ActorIdentifierRegistry {
                    entries: [protocol::ActorIdentifier {
                        identifier: "custom:wither".into(),
                        base_identifier: base.into(),
                    }]
                    .into(),
                    skipped: 0,
                })),
            )
            .unwrap();
        event(&mut stream, 3, ActorStatusKind::Death);
        stream.advance_actor_interpolation_frame(100);
        assert_eq!(
            overlay(stream.authority().actor(2).unwrap(), CombatVisuals::Modern),
            expected,
            "{base}"
        );
    }
}

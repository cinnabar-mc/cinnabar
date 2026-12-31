use super::*;
use crate::presentation::actors::{PoseConversions, select_actor_presentations};
use crate::presentation::skin_rig::SkinRigCache;
use bevy::math::Vec3;
use protocol::{
    ActorEvent, ActorKind, ActorSpawnEvent, PlayerListEntry, PlayerListUpdateEvent, WorldEvent,
};
use render_model::MAX_SKIN_RIGS;
use render_model::{ActorArtworkPages, ActorRigFrameBuilder, ActorRigRoute};
use std::sync::Arc;

/// Original narrow and wide models share one frame-conditional controller.
pub(super) fn catalog(
    layer_condition: Option<&str>,
    wide_bounds: bool,
    choice: &str,
) -> (Arc<assets::RuntimeEntityAssets>, ActorArtworkPages) {
    let side = render_api::CLASSIC_SKIN_SIDE;
    let model = |identifier, width, origin, size| {
        serde_json::json!({
            "description": {
                "identifier": identifier, "texture_width": side, "texture_height": side,
                "visible_bounds_width": width, "visible_bounds_height": 2,
                "visible_bounds_offset": [0, 1, 0]
            },
            "bones": [{"name": "body", "pivot": [0, 0, 0],
                "cubes": [{"origin": origin, "size": size, "uv": [0, 0]}]}]
        })
    };
    let mut wide = model("geometry.wide", 20, [-80, 0, -4], [160, 8, 8]);
    if !wide_bounds {
        for field in [
            "visible_bounds_width",
            "visible_bounds_height",
            "visible_bounds_offset",
        ] {
            wide["description"].as_object_mut().unwrap().remove(field);
        }
    }
    let mut files = vec![
        (
            "models/entity/fixture.geo.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.12.0", "minecraft:geometry": [
                    model("geometry.narrow", 2, [-4, 0, -4], [8, 8, 8]),
                    wide
                ]
            }))
            .unwrap(),
        ),
        (
            "render_controllers/fixture.json".into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.8.0", "render_controllers": {"controller.render.fixture": {
                    "geometry": choice,
                    "materials": [{"*": "Material.default"}], "textures": ["Texture.default"]
                }}
            }))
            .unwrap(),
        ),
    ];
    let controllers = match layer_condition {
        Some(condition) => serde_json::json!([{"controller.render.fixture": condition}]),
        None => serde_json::json!(["controller.render.fixture"]),
    };
    for name in ["player", "creeper"] {
        files.push((
            format!("entity/{name}.json").into(),
            serde_json::to_vec(&serde_json::json!({
                "format_version": "1.10.0", "minecraft:client_entity": {"description": {
                    "identifier": format!("minecraft:{name}"), "materials": {"default": "entity"},
                    "textures": {"default": "textures/entity/fixture"},
                    "geometry": {"default": "geometry.narrow", "wide": "geometry.wide"},
                    "render_controllers": controllers
                }}
            }))
            .unwrap(),
        ));
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([40, 180, 220, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    files.push(("textures/entity/fixture.png".into(), png.into_inner()));
    let compiled = pack_entity_compiler::compile_actor_pack(files)
        .unwrap()
        .unwrap();
    let artwork = ActorArtworkPages::default().with_pack_artwork(
        &compiled.textures,
        &compiled.bindings,
        &Default::default(),
    );
    let assets = Arc::new(assets::RuntimeEntityAssets::from_compiled(compiled.entities).unwrap());
    (assets, artwork)
}

/// Every roster entry has real distinct pixels and, when requested, distinct parsed model data.
fn skin(id: u64, custom_model: bool) -> protocol::PlayerSkin {
    let side = render_api::CLASSIC_SKIN_SIDE;
    let mut pixels = [40, 180, 220, 255].repeat(side * side);
    pixels[..std::mem::size_of::<u64>()].copy_from_slice(&id.to_le_bytes());
    let geometry = custom_model.then(|| {
        let identifier = format!("geometry.fixture_{id}");
        Arc::new(render_api::SkinGeometrySource {
            resource_patch: serde_json::json!({"geometry": {"default": identifier}}).to_string().into(),
            geometry_data: serde_json::json!({"format_version": "1.12.0", "minecraft:geometry": [{
                "description": {"identifier": identifier, "texture_width": side, "texture_height": side,
                    "visible_bounds_width": 2, "visible_bounds_height": 2, "visible_bounds_offset": [0, 1, 0]},
                "bones": [{"name": "body", "pivot": [0, 0, 0],
                    "cubes": [{"origin": [-4, 0, -4], "size": [8, 8, 8], "uv": [0, 0]}]}]
            }]}).to_string().into(),
            animations: Arc::from([]),
        })
    });
    protocol::PlayerSkin::Standard(render_api::StandardSkin {
        width: side as u32,
        height: side as u32,
        rgba8: pixels.into(),
        cape: None,
        geometry,
    })
}

/// Uses the real pack/roster/spawn/appearance path, leaving the local player out of the scene.
fn new_stream(assets: &Arc<assets::RuntimeEntityAssets>, local_id: u64) -> WorldStream {
    let mut stream = WorldStream::new_with_asset_sets(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: local_id,
            local_player_unique_id: local_id as i64,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        Arc::clone(assets),
        [0.0; 3],
        None,
    );
    stream.set_pack_entities(Some((
        Arc::clone(assets),
        (0..assets.rig_geometries().len() as u32).collect(),
    )));
    stream
}

/// Where the crowd stands: outside the view even with the wide model its controller selects,
/// which a player draws beside or instead of its skin.
const OFFSCREEN_FEET: [f32; 3] = [40.0, 0.0, -5.0];

/// Publishes real roster appearances before spawning remote players in runtime-id order.
fn player_world(
    assets: &Arc<assets::RuntimeEntityAssets>,
    offscreen: usize,
    skin_of: impl Fn(u64) -> protocol::PlayerSkin,
    visible_feet: [f32; 3],
) -> WorldStream {
    let visible = offscreen as u64 + 1;
    crowd_world(assets, visible, skin_of, |id| {
        if id == visible {
            visible_feet
        } else {
            OFFSCREEN_FEET
        }
    })
}

/// Spawns `count` remote players with ready appearances where `feet_of` places each runtime id.
fn crowd_world(
    assets: &Arc<assets::RuntimeEntityAssets>,
    count: u64,
    skin_of: impl Fn(u64) -> protocol::PlayerSkin,
    feet_of: impl Fn(u64) -> [f32; 3],
) -> WorldStream {
    let mut stream = new_stream(assets, count + 1);
    let entries: Vec<_> = (1..=count)
        .map(|id| PlayerListEntry::Add {
            uuid: (id as u128).to_le_bytes(),
            unique_id: id as i64,
            username: "fixture".into(),
            verified: true,
            xuid: "".into(),
            skin: skin_of(id),
        })
        .collect();
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::PlayerList(PlayerListUpdateEvent {
                entries: entries.into(),
            })),
        )
        .unwrap();
    for id in 1..=count {
        stream
            .submit(
                id + 1,
                WorldEvent::Actor(ActorEvent::Spawn(spawn(
                    id,
                    ActorKind::Player {
                        uuid: (id as u128).to_le_bytes(),
                        username: "fixture".into(),
                    },
                    feet_of(id),
                ))),
            )
            .unwrap();
    }
    prepare_player_crowd(&mut stream, count as usize);
    stream.advance_actor_interpolation_frame(3);
    stream
}

/// Awaits workers and drives bounded appearance publication until the entire crowd is drawable.
fn prepare_player_crowd(stream: &mut WorldStream, expected: usize) {
    for _ in 0..expected {
        stream.prepare_actor_appearance_fixture();
        // Model-free skins also publish over several frames, without pending worker jobs.
        stream.advance_actor_interpolation_frame(0);
        if stream
            .authority()
            .actor_rigs()
            .filter(|rig| rig.pose_evaluated && !rig.render.is_empty())
            .count()
            == expected
        {
            break;
        }
    }
    let rigs: Vec<_> = stream.authority().actor_rigs().collect();
    assert_eq!(
        rigs.len(),
        expected,
        "every roster appearance must be admitted"
    );
    assert!(
        rigs.iter()
            .all(|rig| rig.pose_evaluated && !rig.render.is_empty()),
        "every crowd member must have a completed controller result before capacity sampling"
    );
}

/// Supplies a complete ordinary actor event with deterministic lifetime and transform.
fn spawn(id: u64, kind: ActorKind, position: [f32; 3]) -> ActorSpawnEvent {
    ActorSpawnEvent {
        dimension: 0,
        unique_id: id as i64,
        runtime_id: id,
        kind,
        position,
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
    }
}

/// Looks forward from eye height through a symmetric right-handed camera frustum.
fn view() -> render_model::ActorCullView {
    render_model::ActorCullView {
        camera_position: Vec3::Y,
        clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
            90_f32.to_radians(),
            1.0,
            render_api::CAMERA_NEAR_PLANE_BLOCKS,
        ) * glam::camera::rh::view::look_to_mat4(Vec3::Y, -Vec3::Z, Vec3::Y),
        max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
    }
}

/// Samples only remote bodies, leaving local hand and movement ownership untouched.
fn input() -> ActorFrameInput {
    ActorFrameInput {
        cosmetics: Vec::new(),
        local_feed: None,
        predicted_eye: None,
        predicted_feet: None,
        local_equipment: Default::default(),
        uses_offhand: false,
        swing_progress: None,
        renders_game: true,
        hide_hand: true,
        custom_emote: None,
        remote_emotes: Vec::new(),
        remote_hats: Default::default(),
    }
}

#[path = "equipped_occlusion_tests.rs"]
mod equipped_occlusion;

#[path = "entity_distance_tests.rs"]
mod entity_distance;

#[path = "animation_lod_tests.rs"]
mod animation_lod;

#[derive(Default)]
struct Caches {
    coverage: Vec<u64>,
    entity_distance: render_api::EntityDistance,
    animation_lod: Option<actor_animation::AnimationLod>,
    occluded: bool,
    /// Opaque cells the production occlusion proof tests bounds against.
    wall: Option<fn([i32; 3]) -> bool>,
    /// Terrain proofs the sampler has asked for.
    proofs: std::cell::Cell<u32>,
    equipment: Option<EquipmentRuntime>,
    cape_reach: f32,
    remote_hats: Vec<RemoteHat>,
    remote_emotes: Vec<RemoteEmote>,
    poses: PoseConversions,
    java_poses: java::PoseScratch,
    native_pose: hand::NativePoseCache,
    skin_rigs: SkinRigCache,
    scratch: bodies::BodyScratch,
}

impl Caches {
    /// Calls the production sampler, retaining the same bounded caches across fixture frames.
    fn sample<'a>(
        &mut self,
        stream: &'a WorldStream,
        artwork: &ActorArtworkPages,
        alpha: f32,
    ) -> (
        bodies::SampledBodies<'a>,
        Vec<render_model::ActorRigGeometry>,
    ) {
        self.sample_with_view(stream, artwork, alpha, Some(view()))
    }

    /// Allows the same production sampler to admit a complete crowd without a camera frustum.
    fn sample_with_view<'a>(
        &mut self,
        stream: &'a WorldStream,
        artwork: &ActorArtworkPages,
        alpha: f32,
        cull_view: Option<render_model::ActorCullView>,
    ) -> (
        bodies::SampledBodies<'a>,
        Vec<render_model::ActorRigGeometry>,
    ) {
        self.poses.begin_frame();
        self.skin_rigs.begin_frame();
        let mut geometries = Vec::new();
        let input = ActorFrameInput {
            remote_hats: self.remote_hats.iter().copied().collect(),
            remote_emotes: self.remote_emotes.clone(),
            ..input()
        };
        let sampled = bodies::sample(
            Some(stream),
            &input,
            (
                bodies::PoseView {
                    partial_tick: alpha,
                    first_person: true,
                    java_mode: false,
                    combat_visuals: Default::default(),
                    sampling_camera: Some(([0.0; 2], Vec3::Y.to_array())),
                    aspect: 1.0,
                },
                cull_view,
            ),
            artwork,
            bodies::BodyCaches {
                coverage: &self.coverage,
                camera_subject: None,
                entity_distance: self.entity_distance,
                animation_lod: self.animation_lod,
                poses: &mut self.poses,
                java_poses: &mut self.java_poses,
                native_pose: &mut self.native_pose,
                skin_rigs: &mut self.skin_rigs,
                equipment: self.equipment.as_mut(),
                cape_reach: self.cape_reach,
                scratch: &mut self.scratch,
                profiler: None,
            },
            |_, view, low, high| {
                self.proofs.set(self.proofs.get() + 1);
                self.occluded
                    || self.wall.is_some_and(|wall| {
                        meshing::occlusion::OcclusionBudget::default().hides_box(
                            view.camera_position.to_array(),
                            low,
                            high,
                            |cell, _| wall(cell),
                        )
                    })
            },
            &mut geometries,
        );
        (sampled, geometries)
    }
}

/// Exercises production body sampling before both bounded model registration and image selection.
fn assert_player_capacity(custom_model: bool, offscreen: usize) {
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let stream = player_world(
        &assets,
        offscreen,
        |id| skin(id, custom_model),
        [0.0, 0.0, -5.0],
    );
    let visible = offscreen as u64 + 1;
    let mut caches = Caches::default();
    let mut builder = ActorRigFrameBuilder::new(render_model::pack_geometries(&assets)).unwrap();
    for (index, alpha) in [0.5, 1.0].into_iter().enumerate() {
        let mut frame = stream.authority().actor_render_frame(alpha);
        assert!(frame.may_replace_body_geometry(1));
        let selected = frame.layers(1).unwrap();
        assert_eq!(
            selected.len(),
            1,
            "prepared crowd has one selected render layer"
        );
        assert_eq!(selected[0].geometry.is_some(), alpha > 0.75);
        let (sampled, geometries) = caches.sample(&stream, &artwork, alpha);
        let actor = sampled
            .remotes
            .iter()
            .find(|p| p.submission.input.identity.runtime_id == visible)
            .expect("visible high-id player remains eligible");
        assert_eq!(
            actor.submission.route,
            ActorRigRoute::Compiled,
            "offscreen potential replacements must not exhaust the model cache"
        );
        if custom_model {
            assert_eq!(
                geometries.len(),
                usize::from(index == 0),
                "only the visible model is registered, then reused"
            );
        }
        let batch =
            select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
        let visible_draw = batch
            .submissions
            .iter()
            .find(|draw| draw.input.identity.runtime_id == visible)
            .expect("visible player reaches bounded skin selection");
        assert_eq!(
            visible_draw.route,
            ActorRigRoute::Compiled,
            "offscreen skins must not displace the visible player from residency"
        );
        assert_eq!(batch.skin_layers.len(), 1);
        assert_eq!(batch.submissions.len(), 1);
        assert_eq!(batch.submissions[0].input.identity.runtime_id, visible);
        assert_eq!(batch.submissions[0].route, ActorRigRoute::Compiled);
        builder.insert_geometries(geometries).unwrap();
        let built = builder.build(alpha, None, batch.submissions);
        assert_eq!(built.manifest.len(), 1);
        assert_eq!(built.manifest[0].identity.runtime_id, visible);
    }
}

/// Later runtime ids stand nearer, so admission by runtime id would keep exactly the wrong skins.
#[test]
fn crowds_past_the_skin_arrays_draw_everyone_and_keep_the_nearest_skins() {
    let slots = render_model::MAX_PLAYER_SKIN_SLOTS as u64;
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, "Geometry.default");
    for count in [150, slots + 8] {
        let stream = crowd_world(
            &assets,
            count,
            |id| skin(id, false),
            |id| [0.0, 0.0, -5.0 - (count - id) as f32 * 0.25],
        );
        let (sampled, _) = Caches::default().sample(&stream, &artwork, 0.5);
        let batch =
            select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
        assert_eq!(batch.submissions.len() as u64, count);
        // The default skin takes one of the slots once they run out.
        let own = if count > slots { slots - 1 } else { count };
        for draw in &batch.submissions {
            let id = draw.input.identity.runtime_id;
            assert_ne!(draw.route, ActorRigRoute::NoDraw, "{count} players: {id}");
            let protocol::PlayerSkin::Standard(listed) = skin(id, false) else {
                unreachable!()
            };
            assert_eq!(
                batch.skin_layers[draw.texture_layer as usize] == listed.rgba8,
                id > count - own,
                "{count} players: only the farthest may wear the default, not {id}"
            );
        }
    }
}

/// Controllers that may replace the body defer its frustum test until after sampling.
#[test]
fn nearer_players_behind_the_camera_return_their_skins_to_visible_ones() {
    let behind = render_model::MAX_PLAYER_SKIN_SLOTS as u64;
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let stream = crowd_world(
        &assets,
        behind + 1,
        |id| skin(id, false),
        |id| [0.0, 0.0, if id > behind { -30.0 } else { 20.0 }],
    );
    let (sampled, _) = Caches::default().sample(&stream, &artwork, 0.5);
    let ids: Vec<_> = sampled
        .remotes
        .iter()
        .map(|body| body.submission.input.identity.runtime_id)
        .collect();
    assert_eq!(ids, [behind + 1]);
}

#[test]
fn offscreen_replacement_players_leave_skin_capacity_for_the_visible_player() {
    assert_player_capacity(false, render_model::MAX_RENDERED_PLAYERS);
}

#[test]
fn offscreen_replacement_players_leave_model_cache_for_the_visible_player() {
    assert_player_capacity(true, MAX_SKIN_RIGS);
}

/// One compiled entity enters the same production admission path as roster-backed bodies.
fn entity_world(assets: &Arc<assets::RuntimeEntityAssets>, feet: [f32; 3]) -> WorldStream {
    let mut stream = new_stream(assets, 2);
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(spawn(
                1,
                ActorKind::Entity {
                    identifier: "minecraft:creeper".into(),
                },
                feet,
            ))),
        )
        .unwrap();
    stream.advance_actor_interpolation_frame(3);
    stream
}

#[test]
fn selected_wide_geometry_is_drawn_when_only_its_base_is_outside() {
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let stream = entity_world(&assets, [8.0, 0.0, -5.0]);
    let rig = stream.authority().actor_rig(1).unwrap();
    assert!(!render_model::actor_bounds_are_visible(
        [8.0, 0.0, -5.0],
        1.0,
        rig.culling_bounds(),
        Some(view())
    ));
    let (mut sampled, _) = Caches::default().sample(&stream, &artwork, 1.0);
    assert_eq!(sampled.remotes.len(), 1);
    let frame = sampled.render_frame.as_mut().unwrap();
    let geometry = frame.layers(1).unwrap()[0].geometry.unwrap();
    let remaining = frame.remaining_ops();
    let mut batch =
        select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
    crate::presentation::entity_layers::apply_render_layers_cached(
        &mut batch,
        |id| frame.layers_with_skin(id),
        &artwork,
        &mut crate::presentation::entity_layers::LayerPoseCache::default(),
    );
    assert_eq!(
        frame.remaining_ops(),
        remaining,
        "drawing reuses admission's frame result"
    );
    assert_eq!(batch.submissions.len(), 1);
    let expected_rig =
        render_model::layer_geometry_rig_id(render_model::EntityRigId(rig.rig.0), geometry);
    assert_eq!(batch.submissions[0].input.rig, expected_rig);
    let mut builder = ActorRigFrameBuilder::new(render_model::pack_geometries(&assets)).unwrap();
    let built = builder.build(1.0, None, batch.submissions);
    assert_eq!(built.manifest.len(), 1);
    assert_eq!(built.manifest[0].identity.runtime_id, 1);
    assert_eq!(built.manifest[0].rig, expected_rig);
}

#[test]
fn selected_geometry_outside_every_box_is_rejected_before_submission() {
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let stream = entity_world(&assets, [40.0, 0.0, -5.0]);
    for alpha in [0.5, 1.0] {
        let (sampled, geometries) = Caches::default().sample(&stream, &artwork, alpha);
        assert!(sampled.remotes.is_empty());
        assert!(geometries.is_empty());
        let batch =
            select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
        let mut builder =
            ActorRigFrameBuilder::new(render_model::pack_geometries(&assets)).unwrap();
        let built = builder.build(alpha, None, batch.submissions);
        assert!(built.manifest.is_empty());
    }
}

#[test]
fn selected_geometry_keeps_empty_layer_base_fallback_and_unknown_bounds() {
    let (assets, artwork) = catalog(Some("query.frame_alpha > 0.75"), true, "Geometry.wide");
    let stream = entity_world(&assets, [0.0, 0.0, -5.0]);
    let (mut sampled, _) = Caches::default().sample(&stream, &artwork, 0.5);
    assert!(
        sampled
            .render_frame
            .as_mut()
            .unwrap()
            .layers(1)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        sampled.remotes.len(),
        1,
        "empty layers retain the visible base body"
    );
    let base = sampled.remotes[0].submission.input.rig;
    let mut batch =
        select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
    crate::presentation::entity_layers::apply_render_layers_cached(
        &mut batch,
        |id| sampled.render_frame.as_mut().unwrap().layers_with_skin(id),
        &artwork,
        &mut crate::presentation::entity_layers::LayerPoseCache::default(),
    );
    assert_eq!(batch.submissions[0].input.rig, base);

    let (assets, artwork) = catalog(None, false, "Geometry.wide");
    let stream = entity_world(&assets, [40.0, 0.0, -5.0]);
    let (sampled, _) = Caches::default().sample(&stream, &artwork, 1.0);
    assert_eq!(
        sampled.remotes.len(),
        1,
        "unknown chosen bounds cannot prove exclusion"
    );
}

/// Gives the animated face an independent box that extends beyond the narrow body.
fn persona_skin() -> protocol::PlayerSkin {
    let protocol::PlayerSkin::Standard(mut skin) = skin(1, true) else {
        unreachable!()
    };
    let source = Arc::make_mut(skin.geometry.as_mut().unwrap());
    let mut patch: serde_json::Value = serde_json::from_str(&source.resource_patch).unwrap();
    patch["geometry"]["animated_face"] = "geometry.face".into();
    source.resource_patch = patch.to_string().into();
    let mut data: serde_json::Value = serde_json::from_str(&source.geometry_data).unwrap();
    let mut face = data["minecraft:geometry"][0].clone();
    face["description"]["identifier"] = "geometry.face".into();
    face["description"]["visible_bounds_width"] = 20.into();
    face["bones"][0]["cubes"][0]["origin"] = serde_json::json!([-80, 0, -4]);
    face["bones"][0]["cubes"][0]["size"] = serde_json::json!([160, 8, 8]);
    data["minecraft:geometry"]
        .as_array_mut()
        .unwrap()
        .push(face);
    source.geometry_data = data.to_string().into();
    let side = render_api::CLASSIC_SKIN_SIDE as u32;
    source.animations = Arc::from([render_api::SkinAnimation {
        kind: render_api::SkinAnimationKind::Face,
        width: side,
        height: side,
        rgba8: vec![255; side as usize * side as usize * 4].into(),
        frames: 1,
        blinking: false,
    }]);
    protocol::PlayerSkin::Standard(skin)
}

#[test]
fn selected_persona_geometry_is_admitted_before_skin_registration() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    for (feet, visible) in [([8.0, 0.0, -5.0], true), ([40.0, 0.0, -5.0], false)] {
        let stream = player_world(&assets, 0, |_| persona_skin(), feet);
        let rig = stream.authority().actor_rig(1).unwrap();
        assert_eq!(rig.skin_layers.len(), 1);
        assert!(!render_model::actor_bounds_are_visible(
            feet,
            1.0,
            rig.culling_bounds(),
            Some(view())
        ));
        assert!(
            !stream
                .authority()
                .actor_render_frame(1.0)
                .may_replace_body_geometry(1)
        );
        let mut caches = Caches::default();
        let (sampled, mut geometries) = caches.sample(&stream, &artwork, 1.0);
        assert_eq!(sampled.remotes.len(), usize::from(visible));
        assert_eq!(geometries.len(), usize::from(visible));
        if !visible {
            continue;
        }
        let mut batch =
            select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
        let mut layers = crate::presentation::skin_layers::ActorLayerCache::default();
        let _ = layers.apply(
            &mut batch,
            &artwork,
            |id| {
                let rig = stream.authority().actor_rig(id)?;
                Some(emote_geometry::skin_layer_snapshot(
                    rig,
                    None,
                    None,
                    sampled.remote_skin_layers.get(&id).map(AsRef::as_ref),
                ))
            },
            &mut caches.skin_rigs,
            |geometry| geometries.push(geometry),
            |_, _| None,
        );
        let persona = batch
            .submissions
            .iter()
            .find(|s| crate::presentation::skin_layers::is_skin_layer(s.input.identity.layer))
            .expect("the wide persona reaches its real draw path");
        let persona_identity = persona.input.identity;
        geometries.extend(render_model::pack_geometries(&assets));
        let mut builder = ActorRigFrameBuilder::new(geometries).unwrap();
        let built = builder.build(1.0, None, batch.submissions);
        assert!(
            built
                .manifest
                .iter()
                .any(|draw| draw.identity == persona_identity)
        );
    }
}

#[test]
fn a_remote_player_containing_the_camera_reaches_the_draw_frame() {
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = player_world(&assets, 0, |id| skin(id, true), [0.0; 3]);
    let (sampled, mut geometries) = Caches::default().sample(&stream, &artwork, 1.0);
    assert_eq!(sampled.remotes.len(), 1);
    let batch = select_actor_presentations(sampled.local_runtime_id, false, None, sampled.remotes);
    geometries.extend(render_model::pack_geometries(&assets));
    let mut builder = ActorRigFrameBuilder::new(geometries).unwrap();
    let built = builder.build(1.0, Some(view()), batch.submissions);
    assert!(
        built
            .manifest
            .iter()
            .any(|draw| draw.identity.runtime_id == 1)
    );
}

#[test]
fn remote_body_batches_keep_serial_order_layers_and_budget() {
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, "Geometry.default");
    let serial = player_world(&assets, 127, |id| skin(id, false), [0.0, 0.0, -5.0]);
    let parallel = player_world(&assets, 127, |id| skin(id, false), [0.0, 0.0, -5.0]);
    let mut caches = Caches::default();
    let mut conversions = PoseConversions::default();
    for alpha in [0.0, 0.25, 0.5, 0.75, 1.0, 0.25] {
        let mut frame = serial.authority().actor_render_frame(alpha);
        let mut expected = Vec::new();
        conversions.begin_frame();
        for rig in serial.authority().actor_rigs() {
            let actor = serial.authority().actor(rig.actor.runtime_id).unwrap();
            let mut body = crate::presentation::actors::actor_rig_presentation_cached(
                &rig,
                actor,
                serial
                    .authority()
                    .actor_player_profile(rig.actor.runtime_id),
                alpha,
                &mut conversions,
            )
            .unwrap();
            hand::NativePoseCache::apply_frame_body(&mut frame, &mut body, &mut conversions);
            expected.push((
                body.submission.input.identity.runtime_id,
                body.submission.input.previous_bones,
                body.submission.input.current_bones,
            ));
        }
        let (mut sampled, _) = caches.sample_with_view(&parallel, &artwork, alpha, None);
        let actual: Vec<_> = sampled
            .remotes
            .iter()
            .map(|body| {
                (
                    body.submission.input.identity.runtime_id,
                    Arc::clone(&body.submission.input.previous_bones),
                    Arc::clone(&body.submission.input.current_bones),
                )
            })
            .collect();
        assert_eq!(actual, expected, "alpha={alpha}");
        for (id, _, _) in &expected {
            assert_eq!(
                sampled
                    .render_frame
                    .as_mut()
                    .unwrap()
                    .layers_with_skin(*id)
                    .unwrap()
                    .render,
                frame.layers_with_skin(*id).unwrap().render,
                "layers for actor {id}, alpha={alpha}"
            );
        }
        assert_eq!(
            sampled.render_frame.as_ref().unwrap().remaining_ops(),
            frame.remaining_ops()
        );
        caches.scratch.recycle(
            sampled.java_posed,
            sampled.remote_skin_layers,
            sampled.remote_equipment,
            sampled.remotes,
        );
    }
}

/// No player needs to open the queue for mobs that choose a model during admission.
#[test]
fn mob_only_admission_batches_geometry_choices_in_distance_order() {
    let (assets, artwork) = catalog(
        Some("query.frame_alpha < 0.75"),
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let world = || {
        let mut stream = new_stream(&assets, 100);
        for id in 1..=24 {
            let mob = spawn(
                id,
                ActorKind::Entity {
                    identifier: "minecraft:creeper".into(),
                },
                [0.0, 0.0, -30.0 + id as f32],
            );
            stream
                .submit(id, WorldEvent::Actor(ActorEvent::Spawn(mob)))
                .unwrap();
        }
        stream.advance_actor_interpolation_frame(3);
        stream
    };
    let (serial, batched) = (world(), world());
    let mut expected = serial.authority().actor_render_frame(0.5);
    let ids: Vec<_> = (1..=24).rev().collect();
    for &id in &ids {
        expected.layers_with_skin(id);
    }
    let before = bodies::PLAYER_SAMPLES.get();
    let (mut sampled, _) = Caches::default().sample(&batched, &artwork, 0.5);
    assert_eq!(bodies::PLAYER_SAMPLES.get() - before, 1);
    assert_eq!(
        sampled
            .remotes
            .iter()
            .map(|body| body.submission.input.identity.runtime_id)
            .collect::<Vec<_>>(),
        ids
    );
    let frame = sampled.render_frame.as_mut().unwrap();
    assert_eq!(frame.remaining_ops(), expected.remaining_ops());
    for id in ids {
        assert_eq!(
            frame.layers_with_skin(id).unwrap().render,
            expected.layers_with_skin(id).unwrap().render
        );
    }
}

/// A mob's geometry choice shares the ordered batch and spends the same budget as serial sampling.
#[test]
fn mobs_between_players_keep_one_pose_sample_in_admission_order() {
    const PLAYERS: u64 = 12;
    const MOB: u64 = 100;
    let fixed = "Geometry.default";
    let chosen = "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default";
    for choice in [fixed, chosen] {
        let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, choice);
        // Distance alternates a player with a mob one block behind.
        let depth = |id: u64| -4.0 - id as f32 * 2.0;
        let world = || {
            let mut stream = crowd_world(
                &assets,
                PLAYERS,
                |id| skin(id, false),
                |id| [0.0, 0.0, depth(id)],
            );
            for id in 1..=PLAYERS {
                let mob = spawn(
                    MOB + id,
                    ActorKind::Entity {
                        identifier: "minecraft:creeper".into(),
                    },
                    [0.0, 0.0, depth(id) - 1.0],
                );
                stream
                    .submit(PLAYERS + 1 + id, WorldEvent::Actor(ActorEvent::Spawn(mob)))
                    .unwrap();
            }
            stream.advance_actor_interpolation_frame(3);
            stream
        };
        let (serial, batched) = (world(), world());
        let order: Vec<u64> = (1..=PLAYERS).flat_map(|id| [id, MOB + id]).collect();
        let mut frame = serial.authority().actor_render_frame(0.5);
        for &id in &order {
            if id <= PLAYERS || frame.may_replace_body_geometry(id) {
                frame.layers_with_skin(id);
            }
        }
        let before = bodies::PLAYER_SAMPLES.get();
        let (sampled, _) = Caches::default().sample(&batched, &artwork, 0.5);
        assert_eq!(bodies::PLAYER_SAMPLES.get() - before, 1, "{choice}");
        let drawn: Vec<_> = sampled
            .remotes
            .iter()
            .map(|body| body.submission.input.identity.runtime_id)
            .collect();
        assert_eq!(drawn, order, "{choice}");
        assert_eq!(
            sampled.render_frame.as_ref().unwrap().remaining_ops(),
            frame.remaining_ops(),
            "{choice}"
        );
    }
}

/// Players posed while they are admitted must not split the rest into small batches.
#[test]
fn emoting_players_leave_the_others_in_one_pose_sample() {
    const PLAYERS: u64 = 24;
    let (assets, artwork) = catalog(Some("query.frame_alpha < 0.75"), true, "Geometry.default");
    let world = || {
        crowd_world(
            &assets,
            PLAYERS,
            |id| skin(id, false),
            |id| [0.0, 0.0, -4.0 - id as f32],
        )
    };
    let (serial, batched) = (world(), world());
    let mut caches = Caches {
        remote_emotes: (1..=PLAYERS)
            .filter(|id| id.is_multiple_of(3))
            .map(|runtime_id| RemoteEmote {
                runtime_id,
                spawn_revision: batched
                    .authority()
                    .actor(runtime_id)
                    .unwrap()
                    .spawn_revision,
                emote: cosmetics::test_support::playback_emote(),
                elapsed: 0.1,
            })
            .collect(),
        ..Default::default()
    };
    let before = bodies::PLAYER_SAMPLES.get();
    let (sampled, _) = caches.sample(&batched, &artwork, 0.5);
    assert_eq!(bodies::PLAYER_SAMPLES.get() - before, 1);
    let drawn = sampled
        .remotes
        .iter()
        .map(|body| body.submission.input.identity.runtime_id);
    assert!(drawn.eq(1..=PLAYERS), "bodies stay nearest first");
    let mut frame = serial.authority().actor_render_frame(0.5);
    for id in (1..=PLAYERS).filter(|id| !sampled.remote_emote_poses.contains_key(id)) {
        frame.layers_with_skin(id);
    }
    assert_eq!(
        sampled.render_frame.as_ref().unwrap().remaining_ops(),
        frame.remaining_ops()
    );
}

/// Model slots run out in distance order, whether a body is posed at once or in the batch.
#[test]
fn a_farther_immediate_player_never_takes_a_nearer_players_model() {
    let far = MAX_SKIN_RIGS as u64 + 1;
    let (assets, artwork) = catalog(None, true, "Geometry.default");
    let stream = crowd_world(
        &assets,
        far,
        |id| skin(id, true),
        |id| [0.0, 0.0, -4.0 - id as f32 * 0.04],
    );
    let emote = RemoteEmote {
        runtime_id: far,
        spawn_revision: stream.authority().actor(far).unwrap().spawn_revision,
        emote: cosmetics::test_support::playback_emote(),
        elapsed: 0.1,
    };
    for (what, mut caches) in [
        (
            "emoting",
            Caches {
                remote_emotes: vec![emote],
                ..Default::default()
            },
        ),
        (
            "covered",
            Caches {
                coverage: vec![far],
                ..Default::default()
            },
        ),
    ] {
        let (sampled, geometries) = caches.sample(&stream, &artwork, 0.5);
        assert_eq!(sampled.remotes.len(), far as usize, "{what}");
        assert_eq!(geometries.len(), MAX_SKIN_RIGS, "{what}");
        let undrawn: Vec<_> = sampled
            .remotes
            .iter()
            .filter(|body| body.submission.route == ActorRigRoute::NoDraw)
            .map(|body| body.submission.input.identity.runtime_id)
            .collect();
        assert_eq!(undrawn, [far], "{what}");
    }
}

#[test]
fn translated_coverage_prepares_remote_sources_outside_the_live_view_or_behind_terrain() {
    for (feet, occluded) in [
        ([0., 0., 5.], false),
        ([8., 0., -5.], false),
        ([500., 0., -5.], false),
        ([0., 0., -5.], true),
    ] {
        let (assets, artwork) = catalog(None, true, "Geometry.default");
        let stream = player_world(&assets, 0, |id| skin(id, false), feet);
        let mut caches = Caches {
            occluded,
            ..Default::default()
        };
        assert!(caches.sample(&stream, &artwork, 0.5).0.remotes.is_empty());
        caches.coverage.push(1);
        let sampled = caches.sample(&stream, &artwork, 0.5).0;
        assert_eq!(sampled.remotes.len(), 1, "source at {feet:?}");
        assert_eq!(sampled.mask_only_runtime_ids, [1]);
    }
}

/// Empty spawn hands should not force equipment resolution for a rejected layered crowd.
#[test]
fn offscreen_controller_unions_skip_equipment_and_keep_requested_coverage() {
    use crate::presentation::equipment::REMOTE_RESOLUTIONS;
    let (assets, artwork) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    let stream = crowd_world(
        &assets,
        3,
        |id| skin(id, false),
        |id| match id {
            1 => OFFSCREEN_FEET,
            2 => [0.0, 0.0, 30.0],
            _ => [0.0, 0.0, -5.0],
        },
    );
    let mut caches = Caches::default();
    let before = REMOTE_RESOLUTIONS.get();
    let (sampled, _) = caches.sample(&stream, &artwork, 0.5);
    assert_eq!(REMOTE_RESOLUTIONS.get(), before);
    assert_eq!(sampled.remotes.len(), 1);
    assert_eq!(sampled.remotes[0].submission.input.identity.runtime_id, 3);
    assert_eq!(caches.proofs.get(), 1);
    caches.coverage.push(2);
    let (covered, _) = caches.sample(&stream, &artwork, 0.5);
    assert_eq!(covered.mask_only_runtime_ids, [2]);
    assert_eq!(covered.remotes.len(), 2);
    assert!(covered.remotes.contains(&sampled.remotes[0]));
    let (unculled, _) = caches.sample_with_view(&stream, &artwork, 0.5, None);
    assert_eq!(unculled.remotes.len(), 3);
}

/// The early box includes an inactive wide model and can still reject the whole player.
#[test]
fn players_use_the_full_controller_union_before_sampling() {
    let (assets, _) = catalog(
        None,
        true,
        "query.frame_alpha > 0.75 ? Geometry.wide : Geometry.default",
    );
    for custom in [false, true] {
        let stream = player_world(&assets, 0, |id| skin(id, custom), [8.0, 0.0, -5.0]);
        let authority = stream.authority();
        let rig = authority.actor_rig(1).unwrap();
        let actor = authority.actor(1).unwrap();
        let mut frame = authority.actor_render_frame(0.5);
        let mut measured = false;
        assert!(crate::presentation::actors::rig_may_be_visible(
            &rig,
            actor,
            0.5,
            Some(view()),
            Some(&mut frame),
            |low, high| {
                measured = true;
                assert!(low[0] < 0.0 && high[0] > 8.0);
                false
            }
        ));
        assert!(measured);
        assert_eq!(frame.body_sample_count(), 0);

        let stream = player_world(&assets, 0, |id| skin(id, custom), OFFSCREEN_FEET);
        let authority = stream.authority();
        let mut frame = authority.actor_render_frame(0.5);
        assert!(!crate::presentation::actors::rig_may_be_visible(
            &authority.actor_rig(1).unwrap(),
            authority.actor(1).unwrap(),
            0.5,
            Some(view()),
            Some(&mut frame),
            |_, _| false
        ));
        assert_eq!(frame.body_sample_count(), 0);
    }
}

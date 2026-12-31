use super::*;
use bevy::ecs::system::SystemState;
use bevy::prelude::{PerspectiveProjection, Projection, Time, Transform, World};
use bevy::time::Real;
use native_tests::{fixture_with_clock, fixture_with_visibility};

/// Runs the production readiness and final publication owners frame by frame.
struct Frames {
    world: World,
    stream: WorldStream,
    entities: Arc<assets::RuntimeEntityAssets>,
    pack_entities: Option<Arc<assets::SessionEntityPack>>,
    input: ActorEquipmentInput,
    hand_use: (
        Option<u32>,
        Option<actor_animation::AttachableAnimationInput<'static>>,
    ),
    params: SystemState<super::super::ActorFramePublication<'static, 'static>>,
}

impl Frames {
    fn new(main: Option<&str>) -> Self {
        Self::with_fixture(fixture_with_clock(main, false))
    }

    /// Runs the production owners over an already built player fixture.
    fn with_fixture(
        ((stream, equipment, artwork, input), entities): (
            (
                WorldStream,
                EquipmentRuntime,
                render_model::ActorArtworkPages,
                ActorEquipmentInput,
            ),
            Arc<assets::RuntimeEntityAssets>,
        ),
    ) -> Self {
        let mut world = World::new();
        world.insert_resource(Time::<Real>::default());
        world.insert_resource(equipment);
        world.insert_resource(render_scene::ActorArtworkResource(artwork));
        world.insert_resource(
            render_scene::ActorRenderScene::with_runtime_entity_assets(&entities).unwrap(),
        );
        world
            .insert_resource(super::super::HandRigBuilder::from_runtime_assets(&entities).unwrap());
        world.init_resource::<super::super::ActorFrameState>();
        world.init_resource::<super::super::PreparedActorPublication>();
        world.init_resource::<super::super::ActorFramePartialTick>();
        world.init_resource::<render_scene::HandRigScene>();
        let mut avatar = crate::local_player::LocalAvatarPresentation::default();
        avatar.begin_session(
            simulation_clock::identity::SessionGeneration::new(
                stream.authority().actor_session_id(),
            ),
            1,
        );
        world.insert_resource(avatar);
        world.init_resource::<crate::local_player::LocalAvatarVisibilityCarrier>();
        let mut settings = crate::camera::CameraSettingsAuthority::default();
        let mut user = ui::UserSettings::default();
        user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
        user.video.java_animations = false;
        settings.replace(1, &user).unwrap();
        world.insert_resource(settings);
        world.insert_resource(crate::local_player::LocalViewPose::default());
        world.spawn((
            Transform::default(),
            Projection::Perspective(PerspectiveProjection::default()),
            crate::camera::FlyCamera::default(),
        ));
        let params = SystemState::new(&mut world);
        Self {
            world,
            stream,
            entities,
            pack_entities: None,
            input,
            hand_use: (None, None),
            params,
        }
    }

    /// One rendered frame advancing `millis` whose optional swing only final preparation sees.
    fn frame(&mut self, millis: u64, swing: Option<actor_animation::LocalSwingProgress>) {
        self.ready(millis, None);
        self.finish(swing);
    }

    /// One rendered frame of a physics-owned swing, which readiness sees only when `early`.
    fn swing_frame(&mut self, millis: u64, swing: super::super::LocalSwingFrame, early: bool) {
        self.stream
            .set_local_motion_authority(Some(swing.authority));
        self.ready(millis, early.then(|| swing.clone()));
        self.stream
            .sync_local_swing_motion(swing.authority, swing.motion);
        self.finish(Some(swing.progress));
    }

    /// Advances the actors by `millis` and readies the hand.
    fn ready(&mut self, millis: u64, swing: Option<super::super::LocalSwingFrame>) {
        self.world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(millis));
        let mut prepared_artwork = None;
        super::super::advance_actor_frame(
            super::super::ActorWorld {
                stream: Some(&mut self.stream),
                collisions: None,
                entity_assets: Some(&self.entities),
                pack_entities: self.pack_entities.clone(),
                session_items: None,
                prepared_actor_artwork: &mut prepared_artwork,
            },
            super::super::ActorFrameInput {
                cosmetics: Vec::new(),
                local_feed: None,
                predicted_eye: Some([0.0, 65.62, 0.0]),
                predicted_feet: Some([0.0, 64.0, 0.0]),
                local_equipment: (self.input.clone()).into(),
                uses_offhand: self.hand_use.1.is_some_and(|timing| timing.off_hand),
                swing_progress: swing,
                renders_game: true,
                hide_hand: false,
                remote_emotes: Vec::new(),
                remote_hats: Default::default(),
                custom_emote: None,
            },
            |_| {},
            |_, _| self.hand_use,
            self.params.get_mut(&mut self.world).unwrap(),
        );
    }

    /// Runs final preparation and publishes the hand.
    fn finish(&mut self, swing: Option<actor_animation::LocalSwingProgress>) {
        let mut prepared_artwork = None;
        super::super::prepare_actor_render_frame(
            super::super::ActorWorld {
                stream: Some(&mut self.stream),
                collisions: None,
                entity_assets: Some(&self.entities),
                pack_entities: self.pack_entities.clone(),
                session_items: None,
                prepared_actor_artwork: &mut prepared_artwork,
            },
            swing,
            |_, _, _, _| false,
            None,
            self.params.get_mut(&mut self.world).unwrap(),
        );
    }

    /// Geometry admissions reused across readiness frames, including fresh authored poses.
    fn hits(&self) -> u64 {
        self.world
            .resource::<super::super::ActorFrameState>()
            .hand_reuse
            .readiness_hits
    }

    fn kept(&self) -> u64 {
        self.world
            .resource::<super::super::ActorFrameState>()
            .hand_published
            .kept
    }

    /// Whether the last frame published a drawable hand.
    fn drawn(&self) -> bool {
        self.world
            .resource::<render_scene::HandRigScene>()
            .is_active()
    }

    fn reuses(&self) -> u64 {
        self.world
            .resource::<super::super::ActorFrameState>()
            .hand_reuse
            .reuses
    }

    /// The published hand's camera-space draws.
    fn published(&self) -> Vec<render_model::ActorGpuInstance> {
        self.world
            .resource::<render_scene::HandRigScene>()
            .frame()
            .expect("the hand draws")
            .rig
            .instances
            .to_vec()
    }
}

/// A fully admitted, stationary crowd can hold its draw while the hand keeps presenting.
#[test]
fn held_remote_batch_expires_on_camera_turn_tick_or_despawn() {
    use crate::actor_publication::publish_actor_render_frame;
    use render_scene::ActorRenderFrame;

    let mut frames = Frames::with_fixture(fixture_with_clock(None, true));
    super::remote_body_tests::spawn_standing_remotes(&mut frames.stream);
    frames.stream.advance_actor_interpolation_ticks(12);
    frames.world.init_resource::<ActorRenderFrame>();
    let camera = frames
        .world
        .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<crate::camera::FlyCamera>>()
        .single(&frames.world)
        .unwrap();
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation = bevy::math::Vec3::new(2.5, 65.0, 6.0);
    let draw = |frames: &mut Frames, millis| {
        frames.frame(millis, None);
        frames
            .world
            .run_system_cached(publish_actor_render_frame)
            .unwrap();
        frames.world.resource::<ActorRenderFrame>().clone()
    };
    // Settle the prior crowd count and the appearance catalog.
    draw(&mut frames, 0);
    let initial = draw(&mut frames, 1);
    assert_eq!(initial.rig.instances.len(), 2);
    let held = draw(&mut frames, 1);
    assert!(held.retained_clock.is_some());
    assert_ne!(
        held.rig.instances[0].partial_tick,
        initial.rig.instances[0].partial_tick
    );
    assert!(frames.drawn());
    assert_eq!(held.rig.frame_generation, initial.rig.frame_generation);
    assert!(Arc::ptr_eq(
        &held.rig.current_bones,
        &initial.rig.current_bones
    ));
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .rotate_y(0.001);
    let turned = draw(&mut frames, 0);
    assert!(turned.retained_clock.is_some());
    assert_eq!(turned.rig.frame_generation, held.rig.frame_generation);
    frames.ready(0, None);
    frames
        .world
        .resource_mut::<super::super::ActorFrameState>()
        .input
        .as_mut()
        .unwrap()
        .cosmetics
        .push(render_model::hats::fixture::rigid());
    frames.finish(None);
    frames
        .world
        .run_system_cached(publish_actor_render_frame)
        .unwrap();
    assert!(
        frames
            .world
            .resource::<ActorRenderFrame>()
            .retained_clock
            .is_none()
    );
    draw(&mut frames, 0);
    assert!(draw(&mut frames, 0).retained_clock.is_some());
    let tick = draw(&mut frames, 50);
    assert!(tick.retained_clock.is_none());
    assert!(tick.rig.frame_generation > held.rig.frame_generation);
    assert!(draw(&mut frames, 0).retained_clock.is_some());
    let sequence = frames.stream.committed_sequence() + 1;
    frames
        .stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: 3,
            })),
        )
        .unwrap();
    let removed = draw(&mut frames, 0);
    assert!(removed.retained_clock.is_none());
    assert_eq!(removed.rig.instances.len(), 1);
    draw(&mut frames, 0);
    assert!(draw(&mut frames, 0).retained_clock.is_some());
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .z += render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS;
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .rotate_y(std::f32::consts::PI);
    assert!(draw(&mut frames, 0).rig.instances.is_empty());
    frames.world.get_mut::<Transform>(camera).unwrap().rotation = bevy::math::Quat::IDENTITY;
    frames
        .world
        .get_mut::<Transform>(camera)
        .unwrap()
        .translation
        .z = 6.0;
    assert_eq!(draw(&mut frames, 0).rig.instances.len(), 1);
}

/// An idle empty hand keeps its source across frames whose frame fraction differs, and the
/// debug rebuild inside readiness proves each reuse matches a fresh source.
#[test]
fn idle_empty_hand_reuses_its_source_across_frames() {
    let mut frames = Frames::new(None);
    frames.frame(7, None);
    let first = frames.published();
    for millis in [3, 11, 5] {
        frames.frame(millis, None);
    }
    assert_eq!(
        frames.reuses(),
        3,
        "every idle frame after the first reuses the source"
    );
    assert_eq!(frames.kept(), 3, "the scene keeps the identical idle frame");
    assert_eq!(
        frames
            .world
            .resource::<super::super::ActorFrameState>()
            .hand_published
            .quick_kept,
        3,
        "every kept frame of a retained source skips rebuilding its inputs"
    );
    let instance = |instances: Vec<render_model::ActorGpuInstance>| {
        instances
            .into_iter()
            .map(|instance| (instance.world_from_actor, instance.geometry_id))
            .collect::<Vec<_>>()
    };
    assert_eq!(instance(frames.published()), instance(first));
}

/// Switching the combat profile between actor ticks replaces the kept hand on the next frame:
/// the modern arm leaves the 1.12 camera stack, and switching back restores it.
#[test]
fn a_live_combat_profile_switch_replaces_the_kept_hand() {
    use render_api::CombatVisuals::{Legacy112, Modern};
    let mut frames = Frames::new(None);
    let placement = |frames: &Frames| {
        let instances = frames.published();
        instances
            .iter()
            .map(|instance| instance.world_from_actor)
            .collect::<Vec<_>>()
    };
    let select = |frames: &mut Frames, generation, visuals| {
        let mut user = ui::UserSettings::default();
        user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
        user.video.combat_visuals = visuals;
        frames
            .world
            .resource_mut::<crate::camera::CameraSettingsAuthority>()
            .replace(generation, &user)
            .unwrap();
    };
    frames.frame(7, None);
    frames.frame(3, None);
    let legacy = placement(&frames);
    let tick = frames
        .stream
        .authority()
        .actor_rig(1)
        .unwrap()
        .completed_tick;
    select(&mut frames, 2, Modern);
    frames.frame(3, None);
    assert_ne!(placement(&frames), legacy);
    select(&mut frames, 3, Legacy112);
    frames.frame(3, None);
    assert_eq!(placement(&frames), legacy);
    let rig = frames.stream.authority().actor_rig(1).unwrap();
    assert_eq!(rig.completed_tick, tick, "no actor tick separates them");
}

/// A swing crossing tick revisions must republish even when the rest arm is unchanged.
#[test]
fn swinging_arm_is_rebuilt_across_ticks() {
    let mut frames = Frames::new(None);
    frames.frame(7, None);
    frames.frame(7, None);
    assert_eq!(frames.reuses(), 1);
    let swing = |previous, current| {
        Some(actor_animation::LocalSwingProgress {
            bedrock: [previous, current],
            java: [previous, current],
            frame_alpha: Some(0.5),
        })
    };
    frames.frame(60, swing(0.0, 0.25));
    frames.frame(60, swing(0.25, 0.5));
    let kept = frames.kept();
    frames.frame(60, swing(0.5, 0.75));
    assert_eq!(
        frames.reuses(),
        1,
        "a moving swing reads the frame fraction"
    );
    assert_eq!(frames.kept(), kept, "a moving swing republishes");
}

/// Debug readiness compares each retained mesh, atlas and sampled placement with a fresh draw.
#[test]
fn ordinary_swords_reuse_their_artwork_in_both_modes() {
    for java in [false, true] {
        let mut frames = Frames::new(Some("minecraft:diamond_sword"));
        let mut user = ui::UserSettings::default();
        user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
        user.video.java_animations = java;
        frames
            .world
            .resource_mut::<crate::camera::CameraSettingsAuthority>()
            .replace(2, &user)
            .unwrap();
        frames.frame(7, None);
        let first = frames.published()[0].world_from_actor;
        for (millis, yaw) in [(3, 0.1), (11, 0.2), (4, 0.3)] {
            frames
                .world
                .insert_resource(crate::camera::FirstPersonHandMotion {
                    sway_yaw_radians: yaw,
                    ..Default::default()
                });
            frames.frame(millis, None);
            assert!(frames.drawn());
            assert_ne!(frames.published()[0].world_from_actor, first);
        }
        let state = frames.world.resource::<super::super::ActorFrameState>();
        assert!(state.hand_is_active());
        assert!(frames.reuses() > 0, "java={java}");
        assert_eq!(
            state.hand_reuse.readiness_hits,
            frames.reuses(),
            "java={java}"
        );
    }
}

/// A real view revision changes before readiness on each turn. A late physics fraction
/// then reaches final preparation without changing the sampled swing.
#[test]
fn camera_turns_and_late_still_swings_keep_checked_weapon_artwork() {
    for mut frames in [
        Frames::new(Some("minecraft:diamond_sword")),
        pack_player(Some("minecraft:compass"), false),
        pack_player(Some("minecraft:diamond_sword"), false),
    ] {
        let still = |alpha| actor_animation::LocalSwingProgress {
            bedrock: [0.0; 2],
            java: [0.0; 2],
            frame_alpha: Some(alpha),
        };
        frames.stream.sync_local_swing(still(0.0));
        frames.frame(7, None);
        for yaw in [0.1, 0.2, 0.3] {
            let before = (frames.reuses(), frames.hits());
            let view = frames.stream.authority().actor_view_revision();
            frames
                .world
                .insert_resource(crate::local_player::LocalViewPose::new(
                    bevy::math::Vec3::new(yaw, 65.62, -yaw),
                    bevy::math::Quat::from_rotation_y(yaw),
                ));
            frames.ready(3, None);
            assert_ne!(frames.stream.authority().actor_view_revision(), view);
            assert_eq!(
                (frames.reuses(), frames.hits()),
                (before.0 + 1, before.1 + 1)
            );
            let late = frames.pack_entities.is_none().then_some(still(yaw));
            frames.finish(late);
            assert!(frames.drawn());
        }
    }
}

/// An adopted dial keeps its artwork until its own strip advances, even between ticks.
#[test]
fn hand_reuse_tracks_the_held_dial_frame() {
    let mut frames = Frames::new(Some("minecraft:compass"));
    let draw = |frames: &mut Frames, compass, clock| {
        frames
            .world
            .resource_mut::<EquipmentRuntime>()
            .set_dial_frames(inventory::DialFrames {
                compass: Some(compass),
                clock: Some(clock),
                ..Default::default()
            });
        frames.frame(3, None);
        assert!(frames.drawn());
        frames.reuses()
    };
    assert_eq!(draw(&mut frames, 0, 0), 0);
    assert_eq!(draw(&mut frames, 0, 1), 1);
    assert_eq!(draw(&mut frames, 1, 1), 1);
    assert_eq!(draw(&mut frames, 1, 1), 2);
}

/// Invalid motion and missing projection must not inherit the last drawable result.
#[test]
fn a_retained_sword_rechecks_invalid_placements_and_projection() {
    let mut frames = Frames::new(Some("minecraft:diamond_sword"));
    frames.ready(7, None);
    let mut state = frames.world.resource_mut::<super::super::ActorFrameState>();
    let mut source = state.hand_source.take().unwrap();
    let keyed = state.ready_keyed.take().unwrap();
    let mut reuse = super::super::hand_reuse::HandReuse::default();
    let builder = &frames.world.resource::<super::super::HandRigBuilder>().0;
    let mut check =
        |source: &HandSource, fov| reuse.check(builder, Some(source), Some(&keyed), true, fov);
    assert!(check(&source, Some(1.0)));
    assert!(!check(&source, None));
    assert!(check(&source, Some(1.0)));
    source.motion.x_axis.x = f32::INFINITY;
    assert!(!check(&source, Some(1.0)));
    source.motion = Mat4::IDENTITY;
    assert!(check(&source, Some(1.0)));
    let layer = &mut source.items[0].as_mut().unwrap().0;
    Arc::make_mut(&mut layer.presentation.submission.input.current_bones)[0].rotation = [0.0; 4];
    assert!(!check(&source, Some(1.0)));
}

/// A controller may rebuild the entire arm without changing its geometry. A malformed
/// replacement pose must still go back through the builder.
#[test]
fn an_unretained_arm_keeps_only_its_geometry_admission() {
    let mut frames = Frames::new(None);
    frames.ready(7, None);
    let mut state = frames.world.resource_mut::<super::super::ActorFrameState>();
    let mut source = state.hand_source.take().unwrap();
    let builder = &frames.world.resource::<super::super::HandRigBuilder>().0;
    let mut reuse = super::super::hand_reuse::HandReuse::default();
    assert!(reuse.check(builder, Some(&source), None, false, Some(1.0)));
    source.motion = Mat4::from_rotation_y(0.2);
    assert!(reuse.check(builder, Some(&source), None, false, Some(1.0)));
    assert_eq!(reuse.readiness_hits, 1);
    let body = source.body.as_mut().unwrap();
    Arc::make_mut(&mut body.input.current_bones)[0].rotation = [0.0; 4];
    assert!(!reuse.check(builder, Some(&source), None, false, Some(1.0)));
}

/// Without animation inputs the shield falls back to its icon. A later model selection
/// still has to sample the native parent, so the fallback cannot stand in for the shield.
#[test]
fn shield_icon_fallback_is_not_reused_as_an_authored_draw() {
    let mut frames = Frames::new(Some("minecraft:shield"));
    for millis in [7, 3, 11] {
        frames.frame(millis, None);
    }
    assert_eq!(frames.reuses(), 0);
}

/// A deliberately disabled server model has a stable icon until its preference changes.
#[test]
fn disabled_pack_model_keeps_its_icon_until_models_return() {
    let (fixture, entities, catalog) = native_tests::fixture_with_files(
        Some("minecraft:shield"),
        false,
        false,
        true,
        false,
        false,
        |_| {},
    );
    let mut frames = Frames::with_fixture((fixture, Arc::clone(&entities)));
    frames.pack_entities = Some(Arc::new(assets::SessionEntityPack {
        assets: entities,
        textures: Arc::from([]),
        bindings: Arc::from([]),
        equipment: Some(catalog),
        material_report: None,
    }));
    frames.hand_use.1 = Some(actor_animation::AttachableAnimationInput {
        first_person: true,
        is_local_player: true,
        ..Default::default()
    });
    let mut user = ui::UserSettings::default();
    user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
    user.video.java_animations = false;
    user.video.show_custom_item_models = false;
    frames
        .world
        .resource_mut::<crate::camera::CameraSettingsAuthority>()
        .replace(2, &user)
        .unwrap();
    frames.frame(7, None);
    frames.frame(3, None);
    assert!(frames.drawn());
    assert_eq!((frames.reuses(), frames.hits()), (1, 1));
    user.video.show_custom_item_models = true;
    frames
        .world
        .resource_mut::<crate::camera::CameraSettingsAuthority>()
        .replace(3, &user)
        .unwrap();
    frames.ready(3, None);
    assert_eq!(frames.reuses(), 1);
    let state = frames.world.resource::<super::super::ActorFrameState>();
    assert!(!state.hand_source.as_ref().unwrap().held_models.is_empty());
    frames.finish(None);
}

/// Installs the synthetic player's controller as a server override with independent hand gates.
fn pack_player(main: Option<&str>, gates: bool) -> Frames {
    let ((mut stream, equipment, pages, input), entities, _) =
        native_tests::fixture_with_files(main, false, false, true, false, false, |files| {
            if gates {
                let (_, bytes) = files
                    .iter_mut()
                    .find(|(path, _)| path.as_ref() == "entity/player.json")
                    .unwrap();
                let mut json: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                let description = &mut json["minecraft:client_entity"]["description"];
                description["hide_held_items"] = "query.mark_variant == 1".into();
                description["held_item_scale"] = "query.mark_variant == 2 ? 2.0 : 1.0".into();
                *bytes = serde_json::to_vec(&json).unwrap();
            }
        });
    let ids = (0..entities.rig_geometries().len() as u32).collect();
    stream.set_pack_entities(Some((Arc::clone(&entities), ids)));
    let mut feed = native_tests::player_feed();
    feed.first_person = true;
    feed.main_hand = main.map(Arc::from);
    stream.sync_local_player_pose(&feed);
    stream.prepare_actor_appearance_fixture();
    stream.advance_actor_interpolation_frame(6);
    assert!(
        stream
            .authority()
            .actor_rig(1)
            .unwrap()
            .render
            .iter()
            .any(|layer| layer.pack)
    );
    let mut frames =
        Frames::with_fixture(((stream, equipment, pages, input), Arc::clone(&entities)));
    frames.pack_entities = Some(Arc::new(assets::SessionEntityPack {
        assets: entities,
        textures: Arc::from([]),
        bindings: Arc::from([]),
        equipment: None,
        material_report: None,
    }));
    frames
}

/// A player controller may draw a skin with the weapon. Its bare arm remains controller-owned.
#[test]
fn pack_player_reuses_the_sword_and_admission_but_not_the_bare_arm() {
    for java in [false, true] {
        for main in [Some("minecraft:diamond_sword"), None] {
            let mut frames = pack_player(main, false);
            let mut user = ui::UserSettings::default();
            user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
            user.video.java_animations = java;
            frames
                .world
                .resource_mut::<crate::camera::CameraSettingsAuthority>()
                .replace(2, &user)
                .unwrap();
            frames.frame(7, None);
            frames.frame(3, None);
            if main.is_some() {
                assert!(frames.drawn());
                assert_eq!((frames.reuses(), frames.hits()), (1, 1), "java={java}");
            } else {
                assert_eq!(frames.reuses(), 0);
            }
        }
    }
}

/// A retained sword follows a sampled scale change and disappears immediately at the hide gate.
#[test]
fn pack_player_resamples_held_scale_and_visibility() {
    let mut frames = pack_player(Some("minecraft:diamond_sword"), true);
    let mut sample = |variant| {
        mark(&mut frames, variant);
        frames.ready(50, None);
        let state = frames.world.resource::<super::super::ActorFrameState>();
        let source = state.hand_source.as_ref().unwrap();
        let scale = source.items[0].as_ref().map(|(item, _)| {
            item.presentation.submission.input.current_bones[0].translation_scale[3]
        });
        assert_eq!(source.visibility.hides_held_items(), variant == 1);
        frames.finish(None);
        scale
    };
    let regular = sample(0).unwrap();
    assert_eq!(sample(2), Some(regular * 2.0));
    assert_eq!(sample(1), None);
    assert_eq!(sample(0), Some(regular));
}

/// A stationary parent can keep a rigid shield, while a running clip advances on each draw.
#[test]
fn authored_shield_reuse_requires_a_stateless_model() {
    for clock in [false, true] {
        let mut frames = Frames::with_fixture(fixture_with_clock(Some("minecraft:shield"), clock));
        frames.hand_use.1 = Some(actor_animation::AttachableAnimationInput {
            first_person: true,
            is_local_player: true,
            ..Default::default()
        });
        for millis in [7, 3, 5] {
            frames.frame(millis, None);
            assert!(frames.drawn());
        }
        assert_eq!(frames.reuses() > 0, !clock);
        assert!(frames.hits() > 0);
    }
}

/// An empty hand whose render controller is drawn only past a camera pitch threshold hides on
/// the first frame after the camera crosses back, within one actor tick and with unchanged actor
/// and rig revisions, instead of keeping the earlier source.
#[test]
fn camera_gated_controller_rebuilds_when_the_pitch_crosses_its_threshold() {
    let mut frames = Frames::with_fixture(fixture_with_visibility(
        None,
        false,
        false,
        true,
        false,
        false,
        None,
        Some("math.abs(query.camera_rotation(0)) > 10.0"),
    ));
    let look = |frames: &mut Frames, degrees: f32| {
        frames
            .world
            .insert_resource(crate::local_player::LocalViewPose::new(
                bevy::math::Vec3::new(0.0, 65.62, 0.0),
                bevy::math::Quat::from_rotation_x(-degrees.to_radians()),
            ));
    };
    look(&mut frames, 20.0);
    for millis in [7, 60, 3, 3] {
        frames.frame(millis, None);
    }
    assert!(frames.drawn(), "a lowered camera draws the gated arm");
    let revision = frames.stream.authority().actor_presentation_revision(1);
    look(&mut frames, 0.0);
    frames.frame(3, None);
    assert_eq!(
        frames.stream.authority().actor_presentation_revision(1),
        revision,
        "the turn stays within one actor tick"
    );
    assert!(
        !frames.drawn(),
        "the first frame past the threshold hides the arm"
    );
}

/// A scene cleared by another owner is never mistaken for the kept frame: the next identical
/// frame republishes and the hand draws again.
#[test]
fn identical_frame_after_an_outside_clear_restores_the_hand() {
    let mut frames = Frames::new(None);
    frames.frame(7, None);
    frames.frame(7, None);
    assert!(frames.drawn());
    let kept = frames.kept();
    frames
        .world
        .resource_mut::<render_scene::HandRigScene>()
        .clear();
    frames.frame(7, None);
    assert!(
        frames.drawn(),
        "the identical frame must be published again"
    );
    assert_eq!(frames.kept(), kept, "a cleared scene holds nothing to keep");
    frames.frame(7, None);
    assert_eq!(frames.kept(), kept + 1, "the restored frame is kept again");
}

/// A frame another owner publishes under the recorded revision gets its own token from the
/// scene, so the hand republishes instead of keeping a frame it did not build.
#[test]
fn outside_publication_under_the_same_revision_is_not_kept() {
    let mut frames = Frames::new(None);
    frames.frame(7, None);
    frames.frame(7, None);
    let kept = frames.kept();
    let held = frames
        .world
        .resource::<render_scene::HandRigScene>()
        .frame()
        .cloned()
        .expect("the hand draws");
    let mut scene = frames.world.resource_mut::<render_scene::HandRigScene>();
    assert!(scene.publish(
        held.rig,
        held.skin,
        held.light,
        held.fov_radians,
        held.revision
    ));
    frames.frame(7, None);
    assert_eq!(frames.kept(), kept, "an outside frame is republished over");
    frames.frame(7, None);
    assert_eq!(frames.kept(), kept + 1);
}

/// Sets the local actor's mark variant as a server metadata update between ticks.
fn mark(frames: &mut Frames, value: i32) {
    let sequence = frames.stream.authority().actor_sequence_frontier() + 1;
    frames
        .stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 1,
                    metadata: [protocol::ActorMetadata {
                        key: protocol_ids::ActorDataKey::MarkVariant.wire_value(),
                        value: protocol::ActorMetadataValue::Int(value),
                    }]
                    .into(),
                    properties: [].into(),
                    tick: 0,
                },
            )),
        )
        .unwrap();
}

/// A metadata change between ticks changes the actor's revision, so the next frame samples
/// again even at a repeated frame fraction and camera instead of reusing the earlier sample, and
/// no later frame keeps a source built from it.
#[test]
fn metadata_between_ticks_resamples_at_a_repeated_fraction() {
    let mut frames = Frames::with_fixture(fixture_with_visibility(
        None,
        false,
        false,
        true,
        true,
        false,
        None,
        Some("query.mark_variant == 1"),
    ));
    mark(&mut frames, 1);
    for millis in [7, 60, 3, 3] {
        frames.frame(millis, None);
    }
    let samples = |frames: &Frames| {
        frames
            .world
            .resource::<super::super::ActorFrameState>()
            .java_hand
            .native_pose
            .layer_samples
    };
    frames.frame(0, None);
    let repeated = samples(&frames);
    frames.frame(0, None);
    assert_eq!(
        samples(&frames),
        repeated,
        "an unchanged frame reuses its sample"
    );
    let revision = frames.stream.authority().actor_presentation_revision(1);
    mark(&mut frames, 0);
    assert_ne!(
        frames.stream.authority().actor_presentation_revision(1),
        revision,
        "metadata changes the actor's revision"
    );
    frames.frame(0, None);
    assert!(
        samples(&frames) > repeated,
        "the same fraction and camera sample the changed actor again"
    );
    // The debug rebuild inside readiness checks any source kept from here on.
    frames.frame(3, None);
}

/// Editing the held frame's artwork in place gives it a new publication token, so the hand
/// republishes instead of keeping the edited frame.
#[test]
fn artwork_edited_in_place_is_republished() {
    let mut frames = Frames::new(None);
    frames.frame(7, None);
    frames.frame(7, None);
    let kept = frames.kept();
    let mut scene = frames.world.resource_mut::<render_scene::HandRigScene>();
    let before = scene.publication();
    assert!(scene.frame().unwrap().item_atlases[2].is_none());
    scene.set_map_background(Some(HandItemAtlas {
        animation: None,
        width: 1,
        height: 1,
        layers: 1,
        rgba8: Arc::<[u8]>::from([255; 4]).into(),
    }));
    assert!(scene.frame().unwrap().item_atlases[2].is_some());
    assert_ne!(scene.publication(), before, "an edit advances the token");
    frames.frame(7, None);
    assert_eq!(frames.kept(), kept, "the edited frame is republished");
    assert!(
        frames
            .world
            .resource::<render_scene::HandRigScene>()
            .frame()
            .is_some_and(|frame| frame.item_atlases[2].is_none()),
        "republishing removes the unrelated background"
    );
}

/// A physics fraction may reach only final preparation. While the swing is still, the ready
/// source is drawn unchanged, so the frame poses the body once and an item placed by the
/// camera not at all.
#[test]
fn a_late_physics_fraction_does_not_sample_a_second_pose() {
    for (main, poses) in [("minecraft:shield", 1), ("minecraft:diamond_sword", 0)] {
        let mut frames = Frames::new(Some(main));
        let still = |fraction| {
            Some(actor_animation::LocalSwingProgress {
                bedrock: [0.0; 2],
                java: [0.0; 2],
                frame_alpha: Some(fraction),
            })
        };
        let sampled = |frames: &Frames| {
            frames
                .world
                .resource::<super::super::ActorFrameState>()
                .java_hand
                .native_pose
                .pose_samples
        };
        frames.frame(7, still(0.1));
        frames.frame(3, still(0.2));
        for fraction in [0.4, 0.6, 0.8] {
            let before = sampled(&frames);
            frames.frame(3, still(fraction));
            assert_eq!(sampled(&frames) - before, poses, "{main} at {fraction}");
            assert!(frames.drawn(), "{main} at {fraction}");
        }
    }
}

/// A moving swing that readiness already sees is sampled once per frame, within a tick and
/// across ticks, and draws exactly what sampling it again in final preparation draws.
#[test]
fn a_swinging_hand_is_sampled_once_and_draws_the_same() {
    use render_api::CombatVisuals::{Legacy112, Modern};
    // The 1.12 bare arm rests its bones, so it samples only its visibility.
    for (main, visuals, posed) in [
        (None, Modern, true),
        (None, Legacy112, false),
        (Some("minecraft:diamond_sword"), Legacy112, false),
        (Some("minecraft:bow"), Legacy112, true),
        (Some("minecraft:shield"), Legacy112, true),
        (Some(assets::facts::FILLED_MAP_IDENTIFIER), Legacy112, true),
    ] {
        let [mut early, mut late] = [(); 2].map(|()| {
            let mut frames = Frames::new(main);
            let mut user = ui::UserSettings::default();
            user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
            user.video.java_animations = false;
            user.video.combat_visuals = visuals;
            frames
                .world
                .resource_mut::<crate::camera::CameraSettingsAuthority>()
                .replace(2, &user)
                .unwrap();
            frames
        });
        let samples = |frames: &Frames| {
            let pose = &frames
                .world
                .resource::<super::super::ActorFrameState>()
                .java_hand
                .native_pose;
            [pose.layer_samples, pose.pose_samples]
        };
        for (frame, (millis, tick, swing, fraction)) in [
            (7, 1, [0.0, 0.0], 0.3),
            (3, 1, [0.0, 0.0], 0.5),
            (50, 2, [0.0, 0.25], 0.2),
            (3, 2, [0.0, 0.25], 0.6),
            (50, 3, [0.25, 0.5], 0.1),
            (4, 3, [0.25, 0.5], 0.7),
            (100, 5, [0.5, 0.75], 0.4),
        ]
        .into_iter()
        .enumerate()
        {
            let progress = actor_animation::LocalSwingProgress {
                bedrock: swing,
                java: swing,
                frame_alpha: Some(fraction),
            };
            let swing = super::super::LocalSwingFrame {
                authority: (
                    simulation_clock::identity::SessionGeneration::new(1),
                    simulation_clock::identity::PositionAuthorityGeneration::new(1),
                ),
                progress,
                motion: vec![actor_animation::LocalSwingMotionSample {
                    tick,
                    delta: [0.1, 0.0, 0.05],
                    yaw: 10.0 * tick as f32,
                    jumping: false,
                    progress,
                }],
            };
            let hits = |frames: &Frames| {
                frames
                    .world
                    .resource::<super::super::ActorFrameState>()
                    .hand_reuse
                    .readiness_hits
            };
            let before_hits = hits(&early);
            let before_reuses = late.reuses();
            let before = [&early, &late].map(samples);
            early.swing_frame(millis, swing.clone(), true);
            late.swing_frame(millis, swing, false);
            let context = format!("{main:?} {visuals:?} frame {frame}");
            if main == Some("minecraft:diamond_sword") && frame >= 2 {
                assert_eq!(hits(&early), before_hits + 1, "{context}");
                if frame == 3 || frame == 5 {
                    assert_eq!(late.reuses(), before_reuses + 1, "late swing {context}");
                }
            }
            if frame >= 2 {
                let taken = |frames: &Frames, before: [u64; 2]| {
                    let after = samples(frames);
                    [after[0] - before[0], after[1] - before[1]]
                };
                let posed = u64::from(posed);
                assert_eq!(taken(&early, before[0]), [1, posed], "{context}");
                assert_eq!(taken(&late, before[1]), [2, 2 * posed], "{context}");
            }
            let [drawn, expected] = [&early, &late].map(|frames| {
                let scene = frames.world.resource::<render_scene::HandRigScene>();
                &scene.frame().expect("the hand draws").rig
            });
            assert_eq!(drawn.instances, expected.instances, "{context}");
            assert_eq!(drawn.previous_bones, expected.previous_bones, "{context}");
            assert_eq!(drawn.current_bones, expected.current_bones, "{context}");
        }
    }
}

/// The actual readiness owner must keep the sword usable while the second hand is animated.
#[test]
fn enchanted_sword_admission_survives_a_totem_and_an_authored_shield() {
    for java in [false, true] {
        let mut frames = Frames::new(Some("minecraft:diamond_sword"));
        let mut user = ui::UserSettings::default();
        user.gameplay.default_perspective = semantic_input::PerspectiveMode::FirstPerson;
        user.video.java_animations = java;
        frames
            .world
            .resource_mut::<crate::camera::CameraSettingsAuthority>()
            .replace(2, &user)
            .unwrap();
        frames.input.main.as_mut().unwrap().enchanted = true;
        frames.hand_use.1 = Some(actor_animation::AttachableAnimationInput {
            first_person: true,
            is_local_player: true,
            ..Default::default()
        });
        for name in ["minecraft:totem_of_undying", "minecraft:shield"] {
            let mut off = frames.input.main.clone().unwrap();
            off.identifier = name.into();
            off.grip = assets::item::grip::builtin_item_grip(name);
            off.enchanted = false;
            if name == "minecraft:shield" {
                off.shield_pattern = Some(Arc::new(render_api::ShieldPattern {
                    base: 15,
                    layers: Arc::from([]),
                }));
            }
            frames.input.off = Some(off);
            let before = frames.reuses();
            frames.frame(3, None);
            assert_eq!(
                frames.reuses(),
                before,
                "a changed stack must be reselected"
            );
            let hits = frames.hits();
            frames.ready(4, None);
            let state = frames.world.resource::<super::super::ActorFrameState>();
            let source = state.hand_source.as_ref().unwrap();
            assert!(state.hand_is_active());
            assert_eq!(frames.hits(), hits + 1, "{name}, java={java}");
            let sword = &source.items[0].as_ref().unwrap().0.presentation.submission;
            assert_eq!(
                sword.material.glint.texture,
                render_model::GlintTexture::Item
            );
            let (layer, atlas) = source.items[1].as_ref().unwrap();
            if name == "minecraft:shield" {
                assert!(layer.ordinary_block.is_none());
                assert_eq!(&atlas.rgba8.range(0, 3)[..], assets::banner::color_rgb(15));
            } else {
                assert_eq!(frames.reuses(), before + 1);
            }
            frames.finish(None);
        }
    }
}

/// Use timing moves the acting sprite while both ordinary meshes remain admitted.
#[test]
fn eating_updates_either_grip_and_reloading_artwork_invalidates_the_source() {
    for off_hand in [false, true] {
        let mut frames = Frames::new(Some("minecraft:apple"));
        frames.input.off = frames.input.main.clone();
        let mut poses = Vec::new();
        for elapsed in [2, 3, 4] {
            frames.hand_use = (
                Some(32),
                Some(actor_animation::AttachableAnimationInput {
                    first_person: true,
                    is_local_player: true,
                    off_hand,
                    use_elapsed_ticks: Some(elapsed),
                    frame_alpha: 0.5,
                    max_use_ticks: 32,
                    ..Default::default()
                }),
            );
            frames.ready(4, None);
            let state = frames.world.resource::<super::super::ActorFrameState>();
            let source = state.hand_source.as_ref().unwrap();
            let layer = &source.items[usize::from(off_hand)].as_ref().unwrap().0;
            poses.push(layer.presentation.submission.input.current_bones[0]);
            frames.finish(None);
        }
        assert_ne!(poses[0], poses[2]);
        assert_eq!((frames.reuses(), frames.hits()), (2, 2));
        let artwork = frames
            .world
            .resource::<render_scene::ActorArtworkResource>()
            .clone();
        frames.world.insert_resource(artwork);
        frames.frame(4, None);
        assert_eq!((frames.reuses(), frames.hits()), (2, 2), "artwork reload");
        frames.frame(4, None);
        assert_eq!((frames.reuses(), frames.hits()), (3, 3));
    }
}

mod moving;

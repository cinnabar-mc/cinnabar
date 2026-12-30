//! Native local body and equipment share the physics-sampled attack parent.
use super::*;
use bevy::ecs::system::SystemState;
use bevy::math::{Quat, Vec3};
use bevy::prelude::{PerspectiveProjection, Projection, Time, Transform, World};
use bevy::time::Real;

#[derive(Clone, Copy, PartialEq)]
enum BodyCase {
    Native,
    Offset,
    JavaFallback,
    Emote,
    InvalidEmote,
    Persona,
    Coverage,
    CoverageEmpty,
    /// First person through a shader pack, whose shadow pass still draws the local body.
    PackShadow,
}

/// The origins the fixture's physics publishes for the view and the body.
const EYE: Vec3 = Vec3::new(0.0, 65.62, 0.0);
const FEET: Vec3 = Vec3::new(0.0, 64.0, 0.0);
/// What 32-bit rounding took from the fixture's view, as it does far from the origin.
const VIEW_REMAINDER: Vec3 = Vec3::new(0.002, 0.0, -0.003);

impl BodyCase {
    /// Cases whose first-person local body is published hidden from the camera.
    fn hidden_body(self) -> bool {
        matches!(
            self,
            Self::Coverage | Self::CoverageEmpty | Self::PackShadow
        )
    }
}

/// Runs the actual early and final publication owners with independent interpolation clocks.
fn assert_native_body_sample(equipment_parent: bool, case: BodyCase) {
    for duration in [6.0f32, 4.0, 8.0] {
        for (actor_alpha, physics_alpha) in [(0.1, 0.75), (0.9, 0.25)] {
            let ((mut stream, equipment, artwork, input), entities) = if case.hidden_body() {
                super::native_tests::fixture_with_hidden_body(
                    (case != BodyCase::CoverageEmpty).then_some("minecraft:shield"),
                )
            } else if case == BodyCase::Offset {
                super::native_tests::fixture_with_visibility(
                    Some("minecraft:shield"),
                    false,
                    false,
                    true,
                    false,
                    false,
                    Some("math.abs(query.camera_rotation(1) - 90) < 0.01"),
                    None,
                )
            } else {
                super::native_tests::fixture_with_appearance(
                    Some("minecraft:shield"),
                    false,
                    case == BodyCase::Persona,
                )
            };
            if case == BodyCase::JavaFallback {
                stream
                    .submit(
                        1,
                        protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                            protocol::ActorMetadataUpdateEvent {
                                dimension: 0,
                                runtime_id: 1,
                                metadata: Arc::from([protocol::ActorMetadata {
                                    key: 0,
                                    value: protocol::ActorMetadataValue::Flags(1 << 57),
                                }]),
                                properties: Arc::from([]),
                                tick: 0,
                            },
                        )),
                    )
                    .unwrap();
                stream.advance_actor_interpolation_frame(1);
                assert!(
                    stream
                        .authority()
                        .actor_rig(1)
                        .unwrap()
                        .java
                        .vanilla_posture
                );
            }
            let mut world = World::new();
            let mut time = Time::<Real>::default();
            time.advance_by(std::time::Duration::from_millis(50));
            world.insert_resource(time);
            world.insert_resource(equipment);
            world.insert_resource(render_scene::ActorArtworkResource(artwork));
            world.insert_resource(
                render_scene::ActorRenderScene::with_runtime_entity_assets(&entities).unwrap(),
            );
            world.insert_resource(
                super::super::HandRigBuilder::from_runtime_assets(&entities).unwrap(),
            );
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
            if matches!(case, BodyCase::Coverage | BodyCase::CoverageEmpty) {
                world.insert_resource(render_scene::mod_scene::ActorCoverageRequests {
                    connection: stream.authority().actor_session_id(),
                    dimension: stream.current_dimension(),
                    runtime_ids: vec![1],
                });
            }
            world.init_resource::<crate::local_player::LocalAvatarVisibilityCarrier>();
            let mut settings = crate::camera::CameraSettingsAuthority::default();
            let mut user = ui::UserSettings::default();
            user.gameplay.default_perspective = if case.hidden_body() {
                semantic_input::PerspectiveMode::FirstPerson
            } else {
                semantic_input::PerspectiveMode::ThirdPersonBack
            };
            user.video.java_animations = case == BodyCase::JavaFallback;
            settings.replace(1, &user).unwrap();
            if case == BodyCase::Offset {
                settings.set_view_yaw_offset(Some(90.));
            }
            world.insert_resource(settings);
            let mut view = crate::local_player::LocalViewPose::default();
            view.set_subject_position(EYE, FEET);
            view.set_exact_subject_position(
                EYE.as_dvec3() + VIEW_REMAINDER.as_dvec3(),
                FEET.as_dvec3() + VIEW_REMAINDER.as_dvec3(),
            );
            world.insert_resource(view);
            let camera = world
                .spawn((
                    Transform::default(),
                    Projection::Perspective(PerspectiveProjection::default()),
                    crate::camera::FlyCamera::default(),
                ))
                .id();
            if case == BodyCase::PackShadow {
                world
                    .entity_mut(camera)
                    .insert(render_scene::shaderpack::ShaderPackRendering);
            }
            let mut params = SystemState::<super::super::ActorFramePublication>::new(&mut world);
            let mut prepared_artwork = None;
            super::super::advance_actor_frame(
                super::super::ActorWorld {
                    stream: Some(&mut stream),
                    collisions: None,
                    entity_assets: Some(&entities),
                    pack_entities: None,
                    session_items: None,
                    prepared_actor_artwork: &mut prepared_artwork,
                },
                super::super::ActorFrameInput {
                    cosmetics: Vec::new(),
                    local_feed: None,
                    predicted_eye: Some(EYE.to_array()),
                    predicted_feet: Some(FEET.to_array()),
                    local_equipment: (input.clone()).into(),
                    uses_offhand: false,
                    swing_progress: None,
                    renders_game: true,
                    hide_hand: false,
                    remote_emotes: Vec::new(),
                    remote_hats: Default::default(),
                    custom_emote: match case {
                        BodyCase::Emote => Some((cosmetics::test_support::playback_emote(), 0.1)),
                        BodyCase::InvalidEmote => {
                            Some((cosmetics::test_support::playback_emote(), -1.0))
                        }
                        _ => None,
                    },
                },
                |_| {},
                |_, _| (None, None),
                params.get_mut(&mut world).unwrap(),
            );
            if case == BodyCase::Offset {
                assert!(
                    stream
                        .authority()
                        .actor_render_frame(actor_alpha)
                        .visibility(1)
                        .unwrap()
                        .hide_held_items
                        == Some(true),
                    "early animation queries must use the presented heading"
                );
                let state = world.resource::<super::super::ActorFrameState>();
                assert!((state.captured_sampling_camera.unwrap().0[1] - 90.).abs() < 0.01);
                assert_eq!(
                    world
                        .resource::<crate::local_player::LocalViewPose>()
                        .rotation(),
                    Quat::IDENTITY
                );
            }
            world
                .resource_mut::<super::super::ActorFrameState>()
                .step
                .as_mut()
                .unwrap()
                .partial_tick = actor_alpha;
            let swing = actor_animation::LocalSwingProgress {
                bedrock: [1.0 / duration, 2.0 / duration],
                java: [1.0 / duration, 2.0 / duration],
                frame_alpha: Some(physics_alpha),
            };
            super::super::prepare_actor_render_frame(
                super::super::ActorWorld {
                    stream: Some(&mut stream),
                    collisions: None,
                    entity_assets: Some(&entities),
                    pack_entities: None,
                    session_items: None,
                    prepared_actor_artwork: &mut prepared_artwork,
                },
                Some(swing),
                |_, _, _, _| false,
                None,
                params.get_mut(&mut world).unwrap(),
            );
            if case == BodyCase::Offset {
                assert!(
                    stream
                        .authority()
                        .actor_render_frame(actor_alpha)
                        .visibility(1)
                        .unwrap()
                        .hide_held_items
                        == Some(true),
                    "final rendering must retain the presented heading"
                );
            }
            let rig = stream.authority().actor_rig(1).unwrap();
            let actor = stream.authority().actor(1).unwrap();
            let committed = (
                rig.completed_tick,
                rig.previous.to_vec(),
                rig.current.to_vec(),
            );
            let stats = stream.authority().actor_animation_stats();
            let body = world
                .resource::<super::super::PreparedActorPublication>()
                .submissions()
                .unwrap()
                .iter()
                .find(|draw| draw.input.identity.layer == render_model::ACTOR_LAYER_BODY)
                .unwrap()
                .clone();
            for draw in world
                .resource::<super::super::PreparedActorPublication>()
                .submissions()
                .unwrap()
            {
                assert_eq!(
                    draw.position_remainder,
                    VIEW_REMAINDER.to_array(),
                    "layer {} must be drawn at the view's exact feet",
                    draw.input.identity.layer
                );
            }
            if case.hidden_body() {
                if case == BodyCase::PackShadow {
                    let pending = world
                        .resource::<super::super::PreparedActorPublication>()
                        .0
                        .as_ref()
                        .unwrap();
                    assert!(
                        pending.mask_only_runtime_ids.contains(&1),
                        "the first-person body reaches only the pack's shadow pass"
                    );
                }
                let full = crate::presentation::actors::convert_bones(
                    stream.authority().actor_ui_pose(1).unwrap(),
                )
                .unwrap();
                let body_bone = rig
                    .bone_names
                    .iter()
                    .position(|name| name.as_ref() == "body")
                    .unwrap();
                assert_ne!(
                    full[body_bone],
                    crate::presentation::actors::convert_bones(rig.current).unwrap()[body_bone],
                    "fixture must hide the body in first person"
                );
                assert_eq!(
                    body.input.current_bones, full,
                    "coverage must use the retained full-body pose"
                );
                let hand = world
                    .resource::<render_scene::HandRigScene>()
                    .frame()
                    .expect("first-person hand remains available");
                assert!(!hand.rig.instances.is_empty());
                let unchanged = stream.authority().actor_rig(1).unwrap();
                assert_eq!(
                    (
                        unchanged.completed_tick,
                        unchanged.previous.to_vec(),
                        unchanged.current.to_vec()
                    ),
                    committed
                );
                continue;
            }
            if case == BodyCase::Emote {
                let pose = actor_animation::sample_custom_emote(
                    &rig,
                    cosmetics::test_support::playback_emote(),
                    0.1,
                    0.1,
                )
                .unwrap();
                assert_eq!(
                    body.input.current_bones,
                    crate::presentation::actors::convert_bones(&pose.current).unwrap()
                );
                assert_eq!(
                    world
                        .resource::<super::super::ActorFrameState>()
                        .java_hand
                        .native_pose
                        .sample_work,
                    (0, 0),
                    "successful emotes discard native body sampling"
                );
                continue;
            }
            let presentation = crate::presentation::actors::actor_rig_presentation(
                &rig,
                actor,
                stream.authority().actor_player_profile(1),
                actor_alpha,
            )
            .unwrap();
            let camera = world
                .resource::<super::super::ActorFrameState>()
                .captured_sampling_camera;
            let mut reference = NativePoseCache::default();
            let [previous, current] = reference
                .sample(&stream, &presentation, None, None, actor_alpha, camera)
                .unwrap();
            let arm = rig
                .bone_names
                .iter()
                .position(|name| name.as_ref() == "rightarm")
                .unwrap();
            let expected =
                Quat::from_rotation_x(-((1.0 + physics_alpha) / duration) * 80.0f32.to_radians());
            assert!(Quat::from_array(current[arm].rotation).abs_diff_eq(expected, 1e-5));
            if equipment_parent {
                let item_parent = rig
                    .bone_names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case("rightItem"))
                    .unwrap();
                assert_eq!(previous, current, "the body publishes one sampled frame");
                // The zero-pivot item retains the model origin beneath rightItem,
                // with no fallback grip rotation or scale.
                let parent = current[item_parent];
                let rotation = Quat::from_array(parent.rotation);
                let origin = Vec3::from_slice(&parent.translation_scale[..3])
                    + rotation
                        * (-Vec3::Y
                            * actor_animation::MODEL_PART_ORIGIN_Y
                            * assets::gui_item::SHIELD_MODEL_UNIT);
                let mut equipment = world
                    .resource::<super::super::PreparedActorPublication>()
                    .submissions()
                    .unwrap()
                    .iter()
                    .filter(|draw| draw.input.identity.layer != render_model::ACTOR_LAYER_BODY);
                let actual = equipment.next().expect("native held equipment");
                assert!(equipment.next().is_none(), "one identity-pose held model");
                for bones in [&actual.input.previous_bones, &actual.input.current_bones] {
                    assert_eq!(bones.len(), 1, "one bound item root");
                    assert!(
                        Quat::from_array(bones[0].rotation).abs_diff_eq(rotation, 1e-6),
                        "native equipment parent rotation duration {duration}"
                    );
                    assert!(
                        Vec3::from_slice(&bones[0].translation_scale[..3])
                            .abs_diff_eq(origin, 1e-6),
                        "native equipment parent origin duration {duration}"
                    );
                    assert_eq!(bones[0].translation_scale[3], 1.0);
                    assert_eq!(bones[0].axis_scale, render_model::UNIT_AXIS_SCALE);
                }
            } else {
                assert!(
                    Quat::from_array(body.input.current_bones[arm].rotation)
                        .abs_diff_eq(expected, 1e-5),
                    "native third-person arm must use physics {physics_alpha}, not actor {actor_alpha}, duration {duration}: {:?}",
                    body.input.current_bones[arm].rotation
                );
                assert_eq!(body.input.previous_bones, previous);
                assert_eq!(body.input.current_bones, current);
            }
            if case == BodyCase::Persona {
                assert_eq!(
                    rig.skin_layers.len(),
                    1,
                    "synthetic animated skin is admitted"
                );
                let layer = world
                    .resource::<super::super::PreparedActorPublication>()
                    .submissions()
                    .unwrap()
                    .iter()
                    .find(|draw| {
                        crate::presentation::skin_layers::is_skin_layer(draw.input.identity.layer)
                    })
                    .unwrap();
                assert!(
                    Quat::from_array(layer.input.current_bones[0].rotation)
                        .abs_diff_eq(expected, 1e-5),
                    "native persona layer must use physics {physics_alpha}, not actor {actor_alpha}: {:?}",
                    layer.input.current_bones[0].rotation
                );
                assert!(
                    Quat::from_array(layer.input.previous_bones[0].rotation)
                        .abs_diff_eq(expected, 1e-5)
                );
                assert_ne!(
                    layer.input.current_bones[0].translation_scale,
                    body.input.current_bones[arm].translation_scale,
                    "layer retains its own geometry pivot"
                );
            }
            let mut repeated = presentation.clone();
            {
                let mut state = world.resource_mut::<super::super::ActorFrameState>();
                let work = state.java_hand.native_pose.sample_work;
                assert_eq!(work.0, 1, "only the native body consumer samples the frame");
                let allocations = test_alloc::thread_allocations();
                state
                    .java_hand
                    .native_pose
                    .apply_body(&stream, &mut repeated, actor_alpha, camera);
                assert_eq!(state.java_hand.native_pose.sample_work, work);
                assert_eq!(test_alloc::thread_allocations(), allocations);
            }
            let unchanged = stream.authority().actor_rig(1).unwrap();
            assert_eq!(
                (
                    unchanged.completed_tick,
                    unchanged.previous.to_vec(),
                    unchanged.current.to_vec()
                ),
                committed
            );
            assert_eq!(stream.authority().actor_animation_stats(), stats);
        }
    }
}

#[test]
fn native_third_person_body_samples_the_physics_swing_without_committing_state() {
    assert_native_body_sample(false, BodyCase::Native);
}

#[test]
fn native_third_person_equipment_samples_the_complete_physics_parent() {
    assert_native_body_sample(true, BodyCase::Native);
}

#[test]
fn native_third_person_java_native_fallback_samples_physics_phase() {
    assert_native_body_sample(false, BodyCase::JavaFallback);
}

#[test]
fn native_third_person_successful_emote_discards_no_native_sampling_work() {
    assert_native_body_sample(false, BodyCase::Emote);
}

#[test]
fn native_third_person_invalid_emote_keeps_native_sampling() {
    assert_native_body_sample(false, BodyCase::InvalidEmote);
}

#[test]
fn native_third_person_persona_layer_samples_its_own_physics_pose() {
    assert_native_body_sample(false, BodyCase::Persona);
}

#[test]
fn first_person_coverage_uses_full_body_pose_without_changing_hand_or_actor_state() {
    assert_native_body_sample(false, BodyCase::Coverage);
    assert_native_body_sample(false, BodyCase::CoverageEmpty);
}

/// Shader packs draw the player into their shadow map in first person, as Iris does.
#[test]
fn first_person_shader_pack_keeps_a_shadow_only_full_body() {
    assert_native_body_sample(false, BodyCase::PackShadow);
}

/// Both animation stages and native pose sampling follow the camera without changing aim.
#[test]
fn yaw_offset_reaches_actor_queries_and_sampling_without_changing_player_aim() {
    assert_native_body_sample(false, BodyCase::Offset);
}

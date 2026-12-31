//! First-person hand frame publication, including independent main/offhand artwork.

use super::*;
use crate::presentation::equipment::ActorEquipmentInput;
use crate::presentation::{
    actors::{ActorRigPresentation, rig_world_from_actor},
    equipment::{FirstPersonArms, FirstPersonHand, FirstPersonItem, Undrawn},
};
use bevy::math::Mat4;
use render_model::{ActorRigSubmission, HandItemAtlas, HandRigLight};

#[cfg(test)]
mod bootstrap_tests;
#[cfg(test)]
mod item_switch_tests;
#[cfg(test)]
mod lighting_tests;
mod maps;
#[cfg(test)]
mod maps_tests;
mod models;
#[cfg(test)]
mod models_tests;
pub(super) use models::take_held;
mod native_pose;
#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod remote_body_tests;
#[cfg(test)]
mod reuse_tests;
#[cfg(test)]
mod shield_tests;
#[cfg(test)]
mod spear_tests;
#[cfg(test)]
mod third_person_tests;
#[cfg(test)]
mod visibility_tests;
pub(super) use native_pose::NativePoseCache;

/// Vanilla draws the first-person rig in view space as a zero-yaw actor, feet one eye height
/// below the camera; the pack's first-person arm offsets are authored for that facing.
pub(super) fn hand_camera_from_rig(scale: f32, motion: Mat4) -> [[f32; 4]; 3] {
    let rows = rig_world_from_actor(
        [
            0.0,
            -crate::local_player::LOCAL_AVATAR_EYE_HEIGHT_BLOCKS,
            0.0,
        ],
        0.0,
        scale,
    );
    let placement = Mat4::from_cols_array_2d(&[
        [rows[0][0], rows[1][0], rows[2][0], 0.0],
        [rows[0][1], rows[1][1], rows[2][1], 0.0],
        [rows[0][2], rows[1][2], rows[2][2], 0.0],
        [rows[0][3], rows[1][3], rows[2][3], 1.0],
    ]);
    // The vanilla first-person actor root retains its 1/128-model-unit lift
    // after the player model scale.
    camera_space_rows(motion * placement * Mat4::from_translation(bevy::math::Vec3::Y / 128.0))
}

pub(super) fn camera_space_rows(matrix: Mat4) -> [[f32; 4]; 3] {
    let composed = matrix.transpose().to_cols_array_2d();
    [composed[0], composed[1], composed[2]]
}

/// Resolves one hand's actual sheet, including shield cloth on either animation route. The atlas
/// holds only the layer the item samples, which becomes its layer zero. A pack model draws with
/// the actor shader from its shared page instead, unless its sheet is composed here, on no page.
pub(super) fn decorated_item_atlas(
    equipment: &mut EquipmentRuntime,
    item: &crate::presentation::equipment::WornItem,
    layer: &mut FirstPersonItem,
    artwork: &render_model::ActorArtworkPages,
) -> Option<HandItemAtlas> {
    if !layer.pack_model {
        layer.overlays.clear();
    }
    let atlas = if let Some((raster, rig)) = equipment
        .trim_raster(
            item,
            artwork,
            layer.presentation.location,
            layer.presentation.submission.input.rig,
            (layer.presentation.submission.tint != 0).then(|| {
                let [r, g, b, _] = layer.presentation.submission.tint.to_le_bytes();
                assets::item::trim::Dye {
                    rgb: [r, g, b],
                    alpha: assets::item::trim::DyeAlpha::Coverage,
                }
            }),
            None,
        )
        .or_else(|| {
            equipment.shield_raster(
                item,
                artwork,
                layer.presentation.location,
                layer.presentation.submission.input.rig,
            )
        }) {
        layer.presentation.submission.input.rig = rig;
        layer.pack_model = false;
        HandItemAtlas {
            animation: None,
            width: raster.width,
            height: raster.height,
            layers: 1,
            rgba8: raster.rgba8.into(),
        }
    } else {
        item_atlas(layer, artwork)?
    };
    if !layer.pack_model {
        layer.presentation.location.layer = 0;
        layer.presentation.submission.texture_layer = 0;
    }
    Some(atlas)
}

/// Builds and publishes the local player's first-person rig for the near-camera pass, or clears
/// it when not in first person, when the look FOV is unavailable, or when no skin resolved.
/// A frame the scene already holds is left untouched, so the render world keeps its copy.
#[allow(clippy::too_many_arguments)]
pub(super) fn publish_hand_rig(
    builder: &mut ActorRigFrameBuilder,
    scene: &mut ResMut<HandRigScene>,
    published: &mut super::hand_publication::PublishedHand,
    revision: &mut u64,
    (source, retained): (Option<&HandSource>, bool),
    fov_radians: Option<f32>,
    mut light: HandRigLight,
    (partial_tick, glint): (f32, Option<&render_scene::UiGlintSettings>),
) {
    // The previous frame's own source, unchanged but for its motion, needs no rebuilt inputs.
    let quick = super::hand_publication::QuickKey::new(
        source.map(|source| source.motion),
        light,
        fov_radians,
        builder.geometry_revision(),
        glint,
    );
    let quick_hit = retained && published.holds_quick(&quick, scene.publication());
    #[cfg(test)]
    {
        published.quick_kept += u64::from(quick_hit);
    }
    // Debug and test builds check the quick decision against the full comparison below.
    #[cfg(not(any(test, debug_assertions)))]
    if quick_hit {
        return;
    }
    let Some((source, fov, skin)) = source
        .zip(fov_radians)
        .and_then(|(source, fov)| Some((source, fov, source.presentation.skin_rgba8.clone()?)))
    else {
        published.record(None, None);
        if scene.is_active() {
            scene.clear();
        }
        return;
    };
    let submissions = source
        .all_submissions()
        .map(|mut submission| {
            super::equipment_layers::animate_glint(&mut submission, partial_tick, glint);
            submission
        })
        .collect();
    let mut atlases = [None, None];
    for (index, entry) in source.items.iter().enumerate() {
        if let Some((layer, atlas)) = entry {
            light.java_normal_axes[index + 1] = layer.java_normal_axis.extend(0.0).to_array();
            light.emitted_light[index + 1] = u32::from(layer.emitted_light);
            atlases[index] = Some(atlas.clone());
        }
    }
    let inputs = super::hand_publication::Inputs::new(
        submissions,
        (source, skin.clone()),
        (light, fov, builder.geometry_revision()),
        atlases.clone(),
    );
    let held = published.holds(&inputs, scene.publication());
    #[cfg(any(test, debug_assertions))]
    assert!(
        !quick_hit || held,
        "a quickly kept frame must match its full inputs"
    );
    if held {
        published.record_quick(quick);
        #[cfg(any(test, debug_assertions))]
        {
            let fresh = builder.build(partial_tick, None, inputs.submissions().iter().cloned());
            assert!(
                scene.frame().is_some_and(|held| {
                    super::hand_publication::same_frame(&held.rig, &fresh)
                        && held.skin == skin
                        && held.light == light
                        && held.fov_radians.to_bits() == fov.to_bits()
                }),
                "a kept first-person frame must draw what a rebuilt one draws"
            );
        }
        return;
    }
    let frame = builder.build(partial_tick, None, inputs.submissions().iter().cloned());
    *revision = revision.wrapping_add(1).max(1);
    if scene.publish(frame, skin, light, fov, *revision) {
        scene.set_item_atlases(atlases);
        scene.set_item_glint(source.item_glint.clone());
        scene.set_map_background(source.maps.background.clone());
        published.record(Some(inputs), scene.publication());
        published.record_quick(quick);
    } else {
        published.record(None, None);
    }
}

/// The arm's state at `partial_tick` between the rig's last two ticks, as vanilla's first-person
/// pass interpolates it: the swing wraps forward past its end, and an eat or drink use of
/// `consume_ticks` counts from its first using tick.
pub(super) fn hand_progress(
    hand: [actor_animation::HandPhase; 2],
    consume_ticks: Option<u32>,
    partial_tick: f32,
) -> FirstPersonHand {
    let [previous, current] = hand;
    let mut swing = current.attack_time - previous.attack_time;
    if swing < 0.0 {
        swing += 1.0;
    }
    FirstPersonHand {
        swing: previous.attack_time + swing * partial_tick,
        equip: previous.arm_height + (current.arm_height - previous.arm_height) * partial_tick,
        consume: consume_ticks
            .filter(|_| current.use_ticks > 0)
            .map(|ticks| (current.use_ticks as f32 - 1.0 + partial_tick, ticks as f32)),
        aspect: 1.0,
    }
}

/// The local eat or drink use's position for `consume_ticks`, in ticks since it began, with the
/// use's duration: the use's elapsed ticks and frame fraction both come from the local physics
/// clock that times it. Adding the actor clock's fraction to them instead jumps the food back
/// and forth at tick boundaries.
pub(super) fn local_consume(
    item_animation: Option<&actor_animation::AttachableAnimationInput<'_>>,
    consume_ticks: Option<u32>,
) -> Option<(f32, f32)> {
    let ticks = consume_ticks? as f32;
    let input = item_animation?;
    let alpha = if input.frame_alpha.is_finite() {
        input.frame_alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(((input.use_elapsed_ticks? as f32 + alpha).min(ticks), ticks))
}

/// What the first-person pass draws: arm-masked body pose and/or a held item with its atlas page
/// and whether its bone is in camera space.
pub(super) struct HandSource {
    /// Last native sprite transform inputs. View motion is applied separately at publication.
    pub(super) native_sprite: Option<(FirstPersonHand, render_api::CombatVisuals, u32)>,
    pub(super) presentation: ActorRigPresentation,
    pub(super) visibility: actor_animation::RenderVisibility,
    pub(super) body: Option<ActorRigSubmission>,
    /// The skin again for each further pack controller drawing it, such as one arm each.
    pub(super) skins: Vec<ActorRigSubmission>,
    /// Whether a pack leaves an empty hand no arm, which no fallback arm then replaces.
    pub(super) hides_empty_hand: bool,
    /// Equipped items the pack explicitly chose not to draw.
    pub(super) hidden_items: [bool; 2],
    pub(super) items: [Option<(FirstPersonItem, HandItemAtlas)>; 2],
    pub(super) maps: maps::MapLayers,
    /// Models and textures a pack's controllers draw on the player besides its skin.
    pub(super) models: Vec<(ActorRigSubmission, render_model::ActorArtworkLocation)>,
    /// Every controller layer of the pack models the hands hold.
    pub(super) held_models: Vec<(ActorRigSubmission, render_model::ActorArtworkLocation)>,
    /// The held-item glint raster, bound whenever an item draws with the glint material.
    pub(super) item_glint: Option<render_model::EquipmentRaster>,
    /// View-space hurt tilt, walk bob and sway applied before the rig placement.
    pub(super) motion: Mat4,
    /// Camera from the body's rig frame under the selected bare-arm stack.
    pub(super) body_camera: Option<Mat4>,
}

impl HandSource {
    /// Actor-pass models and intentional suppression need no near-camera geometry.
    pub(super) fn ready_without_builder(&self) -> bool {
        self.draws_models()
            || self.hides_empty_hand
            || self.visibility.hides_body()
            || self.visibility.hides_held_items()
    }

    /// Applies the owner's render policy to every held representation, including map paper.
    pub(super) fn apply_visibility(&mut self, visibility: actor_animation::RenderVisibility) {
        self.visibility = visibility;
        if visibility.hides_body() {
            self.body = None;
            self.skins.clear();
            self.models.clear();
        }
        if visibility.hides_held_items() {
            self.items = [None, None];
            self.held_models.clear();
            self.maps = Default::default();
            self.item_glint = None;
        }
    }

    /// Includes each received map's paper with the current camera motion, and every skin layer.
    pub(super) fn all_submissions(&self) -> impl Iterator<Item = ActorRigSubmission> + '_ {
        self.maps
            .paper
            .iter()
            .flatten()
            .map(|(paper, camera)| {
                let mut paper = paper.clone();
                paper.world_from_actor = camera_space_rows(self.motion * *camera);
                paper.position_remainder = [0.0; 3];
                paper
            })
            .chain(self.submissions().into_iter().flatten())
            .chain(self.skins.iter().map(move |skin| ActorRigSubmission {
                world_from_actor: self.rig_placement(),
                position_remainder: [0.0; 3],
                texture_layer: 0,
                ..skin.clone()
            }))
    }

    /// Camera from the player's rig, for whatever follows its native pose.
    fn rig_placement(&self) -> [[f32; 4]; 3] {
        hand_camera_from_rig(self.presentation.authored_scale, self.motion)
    }

    /// Places the exact body/item submissions shared by validation and final construction.
    pub(super) fn submissions(&self) -> [Option<ActorRigSubmission>; 3] {
        let placement = self.rig_placement();
        let body = self.body.clone().map(|mut body| {
            body.world_from_actor = self
                .body_camera
                .map_or(placement, |camera| camera_space_rows(self.motion * camera));
            body.position_remainder = [0.0; 3];
            body.texture_layer = 0;
            body
        });
        let items = std::array::from_fn::<_, 2, _>(|index| {
            let (layer, _) = self.items[index].as_ref()?;
            let mut item = layer.presentation.submission.clone();
            item.world_from_actor = match layer.java_camera {
                Some(camera) => camera_space_rows(self.motion * camera),
                None if layer.camera_space => camera_space_rows(self.motion),
                None => placement,
            };
            item.position_remainder = [0.0; 3];
            item.texture_layer = layer.presentation.location.layer()
                | render_model::HAND_ITEM_LAYER_FLAG
                | layer.alpha_mode.texture_layer_flag()
                | if index == 1 {
                    render_model::HAND_OFFHAND_LAYER_FLAG
                } else {
                    0
                };
            Some(item)
        });
        let [main, off] = items;
        [body, main, off]
    }
}

/// Checks the same bounded near-camera draws without building a second frame.
pub(super) fn is_ready(
    builder: &ActorRigFrameBuilder,
    source: Option<&HandSource>,
    fov: Option<f32>,
) -> bool {
    let (Some(source), Some(fov)) = (source, fov) else {
        return false;
    };
    let Some(skin) = source.presentation.skin_rgba8.as_ref() else {
        return false;
    };
    HandRigScene::accepts_skin_and_fov(skin, fov)
        && (source.ready_without_builder()
            || source
                .all_submissions()
                .any(|draw| builder.can_draw_submission(&draw)))
}

/// Inputs shared by the built-in hand stacks and authored attachables.
#[derive(Clone)]
pub(super) struct HandInputs<'a> {
    pub(super) stream: &'a WorldStream,
    pub(super) presentation: ActorRigPresentation,
    pub(super) equipment_input: &'a ActorEquipmentInput,
    pub(super) owner_equipment: &'a ActorEquipmentInput,
    pub(super) consume_ticks: Option<u32>,
    pub(super) item_animation: Option<actor_animation::AttachableAnimationInput<'static>>,
    pub(super) alpha: f32,
    pub(super) artwork: &'a render_model::ActorArtworkPages,
    pub(super) motion: Mat4,
    pub(super) sampling_camera: Option<([f32; 2], [f32; 3])>,
    /// Viewport width over height for the first-person eating offset.
    pub(super) aspect: f32,
}

impl HandInputs<'_> {
    /// Only the acting hand raises food, even if both held stacks are edible.
    pub(super) fn consumption_for(&self, offhand: bool) -> Option<u32> {
        self.consume_ticks
            .filter(|_| self.item_animation.is_some_and(|input| input.off_hand) == offhand)
    }

    /// Follow the accepted use clock, independently of the main hand's equip transition.
    pub(super) fn offhand_consume(&self) -> Option<(f32, f32, f32)> {
        let (elapsed, duration) =
            local_consume(self.item_animation.as_ref(), self.consumption_for(true))?;
        Some((elapsed, duration, self.aspect))
    }
}

/// Whether the camera alone places everything this hand shows, so no sampled bone reaches a draw.
/// An ordinary main item also hides the arms, unless it turns out to have no artwork.
pub(super) fn draws_in_camera_space(
    rig: &actor_animation::ActorRigSnapshot<'_>,
    input: &ActorEquipmentInput,
    equipment: &EquipmentRuntime,
) -> bool {
    let ordinary = |item: &crate::presentation::equipment::WornItem| {
        item.identifier.as_ref() != assets::facts::FILLED_MAP_IDENTIFIER
            && (equipment.draws_in_camera_space(item) || equipment.stable_player_icon(item))
    };
    rig.held_item_scale.is_none()
        && input.main.as_ref().is_some_and(ordinary)
        && input.off.as_ref().is_none_or(ordinary)
}

/// Builds vanilla arms and attachables with the displayed stack and its actual owner.
pub(super) fn vanilla_hand_source(
    mut inputs: HandInputs<'_>,
    equipment: &mut EquipmentRuntime,
    hand: FirstPersonHand,
    native_pose: &mut NativePoseCache,
    java_mode: bool,
    main_selection: Option<(
        &crate::presentation::equipment::HeldSelection,
        actor_animation::AttachableAnimationInput<'_>,
    )>,
) -> Option<HandSource> {
    let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
    let stream = inputs.stream;
    let mut rig = stream.authority().actor_rig(runtime_id)?;
    // Java body, arm and item poses win over the combat profile, including native fallbacks.
    let legacy = !java_mode
        && stream
            .authority()
            .actor(runtime_id)
            .is_some_and(|actor| rig.animation_variables.uses_legacy_hand(actor));
    let bare = legacy && inputs.equipment_input.main.is_none();
    let unposed = !java_mode
        && main_selection.is_none()
        && draws_in_camera_space(&rig, inputs.equipment_input, equipment);
    if !unposed && (!bare || inputs.equipment_input.off.is_some()) {
        native_pose.apply(&mut inputs);
        rig.held_item_scale = native_pose.held_item_scale;
    }
    let offhand_consume = inputs.offhand_consume();
    let mut map_inputs = inputs.clone();
    let HandInputs {
        stream,
        presentation,
        equipment_input,
        owner_equipment,
        item_animation,
        alpha,
        artwork,
        motion,
        ..
    } = inputs;
    let profile = if legacy {
        render_api::CombatVisuals::Legacy112
    } else {
        render_api::CombatVisuals::Modern
    };
    let body_camera =
        bare.then(|| render_model::legacy_combat::legacy_first_person_arm(hand.swing, hand.equip));
    let mut hidden_items = [false; 2];
    let mut items = std::array::from_fn(|index| {
        let item = [equipment_input.main.as_ref(), equipment_input.off.as_ref()][index]?;
        if item.identifier.as_ref() == assets::facts::FILLED_MAP_IDENTIFIER {
            return None;
        }
        let mut icon_fallback = false;
        // A disabled pack model still selects its icon instead of the ordinary block mesh.
        let modern = item_animation
            .filter(|_| !unposed || !equipment.draws_in_camera_space(item))
            .and_then(|mut render_input| {
                render_input.frame_alpha = alpha;
                let render_input = attachable_hand_input(
                    equipment_input,
                    owner_equipment,
                    render_input,
                    index == 1,
                );
                let actor = stream.authority().actor(runtime_id)?;
                let selection;
                let (selected, selected_input) =
                    if let Some(retained) = main_selection.filter(|_| index == 0) {
                        retained
                    } else {
                        selection =
                            equipment.select_held_item(item, actor, &rig, render_input, java_mode);
                        (&selection, render_input)
                    };
                icon_fallback = selected.uses_icon_fallback();
                if !selected.has_model() {
                    return None;
                }
                let layer = equipment.first_person_selected_attachable(
                    &presentation.submission,
                    item,
                    selected,
                    actor,
                    &rig,
                    selected_input,
                    None,
                );
                hidden_items[index] = matches!(layer, Err(Undrawn::Hidden));
                layer.ok()
            });
        if hidden_items[index] {
            return None;
        }
        let mut layer = modern.or_else(|| {
            if index == 0 {
                if icon_fallback {
                    equipment.first_person_item_icon_with_use(
                        &presentation.submission,
                        item,
                        hand,
                        profile,
                        item_animation
                            .map(|input| {
                                attachable_hand_input(
                                    equipment_input,
                                    owner_equipment,
                                    input,
                                    false,
                                )
                            })
                            .map(|input| actor_animation::AttachableAnimationInput {
                                held_item_scale: rig.held_item_scale,
                                ..input
                            })
                            .unwrap_or(actor_animation::AttachableAnimationInput {
                                held_item_scale: rig.held_item_scale,
                                ..Default::default()
                            }),
                    )
                } else {
                    equipment.first_person_item_with_use(
                        &presentation.submission,
                        item,
                        hand,
                        profile,
                        item_animation
                            .map(|input| {
                                attachable_hand_input(
                                    equipment_input,
                                    owner_equipment,
                                    input,
                                    false,
                                )
                            })
                            .map(|input| actor_animation::AttachableAnimationInput {
                                held_item_scale: rig.held_item_scale,
                                ..input
                            })
                            .unwrap_or(actor_animation::AttachableAnimationInput {
                                held_item_scale: rig.held_item_scale,
                                ..Default::default()
                            }),
                    )
                }
            } else {
                equipment.first_person_offhand_with_use(
                    &presentation.submission,
                    item,
                    icon_fallback,
                    item_animation.unwrap_or_default().for_hand(true),
                    offhand_consume,
                )
            }
        })?;
        let atlas = decorated_item_atlas(equipment, item, &mut layer, artwork)?;
        Some((layer, atlas))
    });
    let maps = maps::layers(
        &map_inputs,
        equipment,
        hand,
        &mut native_pose.maps,
        &mut items,
    );
    let arms = FirstPersonArms::for_hands(
        equipment_input
            .main
            .as_ref()
            .map(|item| item.identifier.as_ref()),
        equipment_input
            .off
            .as_ref()
            .map(|item| item.identifier.as_ref()),
    )
    .with_undrawn_main(items[0].is_some() || hidden_items[0]);
    let held_models = models::take_held(&mut items);
    let presentation = if unposed && (arms.right || arms.left) {
        // The main item has no artwork, so the posed arm shows in its place.
        native_pose.apply(&mut map_inputs);
        map_inputs.presentation
    } else {
        presentation
    };
    let body = if bare {
        // The right arm uses rest geometry; offhand items retain their sampled native parent.
        let mut arm = presentation.submission.clone();
        let rest = native_pose.rest_pose(&rig)?;
        arm.input.previous_bones = Arc::clone(&rest);
        arm.input.current_bones = rest;
        equipment.mask_first_person(&arm, arms)
    } else {
        equipment.mask_first_person(&presentation.submission, arms)
    };
    (body.is_some()
        || hidden_items[0]
        || !held_models.is_empty()
        || items.iter().any(Option::is_some)
        || maps.paper.iter().any(Option::is_some))
    .then_some(HandSource {
        native_sprite: None,
        visibility: Default::default(),
        presentation,
        body,
        skins: Vec::new(),
        hides_empty_hand: false,
        hidden_items,
        items,
        maps,
        models: Vec::new(),
        held_models,
        item_glint: artwork.item_glint.clone(),
        motion,
        body_camera,
    })
}

/// An outgoing main draw stays idle in its retained item frame; the offhand reads the actual
/// owner's equipment and main-hand use timing.
pub(super) fn attachable_hand_input<'a>(
    rendered: &'a ActorEquipmentInput,
    owner: &'a ActorEquipmentInput,
    timing: actor_animation::AttachableAnimationInput<'a>,
    off_hand: bool,
) -> actor_animation::AttachableAnimationInput<'a> {
    let selected = match (rendered.main.as_ref(), owner.main.as_ref()) {
        (Some(rendered), Some(owner)) => {
            rendered.identifier == owner.identifier
                && rendered.damage.unwrap_or(rendered.metadata)
                    == owner.damage.unwrap_or(owner.metadata)
        }
        (None, None) => true,
        _ => false,
    };
    let timing = if off_hand || selected {
        timing
    } else {
        actor_animation::AttachableAnimationInput {
            animation_frame: 0,
            use_elapsed_ticks: None,
            hand_charged: false,
            ..timing
        }
    };
    let equipment = if off_hand { owner } else { rendered };
    equipment.attachable_input(timing.for_hand(off_hand))
}

/// The one artwork layer an item samples. Its shared page can hold 32 MiB of other items, which
/// the hand pass never reads: each held item is one submission of one texture layer.
pub(super) fn item_atlas(
    layer: &FirstPersonItem,
    artwork: &render_model::ActorArtworkPages,
) -> Option<HandItemAtlas> {
    let location = layer.presentation.location;
    let page = usize::from(location.page()).checked_sub(1)?;
    let page = artwork.pages().get(page)?;
    if location.layer() >= page.layers() {
        return None;
    }
    let index = usize::try_from(location.layer()).ok()?;
    let (width, height) = page.dimensions();
    let parts = page.rgba8.parts();
    let rgba8 = if parts.len() == page.layers() as usize {
        // The layer's own allocation identifies it to the uploader in every frame.
        Arc::clone(parts.get(index)?).into()
    } else {
        // Only pages downscaled to fit the artwork budget join their layers.
        let bytes = usize::from(width) * usize::from(height) * 4;
        let start = index.checked_mul(bytes)?;
        let layer = page.rgba8.get(start..start.checked_add(bytes)?)?;
        layer.into_owned().into()
    };
    Some(HandItemAtlas {
        animation: artwork
            .sheet_animation(location.page(), location.layer())
            .cloned(),
        width,
        height,
        layers: 1,
        rgba8,
    })
}

/// The hand stack before its sway: hurt tilt, walk bob, then the airborne tilt.
fn hand_effects(motion: &crate::camera::FirstPersonHandMotion) -> Mat4 {
    motion
        .legacy_effect
        .unwrap_or_else(|| motion.hurt * motion.bob.scaled(motion.bob_scale).matrix())
        * Mat4::from_rotation_x(motion.fall_pitch_radians)
}

/// Vanilla's hand stack order: the hand effects, then sway about X and Y.
pub(super) fn hand_motion_matrix(motion: &crate::camera::FirstPersonHandMotion) -> Mat4 {
    hand_effects(motion)
        * Mat4::from_rotation_x(motion.sway_pitch_radians)
        * Mat4::from_rotation_y(motion.sway_yaw_radians)
}

/// Java sets fixed lights after the camera effects and world look, before the lagging hand sway.
pub(super) fn java_light_matrix(
    motion: Option<&crate::camera::FirstPersonHandMotion>,
    look: bevy::math::Quat,
) -> Mat4 {
    let (yaw, pitch, _) = look.to_euler(bevy::math::EulerRot::YXZ);
    let effects = motion.map_or(Mat4::IDENTITY, hand_effects);
    effects * Mat4::from_rotation_x(-pitch) * Mat4::from_rotation_y(std::f32::consts::PI - yaw)
}

/// Selects the same arm and item layers for readiness and final first-person publication.
pub(super) fn source(
    inputs: HandInputs<'_>,
    java_mode: bool,
    equipment: &mut EquipmentRuntime,
    cache: &mut java::HandCache,
) -> Option<HandSource> {
    let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
    let rig = inputs.stream.authority().actor_rig(runtime_id)?;
    let combat_visuals = rig.animation_variables.combat_visuals();
    let unposed = java_mode || draws_in_camera_space(&rig, inputs.equipment_input, equipment);
    let visibility = cache.native_pose.visibility(&inputs, unposed)?;
    let pack = cache.native_pose.pack_layers(&inputs);
    let empty_offhand = inputs.equipment_input.off.is_none();
    let empty_handed = inputs.equipment_input.main.is_none() && empty_offhand;
    let mut source =
        unmasked_source(inputs.clone(), java_mode, equipment, cache).or_else(|| {
            let empty = pack.is_some() || visibility.hides_body() || visibility.hides_held_items();
            empty.then_some(HandSource {
                native_sprite: None,
                presentation: inputs.presentation,
                visibility,
                body: None,
                skins: Vec::new(),
                hides_empty_hand: false,
                hidden_items: [false; 2],
                items: [None, None],
                maps: Default::default(),
                models: Vec::new(),
                held_models: Vec::new(),
                item_glint: None,
                motion: inputs.motion,
                body_camera: None,
            })
        })?;
    let [hidden_main, hidden_off] = source.hidden_items;
    let no_offhand = empty_offhand || hidden_off;
    if let Some(pack) = pack {
        // The controller sees the selected stack before it reaches the hand. A missing
        // retained stack still needs fallback, even if the offhand is hidden.
        let empty_display = no_offhand && (rig.main_hand_equipped.is_none() || hidden_main);
        source.apply_pack(pack, empty_handed || empty_display);
    } else if hidden_main && no_offhand && source.body.is_none() {
        source.hides_empty_hand = true;
    }
    for (layer, _) in source.items.iter_mut().flatten() {
        let material = &mut layer.presentation.submission.material;
        material.glint.select_profile(combat_visuals);
    }
    for (model, _) in &mut source.held_models {
        model.material.glint.select_profile(combat_visuals);
    }
    source.apply_visibility(visibility);
    Some(source)
}

/// Samples the acting hand from the local use clock and the rig's independent swing clock.
pub(super) fn native_progress(
    inputs: &HandInputs<'_>,
    rig: &actor_animation::ActorRigSnapshot<'_>,
) -> FirstPersonHand {
    let main_consume = inputs.consumption_for(false);
    let mut hand = hand_progress(rig.hand, main_consume, inputs.alpha);
    let alpha = rig.java.local_swing_alpha.unwrap_or(inputs.alpha);
    hand.swing = hand_progress(rig.hand, None, alpha).swing;
    hand.consume = local_consume(inputs.item_animation.as_ref(), main_consume).or(hand.consume);
    hand.aspect = inputs.aspect;
    hand
}

/// Selects artwork before applying the owner's independent body and held-item visibility.
fn unmasked_source(
    inputs: HandInputs<'_>,
    java_mode: bool,
    equipment: &mut EquipmentRuntime,
    cache: &mut java::HandCache,
) -> Option<HandSource> {
    let runtime_id = inputs.presentation.submission.input.identity.runtime_id;
    let rig = inputs.stream.authority().actor_rig(runtime_id)?;
    cache.remember(&rig, inputs.equipment_input.main.as_ref());
    if java_mode
        && let Some(source) = java::hand_source(
            HandInputs {
                presentation: inputs.presentation.clone(),
                ..inputs
            },
            equipment,
            cache,
        )
    {
        return Some(source);
    }
    let mut hand = native_progress(&inputs, &rig);
    let rendered = ActorEquipmentInput {
        main: cache
            .native_displayed_main(rig.main_hand_equipped, inputs.equipment_input.main.as_ref()),
        off: inputs.equipment_input.off.clone(),
        is_local_player: inputs.equipment_input.is_local_player,
        ..Default::default()
    };
    if rendered.main.as_ref().map(|item| &item.identifier)
        != inputs
            .owner_equipment
            .main
            .as_ref()
            .map(|item| &item.identifier)
    {
        hand.consume = None;
    }
    vanilla_hand_source(
        HandInputs {
            equipment_input: &rendered,
            ..inputs
        },
        equipment,
        hand,
        &mut cache.native_pose,
        java_mode,
        None,
    )
}

type AnimationFrameKey = (u32, Option<u32>, u32, bool, bool, Option<(u32, bool)>, u32);

/// Local hand source inputs whose changes require reselection after interaction admission.
#[derive(PartialEq)]
pub(super) struct SourceKey {
    lifetime: actor_animation::ActorLifetimeId,
    bones: [(usize, usize); 2],
    hand: [actor_animation::HandPhase; 2],
    java: actor_animation::JavaMotion,
    sampled_swing: [f32; 2],
    sampled_equip: [f32; 2],
    /// The eat or drink position moves every frame, between the ticks the other fields follow.
    sampled_consume: Option<(f32, f32)>,
    sampled_body_yaw: f32,
    equipped: Option<actor_animation::JavaHeldItem>,
    sword_blocking: bool,
    use_frame: (Option<u32>, Option<AnimationFrameKey>),
}

/// Retains unchanged hand layers while admitted actions update their sampled swing and equip.
pub(super) fn source_key(
    stream: &WorldStream,
    consume: Option<u32>,
    animation: Option<actor_animation::AttachableAnimationInput<'_>>,
    alpha: f32,
) -> Option<SourceKey> {
    let authority = stream.authority();
    let runtime_id = stream.local_player_runtime_id();
    let rig = authority.actor_rig(runtime_id)?;
    let mut java = rig.java;
    java.local_swing_alpha = None;
    java.body_frame_alpha = None;
    let swing_alpha = rig.java.local_swing_alpha.unwrap_or(alpha);
    Some(SourceKey {
        sampled_body_yaw: rig.java.body_yaw_at(alpha),
        sampled_swing: [
            hand_progress(rig.hand, None, swing_alpha).swing,
            rig.java.swing_progress(alpha),
        ],
        sampled_equip: [
            hand_progress(rig.hand, None, alpha).equip,
            rig.java.equip[0] + (rig.java.equip[1] - rig.java.equip[0]) * alpha,
        ],
        sampled_consume: local_consume(animation.as_ref(), consume),
        lifetime: rig.actor,
        bones: [rig.previous, rig.current].map(|bones| (bones.as_ptr() as usize, bones.len())),
        hand: rig.hand,
        java,
        equipped: rig.java_equipped.cloned(),
        sword_blocking: rig.java_equipped.is_some_and(|item| {
            render_model::java_animation::is_java_sword(&item.identifier)
                && authority
                    .actor(runtime_id)
                    .is_some_and(client_world::ActorSnapshot::is_using_item)
        }),
        use_frame: (
            consume,
            animation.map(|input| {
                (
                    input.animation_frame,
                    input.use_elapsed_ticks,
                    input.max_use_ticks,
                    input.hand_charged,
                    input.off_hand,
                    input.offhand_frame,
                    input.frame_alpha.to_bits(),
                )
            }),
        ),
    })
}

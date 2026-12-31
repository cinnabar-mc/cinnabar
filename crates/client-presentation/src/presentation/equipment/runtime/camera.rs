//! Camera-space item placement and first-person arm visibility.

use super::*;
use render_api::{HeldItemHandSide, HeldItemPerspective, HeldItemPlacement};

impl EquipmentRuntime {
    /// The body pose with every bone but the visible arms (and their sleeves) zero-scaled, as
    /// vanilla's first-person part visibility hides them. `None` when no arm shows or the pose
    /// does not match the body geometry.
    pub fn mask_first_person(
        &mut self,
        body: &ActorRigSubmission,
        arms: FirstPersonArms,
    ) -> Option<ActorRigSubmission> {
        if !(arms.right || arms.left) {
            return None;
        }
        let (_, bones) = self.body_bones_for(body.input.rig)?;
        let pose_len = bones.names.len();
        if body.input.previous_bones.len() != pose_len || body.input.current_bones.len() != pose_len
        {
            return None;
        }
        let visible = |name: &str| {
            let is = |wanted: &str| name.eq_ignore_ascii_case(wanted);
            (arms.right && (is("rightArm") || is("rightSleeve")))
                || (arms.left && (is("leftArm") || is("leftSleeve")))
        };
        let poses = [&body.input.previous_bones, &body.input.current_bones];
        let sampled = self.poses.memo.sample_pair(
            body,
            FIRST_PERSON_MASK_LAYER,
            pose_len,
            |endpoint, index| {
                Some(if visible(&bones.names[index]) {
                    poses[endpoint][index]
                } else {
                    hidden_bone()
                })
            },
        )?;
        let mut masked = body.clone();
        [masked.input.previous_bones, masked.input.current_bones] = sampled;
        Some(masked)
    }

    /// Whether first person places `item` from the camera alone: only an authored definition rides
    /// the owner's bones.
    pub(crate) fn draws_in_camera_space(&self, item: &WornItem) -> bool {
        let defined = |catalog: Option<&Arc<RuntimeEquipmentCatalog>>| {
            catalog.is_some_and(|catalog| !catalog.bindings_for(&item.identifier).is_empty())
        };
        !(defined(self.pack.as_ref().and_then(|pack| pack.catalog.as_ref()))
            || defined(self.catalog.as_ref()))
    }

    /// The main-hand item as a first-person layer, when it is drawable. An attachable rides the
    /// posed `rightItem` bone; any other item carries a camera-space bone (`view_space`), placed
    /// by vanilla's first-person transforms for the arm's `hand` state.
    pub fn first_person_item(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: impl Into<FirstPersonHand>,
    ) -> Option<FirstPersonItem> {
        self.first_person_item_for_profile(
            body,
            item,
            hand.into(),
            render_api::DEFAULT_COMBAT_VISUALS,
        )
    }

    /// Uses the selected attack profile for the fallback camera-space item envelope.
    pub fn first_person_item_for_profile(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
    ) -> Option<FirstPersonItem> {
        self.first_person_item_with_use(body, item, hand, profile, Default::default())
    }

    /// Places native stage artwork under the ordinary first-person hand stack.
    pub fn first_person_item_with_use(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
        input: actor_animation::AttachableAnimationInput<'_>,
    ) -> Option<FirstPersonItem> {
        let mesh = self.hand_mesh(item, input)?;
        self.first_person_item_from_mesh(body, item, hand, profile, input, mesh, |runtime| {
            runtime.held_mesh_dimensions(item, input)
        })
    }

    /// Places a custom item's ordinary icon under the first-person hand stack.
    pub fn first_person_item_icon_with_use(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
        input: actor_animation::AttachableAnimationInput<'_>,
    ) -> Option<FirstPersonItem> {
        let (mesh, location, span) = self.held_icon_mesh(item)?;
        self.first_person_item_from_mesh(
            body,
            item,
            hand,
            profile,
            input,
            (mesh, location, false, span),
            |runtime| runtime.held_icon_dimensions(item),
        )
    }

    /// Places an admitted mesh under the native first-person hand transform. `dimensions` is the
    /// texel size of the sprite that mesh draws.
    #[allow(clippy::too_many_arguments)]
    fn first_person_item_from_mesh(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
        input: actor_animation::AttachableAnimationInput<'_>,
        (mesh, location, block, span): (EntityRigId, ActorArtworkLocation, bool, [f32; 2]),
        dimensions: impl FnOnce(&Self) -> Option<[u16; 2]>,
    ) -> Option<FirstPersonItem> {
        let (_, bones) = self.body_bones_for(body.input.rig)?;
        let pose_len = bones.names.len();
        if body.input.previous_bones.len() != pose_len || body.input.current_bones.len() != pose_len
        {
            return None;
        }
        let poses = self.main_poses(body, item, hand, profile, input, block, dimensions)?;
        Some(FirstPersonItem {
            ordinary_block: Some(block),
            presentation: push::held_glint(
                layer_presentation(body, LAYER_MAIN_HAND, mesh, poses, location, 0),
                item,
                span,
            ),
            camera_space: true,
            alpha_mode: self.first_person_alpha_mode(item, block),
            emitted_light: self.first_person_emitted_light(item, block),
            overlays: Vec::new(),
            pack_model: false,
            java_camera: None,
            java_normal_axis: bevy::math::Vec3::Z,
        })
    }

    /// Refreshes a retained mesh and reports whether both published endpoints stayed put.
    pub(crate) fn update_main_pose(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
        input: actor_animation::AttachableAnimationInput<'_>,
        layer: &mut FirstPersonItem,
    ) -> Option<bool> {
        let poses = self.main_poses(
            body,
            item,
            hand,
            profile,
            input,
            layer.ordinary_block?,
            |runtime| runtime.held_mesh_dimensions(item, input),
        )?;
        let input = &mut layer.presentation.submission.input;
        let unchanged = Arc::ptr_eq(&input.previous_bones, &poses[0])
            && Arc::ptr_eq(&input.current_bones, &poses[1]);
        if !unchanged {
            [input.previous_bones, input.current_bones] = poses;
        }
        Some(unchanged)
    }

    /// Samples the native camera-space bone for both new and retained meshes.
    #[allow(clippy::too_many_arguments)]
    fn main_poses(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        hand: FirstPersonHand,
        profile: render_api::CombatVisuals,
        input: actor_animation::AttachableAnimationInput<'_>,
        block: bool,
        dimensions: impl FnOnce(&Self) -> Option<[u16; 2]>,
    ) -> Option<[Arc<[RenderBoneTransform]>; 2]> {
        let shape = if block && self.first_person_button(item) {
            FirstPersonShape::Button
        } else if block && self.first_person_wall(item) {
            FirstPersonShape::Wall
        } else if block {
            FirstPersonShape::Block {
                quarter_turn: self.first_person_block_quarter_turn(item),
            }
        } else {
            FirstPersonShape::Sprite {
                mirrored_art: item.grip.mirrored_art(),
            }
        };
        if !hand.swing.is_finite() || !hand.equip.is_finite() {
            return None;
        }
        let hand = if hand.consume.is_none()
            && !matches!(shape, FirstPersonShape::Sprite { mirrored_art: true })
        {
            FirstPersonHand {
                swing: hand.swing.clamp(0.0, 1.0),
                equip: hand.equip.clamp(0.0, 1.0),
                ..hand
            }
        } else {
            hand
        };
        let placement = push::held_sprite_placement(item, block);
        let bone = if placement == HeldItemPlacement::Retail {
            let mut bone = view_bone(super::super::display::first_person_display_for_profile(
                shape, hand, profile,
            ))?;
            bone.translation_scale[3] *= input.main_hand_scale();
            bone
        } else {
            let table = render_model::equipment::offset_sprite_display(
                placement,
                HeldItemHandSide::Main,
                HeldItemPerspective::FirstPerson,
                dimensions(self)?,
                input.main_hand_scale(),
            )?;
            view_bone(super::super::display::first_person_offset_display(
                table, hand,
            ))?
        };
        let poses = self
            .poses
            .memo
            .share(body, FIRST_PERSON_ITEM_LAYER, [&[bone], &[bone]]);
        Some(poses)
    }

    /// Ordinary offhand geometry follows the separate native offhand stack.
    pub fn first_person_offhand(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
    ) -> Option<FirstPersonItem> {
        let input = actor_animation::AttachableAnimationInput {
            off_hand: true,
            ..Default::default()
        };
        self.first_person_offhand_with_use(body, item, false, input, None)
    }

    /// Renders the off-hand sprite with its own ranged frame and eat or drink motion.
    pub(crate) fn first_person_offhand_with_use(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        icon: bool,
        input: actor_animation::AttachableAnimationInput<'_>,
        consume: Option<(f32, f32, f32)>,
    ) -> Option<FirstPersonItem> {
        let (mesh, location, block, span) = if icon {
            let (mesh, location, span) = self.held_icon_mesh(item)?;
            (mesh, location, false, span)
        } else {
            self.hand_mesh(item, input)?
        };
        let poses = self.offhand_poses(body, item, block, icon, input, consume)?;
        Some(FirstPersonItem {
            ordinary_block: Some(block),
            presentation: push::held_glint(
                layer_presentation(body, LAYER_OFF_HAND, mesh, poses, location, 0),
                item,
                span,
            ),
            camera_space: true,
            alpha_mode: self.first_person_alpha_mode(item, block),
            emitted_light: self.first_person_emitted_light(item, block),
            overlays: Vec::new(),
            pack_model: false,
            java_camera: None,
            java_normal_axis: bevy::math::Vec3::Z,
        })
    }

    /// Repositions the retained offhand sprite using its own physics clock.
    pub(crate) fn update_offhand_pose(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        input: actor_animation::AttachableAnimationInput<'_>,
        consume: Option<(f32, f32, f32)>,
        layer: &mut FirstPersonItem,
    ) -> Option<bool> {
        let poses = self.offhand_poses(body, item, layer.ordinary_block?, false, input, consume)?;
        let draw = &mut layer.presentation.submission.input;
        let unchanged = Arc::ptr_eq(&draw.previous_bones, &poses[0])
            && Arc::ptr_eq(&draw.current_bones, &poses[1]);
        [draw.previous_bones, draw.current_bones] = poses;
        Some(unchanged)
    }

    /// Both initial and retained offhand draws apply consumption to the rest grip.
    fn offhand_poses(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        block: bool,
        icon: bool,
        input: actor_animation::AttachableAnimationInput<'_>,
        consume: Option<(f32, f32, f32)>,
    ) -> Option<[RenderPose; 2]> {
        let equipped = item.grip.upright().unwrap_or(false);
        let bone = if block {
            super::super::first_person::offhand_pose(equipped, true)?
        } else {
            let dimensions = if icon {
                self.held_icon_dimensions(item)?
            } else {
                self.held_mesh_dimensions(item, input)?
            };
            let bone = offhand_sprite_bone(item, equipped, dimensions)?;
            super::super::display::offhand_consume(bone, consume)?
        };
        let poses = self
            .poses
            .memo
            .share(body, FIRST_PERSON_OFFHAND_LAYER, [&[bone], &[bone]]);
        Some(poses)
    }

    /// Places a custom item's ordinary icon in the native offhand pose.
    pub fn first_person_offhand_icon(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
    ) -> Option<FirstPersonItem> {
        self.first_person_offhand_with_use(
            body,
            item,
            true,
            actor_animation::AttachableAnimationInput::default().for_hand(true),
            None,
        )
    }
}

/// The first-person off-hand bone of a flat sprite: its render offsets table with no lead of its
/// own and no held item scale, or the retail off-hand pose.
fn offhand_sprite_bone(
    item: &WornItem,
    equipped: bool,
    dimensions: [u16; 2],
) -> Option<render_model::RenderBoneTransform> {
    let placement = push::held_sprite_placement(item, false);
    if placement == HeldItemPlacement::Retail {
        return super::super::first_person::offhand_sprite_pose(equipped, dimensions);
    }
    view_bone(render_model::equipment::offset_sprite_display(
        placement,
        HeldItemHandSide::Off,
        HeldItemPerspective::FirstPerson,
        dimensions,
        1.0,
    )?)
}

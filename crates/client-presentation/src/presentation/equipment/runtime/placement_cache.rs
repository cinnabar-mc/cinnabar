//! Retained attachment placement keyed by its local pose and owner skeleton inputs.
use super::*;
use actor_animation::BoneTransform;

/// Only inputs consumed while composing an already evaluated attachment under its owner.
pub(super) struct Inputs<'a> {
    pub assets: &'a Arc<RuntimeEntityAssets>,
    pub bones: &'a Arc<BodyBones>,
    pub owner_names: &'a [Box<str>],
    /// The owner rig state `owner_names` were read from.
    pub owner_revision: actor_animation::PresentationRevision,
    /// The owner's controller layers; roots may follow bones of the models they draw.
    pub owner_layers: &'a [actor_animation::RenderTextureLayer],
    pub geometry: (u32, u32),
    pub local: &'a [BoneTransform],
    pub hidden: &'a Arc<[u32]>,
    pub scale: [f32; 3],
    pub alpha: Option<f32>,
    pub paired: bool,
}

/// One placed bone, and whether the owner's pose or the frame time moved it.
pub(super) enum Placed {
    Fixed(RenderBoneTransform),
    Following(RenderBoneTransform),
}

impl Placed {
    /// Classifies a bone composed under `root`; only the actor's own frame never moves.
    pub(super) fn under(
        root: actor_animation::AttachableBoneParent<'_>,
        bone: RenderBoneTransform,
    ) -> Self {
        if root == actor_animation::AttachableBoneParent::Actor {
            Self::Fixed(bone)
        } else {
            Self::Following(bone)
        }
    }
}

/// The owner pose and frame time that following bones were placed with.
struct OwnerFrame {
    alpha: Option<u32>,
    poses: [RenderPose; 2],
}

struct Entry {
    lifetime: (u64, i32, u64),
    assets: Arc<RuntimeEntityAssets>,
    bones: Arc<BodyBones>,
    owner_names: actor_animation::OwnerBoneNames,
    owner_layers: OwnerLayers,
    geometry: (u32, u32),
    local: Vec<BoneTransform>,
    hidden: Arc<[u32]>,
    scale: [u32; 3],
    paired: bool,
    /// Absent when no bone follows the owner, so its motion cannot move the placement.
    owner: Option<OwnerFrame>,
    poses: [RenderPose; 2],
    frame: u64,
}

/// Entries expire with the ordinary equipment pose retention policy.
#[derive(Default)]
pub(super) struct PlacementCache {
    layers: bevy::platform::collections::HashMap<(u64, u8), RetainedLayer>,
    scratch: Vec<RenderBoneTransform>,
    entries: bevy::platform::collections::HashMap<(u64, bool, u8), Entry>,
}

impl PlacementCache {
    /// A worn root following interpolated owner bones must be placed again at the next fraction.
    pub(super) fn worn_reads_fraction(&self, id: u64, slot: u8) -> bool {
        self.entries
            .get(&(id, true, slot))
            .and_then(|entry| entry.owner.as_ref())
            .is_some_and(|owner| owner.alpha.is_some())
    }

    /// Session icons may replace the same identifier and mesh slot in place.
    pub(super) fn forget_sprites(&mut self) {
        for entry in self.layers.values_mut() {
            if let LayerPlan::Held(_, _, sprite) = &mut entry.plan {
                *sprite = None;
            }
        }
    }

    /// Releases placements that no recent publication used.
    pub(super) fn retain(&mut self, frame: u64) {
        let oldest = frame.saturating_sub(POSE_MEMO_RETENTION_FRAMES);
        self.entries.retain(|_, entry| entry.frame >= oldest);
        self.layers.retain(|_, entry| entry.frame >= oldest);
    }

    /// Skips parent interpolation and matrix reconstruction when every dependency matches.
    pub(super) fn sample(
        &mut self,
        body: &ActorRigSubmission,
        layer: (bool, u8),
        frame: u64,
        inputs: Inputs<'_>,
        mut transform: impl FnMut(usize, usize) -> Option<Placed>,
    ) -> Option<[RenderPose; 2]> {
        let Inputs {
            assets,
            bones,
            owner_names,
            owner_revision,
            owner_layers,
            geometry,
            local,
            hidden,
            scale,
            alpha,
            paired,
        } = inputs;
        let identity = body.input.identity;
        let lifetime = (
            identity.session_id,
            identity.dimension,
            identity.spawn_revision.get(),
        );
        let owner = [&body.input.previous_bones, &body.input.current_bones];
        let key = (identity.runtime_id, layer.0, layer.1);
        if let Some(entry) = self.entries.get_mut(&key)
            && entry.lifetime == lifetime
            && Arc::ptr_eq(&entry.assets, assets)
            && (Arc::ptr_eq(&entry.bones, bones) || entry.bones == *bones)
            && entry.owner_names.matches(owner_names, owner_revision)
            && entry.owner_layers.matches(owner_layers)
            && entry.geometry == geometry
            && entry.hidden == *hidden
            && entry.scale == scale.map(f32::to_bits)
            && entry.paired == paired
            && entry.local.len() == local.len()
            && entry
                .local
                .iter()
                .zip(local)
                .all(|(a, b)| local_equal(*a, *b))
            && entry.owner.as_ref().is_none_or(|known| {
                (known.alpha.is_none() || known.alpha == alpha.map(f32::to_bits))
                    && known
                        .poses
                        .iter()
                        .zip(owner)
                        .all(|(a, b)| Arc::ptr_eq(a, b) || render_equal(a, b))
            })
        {
            entry.frame = frame;
            return Some(entry.poses.clone());
        }
        // A moved owner changes only the poses, so the replaced entry's storage is reused.
        let (mut known_names, mut known_layers, mut known_local) = self
            .entries
            .remove(&key)
            .map(|entry| (entry.owner_names, entry.owner_layers, entry.local))
            .unwrap_or_default();
        let mut follows = false;
        let mut sample = |endpoint, previous: Option<&RenderPose>| {
            self.scratch.clear();
            for index in 0..local.len() {
                self.scratch.push(match transform(endpoint, index)? {
                    Placed::Fixed(bone) => bone,
                    Placed::Following(bone) => {
                        follows = true;
                        bone
                    }
                });
            }
            Some(
                previous
                    .filter(|pose| render_equal(pose, &self.scratch))
                    .map_or_else(|| Arc::from(self.scratch.as_slice()), Arc::clone),
            )
        };
        let previous = sample(0, None)?;
        let current = if paired {
            sample(1, Some(&previous))?
        } else {
            Arc::clone(&previous)
        };
        let poses = [previous, current];
        known_names.retain(owner_names, owner_revision);
        known_layers.capture(owner_layers);
        known_local.clear();
        known_local.extend_from_slice(local);
        self.entries.insert(
            key,
            Entry {
                lifetime,
                assets: Arc::clone(assets),
                bones: Arc::clone(bones),
                owner_names: known_names,
                owner_layers: known_layers,
                geometry,
                local: known_local,
                hidden: Arc::clone(hidden),
                scale: scale.map(f32::to_bits),
                paired,
                owner: follows.then(|| OwnerFrame {
                    // Matching endpoints and controller models keep this decision valid.
                    // Fixed roots need neither a parent search nor a scan of the owner's poses.
                    alpha: alpha
                        .filter(|_| owner_changing(body, owner_layers))
                        .map(f32::to_bits),
                    poses: owner.map(Arc::clone),
                }),
                poses: poses.clone(),
                frame,
            },
        );
        Some(poses)
    }
}

/// Controller roots use the first matching model in draw order. With only the body
/// available, the submission's own endpoints already identify the entire skeleton.
#[derive(Default)]
pub(super) struct OwnerLayers(Vec<OwnerLayer>);

impl OwnerLayers {
    /// Retains the controller order and the additional skeletons it draws.
    pub(super) fn capture(&mut self, layers: &[actor_animation::RenderTextureLayer]) {
        self.0.clear();
        if owner_models(layers).next().is_some() {
            self.0.extend(owner_draws(layers).map(OwnerLayer::new));
        }
    }

    /// An added, moved or reordered model can change a root's parent.
    pub(super) fn matches(&self, layers: &[actor_animation::RenderTextureLayer]) -> bool {
        if self.0.is_empty() {
            return owner_models(layers).next().is_none();
        }
        let mut draws = owner_draws(layers);
        self.0
            .iter()
            .all(|old| draws.next().is_some_and(|layer| old.same(layer)))
            && draws.next().is_none()
    }
}

/// One drawing owner controller layer: the body (`None`), whose poses the owner endpoints
/// already key, or another model and the pose allocations a root may follow.
struct OwnerLayer {
    geometry: Option<u32>,
    previous: Arc<[BoneTransform]>,
    current: Arc<[BoneTransform]>,
}

impl OwnerLayer {
    fn new(layer: &actor_animation::RenderTextureLayer) -> Self {
        Self {
            geometry: layer.geometry,
            previous: Arc::clone(&layer.previous_pose),
            current: Arc::clone(&layer.pose),
        }
    }

    /// A sampled controller can publish fresh allocations for the same endpoints.
    fn same(&self, layer: &actor_animation::RenderTextureLayer) -> bool {
        layer.geometry == self.geometry
            && (self.geometry.is_none()
                || same_model_pose(&self.previous, &layer.previous_pose)
                    && same_model_pose(&self.current, &layer.pose))
    }
}

/// Owner layers that draw, in controller order. A root takes the first that has its bone, so
/// the body's position among the other models matters as well as their poses.
fn owner_draws(
    layers: &[actor_animation::RenderTextureLayer],
) -> impl Iterator<Item = &actor_animation::RenderTextureLayer> {
    layers.iter().filter(|layer| layer.texture_slot == 0)
}

/// Owner layers drawing their own models, in controller order; only these add root bones.
fn owner_models(
    layers: &[actor_animation::RenderTextureLayer],
) -> impl Iterator<Item = &actor_animation::RenderTextureLayer> {
    owner_draws(layers).filter(|layer| layer.geometry.is_some())
}

/// Floating-point bits retain signed-zero and NaN identity in pose inputs.
fn local_equal(a: BoneTransform, b: BoneTransform) -> bool {
    let BoneTransform {
        rotation,
        translation_scale,
        axis_scale,
    } = a;
    rotation.map(f32::to_bits) == b.rotation.map(f32::to_bits)
        && translation_scale.map(f32::to_bits) == b.translation_scale.map(f32::to_bits)
        && axis_scale.map(f32::to_bits) == b.axis_scale.map(f32::to_bits)
}

/// Controller pose allocations usually survive a frame, but a fresh sample can be identical.
fn same_model_pose(a: &Arc<[BoneTransform]>, b: &Arc<[BoneTransform]>) -> bool {
    Arc::ptr_eq(a, b)
        || (a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| local_equal(*a, *b)))
}

/// Compares owner endpoints without requiring stable allocation identities.
pub(super) fn render_equal(a: &[RenderBoneTransform], b: &[RenderBoneTransform]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            let RenderBoneTransform {
                rotation,
                translation_scale,
                axis_scale,
            } = *a;
            rotation.map(f32::to_bits) == b.rotation.map(f32::to_bits)
                && translation_scale.map(f32::to_bits) == b.translation_scale.map(f32::to_bits)
                && axis_scale.map(f32::to_bits) == b.axis_scale.map(f32::to_bits)
        })
}

/// Whether the owner's body or any controller model a root may follow differs between its
/// previous and current endpoints.
pub(super) fn owner_changing(
    body: &ActorRigSubmission,
    owner_layers: &[actor_animation::RenderTextureLayer],
) -> bool {
    (!Arc::ptr_eq(&body.input.previous_bones, &body.input.current_bones)
        && !render_equal(&body.input.previous_bones, &body.input.current_bones))
        || owner_models(owner_layers)
            .any(|layer| !same_model_pose(&layer.previous_pose, &layer.pose))
}

/// Inputs after controller evaluation. Material, placement and glint still come from this draw.
enum LayerPlan {
    Held(
        usize,
        render_model::equipment::ItemDisplay,
        Option<SpriteDraw>,
    ),
    Armor {
        map: ArmorBoneMap,
        authored: Option<RenderPose>,
        hidden: Option<Arc<[u32]>>,
        off_body: Vec<u32>,
    },
}

/// The ordinary retail sprite's draw after artwork selection, before per-frame glint.
struct SpriteDraw {
    identifier: Arc<str>,
    metadata: u32,
    grip: assets::item::grip::ItemGrip,
    dial: Option<u32>,
    java: Option<JavaGrip>,
    scale: u32,
    enchanted: bool,
    mesh: EntityRigId,
    location: ActorArtworkLocation,
    glint: render_model::ActorGlint,
}

struct RetainedLayer {
    plan: LayerPlan,
    owner: [RenderPose; 2],
    result: [RenderPose; 2],
    frame: u64,
}

impl RetainedLayer {
    /// A sprite follows one composed hand bone. A swing in the opposite arm can
    /// replace both pose allocations while leaving this grip unchanged.
    fn follows_hand(&self, body: &ActorRigSubmission, hand: usize) -> bool {
        self.owner
            .iter()
            .zip([&body.input.previous_bones, &body.input.current_bones])
            .all(|(old, new)| {
                Arc::ptr_eq(old, new)
                    || old.get(hand).zip(new.get(hand)).is_some_and(|(a, b)| {
                        render_equal(std::slice::from_ref(a), std::slice::from_ref(b))
                    })
            })
    }

    /// Retained Arcs keep both allocation identities valid until eviction.
    fn follows(&self, body: &ActorRigSubmission) -> bool {
        Arc::ptr_eq(&self.owner[0], &body.input.previous_bones)
            && Arc::ptr_eq(&self.owner[1], &body.input.current_bones)
    }
}

impl PoseCaches {
    /// Rebuilds the instance from this frame's owner, retaining only its grip and sprite.
    pub(super) fn sprite(
        &mut self,
        body: &ActorRigSubmission,
        layer: u8,
        hand: usize,
        (item, dial): (&WornItem, Option<u32>),
        java: Option<JavaGrip>,
        scale: f32,
    ) -> Option<EquipmentPresentation> {
        let entry = self
            .attachments
            .layers
            .get_mut(&(body.input.identity.runtime_id, layer))?;
        let LayerPlan::Held(index, display, Some(draw)) = &entry.plan else {
            return None;
        };
        if *index != hand
            || draw.identifier != item.identifier
            || draw.metadata != item.metadata
            || draw.grip != item.grip
            || draw.dial != dial
            || draw.java != java
            || draw.scale != scale.to_bits()
            || draw.enchanted != item.has_glint()
        {
            return None;
        }
        if !entry.follows_hand(body, hand) {
            use render_model::equipment::attach_to_bone;
            let previous = attach_to_bone(*body.input.previous_bones.get(hand)?, *display)?;
            let current = attach_to_bone(*body.input.current_bones.get(hand)?, *display)?;
            entry.result = self.memo.share(body, layer, [&[previous], &[current]]);
            entry.owner = [
                body.input.previous_bones.clone(),
                body.input.current_bones.clone(),
            ];
        }
        entry.frame = self.memo.frame;
        let mut layer = layer_presentation(
            body,
            layer,
            draw.mesh,
            entry.result.clone(),
            draw.location,
            0,
        );
        layer.submission.material.glint = draw.glint;
        Some(layer)
    }

    /// Associates an admitted sprite with the endpoints just placed by `held_poses`.
    pub(super) fn remember_sprite(
        &mut self,
        (item, dial): (&WornItem, Option<u32>),
        java: Option<JavaGrip>,
        scale: f32,
        layer: &EquipmentPresentation,
    ) {
        let id = layer.submission.input.identity;
        if let Some(entry) = self.attachments.layers.get_mut(&(id.runtime_id, id.layer))
            && let LayerPlan::Held(_, _, sprite) = &mut entry.plan
        {
            *sprite = Some(SpriteDraw {
                identifier: Arc::clone(&item.identifier),
                metadata: item.metadata,
                grip: item.grip,
                dial,
                java,
                scale: scale.to_bits(),
                enchanted: item.has_glint(),
                mesh: layer.submission.input.rig,
                location: layer.location,
                glint: layer.submission.material.glint,
            });
        }
    }

    /// Reuses both endpoints only for an unchanged grip on the same body poses.
    pub(super) fn held_poses(
        &mut self,
        body: &ActorRigSubmission,
        layer: u8,
        hand: usize,
        display: render_model::equipment::ItemDisplay,
    ) -> Option<[RenderPose; 2]> {
        use render_model::equipment::attach_to_bone;
        let key = (body.input.identity.runtime_id, layer);
        if let Some(entry) = self.attachments.layers.get_mut(&key)
            && let LayerPlan::Held(index, known, _) = &entry.plan
            && *index == hand
            && *known == display
            && entry.follows_hand(body, hand)
        {
            entry.frame = self.memo.frame;
            return Some(entry.result.clone());
        }
        let previous = attach_to_bone(*body.input.previous_bones.get(hand)?, display)?;
        let current = attach_to_bone(*body.input.current_bones.get(hand)?, display)?;
        let poses = self.memo.share(body, layer, [&[previous], &[current]]);
        self.remember(
            body,
            layer,
            LayerPlan::Held(hand, display, None),
            poses.clone(),
        );
        Some(poses)
    }

    /// Remaps only when the body or the controller's overrides have changed.
    pub(super) fn armor_poses(
        &mut self,
        body: &ActorRigSubmission,
        layer: u8,
        map: ArmorBoneMap,
        selected: Option<&types::WornRender>,
    ) -> [RenderPose; 2] {
        let key = (body.input.identity.runtime_id, layer);
        let overrides = selected.map(|draw| &draw.pose);
        let mask = selected.map(|draw| &draw.layer.hidden_bones);
        let detached = selected.map_or(&[][..], |draw| draw.off_body.as_slice());
        if let Some(entry) = self.attachments.layers.get_mut(&key)
            && entry.follows(body)
            && let LayerPlan::Armor {
                map: known,
                authored,
                hidden,
                off_body,
            } = &entry.plan
            && Arc::ptr_eq(known, &map)
            && hidden.as_ref() == mask
            && off_body.as_slice() == detached
            && match (authored, overrides) {
                (Some(old), Some(new)) => Arc::ptr_eq(old, new),
                (None, None) => true,
                _ => false,
            }
        {
            entry.frame = self.memo.frame;
            return entry.result.clone();
        }
        for (poses, bones) in self
            .armor
            .iter_mut()
            .zip([&body.input.previous_bones, &body.input.current_bones])
        {
            poses.clear();
            poses.extend(remap_pose(&map.body, bones));
            if let Some(selected) = selected {
                for (index, pose) in poses.iter_mut().enumerate() {
                    if selected.layer.hidden_bones.contains(&(index as u32)) {
                        *pose = hidden_bone();
                    } else if (map.body[index].is_none() || detached.contains(&(index as u32)))
                        && let Some(authored) = selected.pose.get(index)
                    {
                        *pose = *authored;
                    }
                }
            }
            for fold in &map.folds {
                poses.push(fold.pose(bones, poses));
            }
        }
        let [previous, current] = &self.armor;
        let poses = self.memo.share(body, layer, [previous, current]);
        let plan = LayerPlan::Armor {
            map,
            authored: overrides.cloned(),
            hidden: mask.cloned(),
            off_body: detached.to_vec(),
        };
        self.remember(body, layer, plan, poses.clone());
        poses
    }

    /// A layer may switch between a held model and armor on the same actor.
    fn remember(
        &mut self,
        body: &ActorRigSubmission,
        layer: u8,
        plan: LayerPlan,
        result: [RenderPose; 2],
    ) {
        self.attachments.layers.insert(
            (body.input.identity.runtime_id, layer),
            RetainedLayer {
                plan,
                owner: [
                    Arc::clone(&body.input.previous_bones),
                    Arc::clone(&body.input.current_bones),
                ],
                result,
                frame: self.memo.frame,
            },
        );
    }
}

/// Item-use clocks observable by a worn definition. Unknown scripts keep all inputs.
#[derive(Clone, Copy, Default)]
pub(in crate::presentation::equipment) struct WornClocks {
    once: bool,
    using: bool,
    elapsed: bool,
    duration: bool,
    frame: bool,
}

impl WornClocks {
    /// A completed one-shot can disappear, and use durations can include the frame fraction.
    pub(super) fn holds_between_frames(self) -> bool {
        !self.once && !self.elapsed
    }

    /// Only plain, single-geometry armor can omit clocks from the evaluator's static key.
    pub(in crate::presentation::equipment) fn inspect(
        assets: &RuntimeEntityAssets,
        index: usize,
    ) -> Option<Self> {
        let rig = &assets.rig_bindings()[index];
        if rig.geometry_count != 1
            || rig.initialize.is_some()
            || rig.pre_animation.is_some()
            || rig.scale_expressions.is_some()
            || rig.held_item_scale.is_some()
            || rig.hide_held_items.is_some()
        {
            return None;
        }
        let model = &assets.rig_geometries()[rig.first_geometry as usize];
        if model.controller_count != 0 || model.condition.is_some() {
            return None;
        }
        let mut clocks = Self::default();
        let data = assets.render_data();
        for layer in assets.render_layers(index) {
            let choices = &data.geometries[layer.first_geometry as usize..]
                [..usize::from(layer.geometry_count)];
            if choices
                .iter()
                .any(|choice| choice.geometry != model.geometry)
            {
                return None;
            }
            for expression in data.layer_expressions(layer).expressions {
                clocks.read(assets, expression)?;
            }
        }
        let animations = &assets.rig_animations()[model.first_animation as usize..]
            [..usize::from(model.animation_count)];
        for animation in animations {
            if animation.weight.is_some() {
                return None;
            }
            let clip = &assets.animation_clips()[animation.clip as usize];
            clocks.once |= clip.loop_mode == assets::EntityAnimationLoop::Once;
            if clip.anim_time_update.is_some()
                || assets
                    .clip_for_geometry(clip.symbol, model.geometry)
                    .is_some_and(|id| id != animation.clip)
            {
                return None;
            }
            for channel in &assets.animation_channels()[clip.first_channel as usize..]
                [..clip.channel_count as usize]
            {
                if channel.keyframe_count != 1 {
                    return None;
                }
                let key = &assets.animation_keyframes()[channel.first_keyframe as usize];
                for expression in key.expressions.into_iter().flatten() {
                    clocks.read(assets, expression)?;
                }
            }
        }
        Some(clocks)
    }

    /// Check both sides of branches, including paths inactive on the first draw.
    fn read(&mut self, assets: &RuntimeEntityAssets, expression: u32) -> Option<()> {
        use assets::{MolangOp as Op, MolangQuery as Query, entity::EngineVariable as V};
        let expression = &assets.molang_expressions()[expression as usize];
        for op in
            &assets.molang_ops()[expression.first_op as usize..][..usize::from(expression.op_count)]
        {
            match *op {
                Op::LoadQuery(symbol) | Op::CallQuery(assets::MolangCall { symbol, .. }) => {
                    let name = &assets.molang_symbols()[symbol as usize].identifier;
                    match Query::from_name(name)? {
                        Query::GetAnimationFrame => self.frame = true,
                        Query::MainHandItemMaxDuration => self.duration = true,
                        Query::IsUsingItem => self.using = true,
                        Query::MainHandItemUseDuration | Query::ItemRemainingUseDuration => {
                            self.elapsed = true;
                            self.duration = true;
                        }
                        // Owner locators are tracked separately from the hand's animation clocks.
                        Query::GetRootLocatorOffset
                        | Query::IsFirstPerson
                        | Query::IsLocalPlayer => {}
                        _ => return None,
                    }
                }
                Op::LoadVariable(symbol) => {
                    let name = assets.molang_symbols()[symbol as usize].identifier.as_ref();
                    if name != V::HasTrim.name()
                        && name != V::IsEnchanted.name()
                        && !matches!(
                            name,
                            "context.is_first_person"
                                | "context.item_slot"
                                | "context.is_paperdoll"
                        )
                    {
                        return None;
                    }
                }
                Op::Push(_)
                | Op::PushString(_)
                | Op::Pop
                | Op::Negate
                | Op::Not
                | Op::Truthy
                | Op::Add
                | Op::Subtract
                | Op::Multiply
                | Op::Divide
                | Op::Less
                | Op::LessEqual
                | Op::Greater
                | Op::GreaterEqual
                | Op::Equal
                | Op::NotEqual
                | Op::Jump(_)
                | Op::JumpIfFalse(_)
                | Op::JumpIfTrue(_)
                | Op::Return => {}
                _ => return None,
            }
        }
        Some(())
    }

    /// Selection already saw the original input. Only the worn model sees this reduced key.
    pub(in crate::presentation::equipment) fn apply(
        self,
        input: &mut actor_animation::AttachableAnimationInput<'_>,
    ) {
        if !self.elapsed {
            input.use_elapsed_ticks = input.use_elapsed_ticks.filter(|_| self.using).map(|_| 0);
        }
        if !self.duration {
            input.max_use_ticks = 0;
        }
        if !self.frame {
            input.animation_frame = 0;
        }
    }
}

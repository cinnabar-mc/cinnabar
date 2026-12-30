//! Animated item models use the same compiled scripts, controllers and pose VM as actors.
use super::*;

pub(crate) mod binding;
mod preview;
mod selection;
pub(super) mod static_draw;
use binding::BoundBones;
use preview::Preview;
type AttachableKey = (ActorLifetimeId, bool, bool, bool, u8);

// Every hand, perspective, worn-state and worn-slot key fits for all admitted owners.
const STATES_PER_OWNER: usize = 1 << 5;
const MAX_ATTACHABLE_STATES: usize = MAX_ANIMATED_ACTORS * STATES_PER_OWNER;

/// Native item-render inputs; duration values are ticks, not the actor VM's seconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct AttachableAnimationInput<'a> {
    pub first_person: bool,
    /// Whether the owner belongs to the current game window.
    pub is_local_player: bool,
    /// The acting hand on a local owner sample, then the rendered hand after `for_hand`.
    pub off_hand: bool,
    /// Sampled owner main-hand scale, applied by equipment placement outside the item VM.
    pub held_item_scale: Option<f32>,
    /// A worn model has independent controller state from either held item.
    pub worn: bool,
    /// Armour slot index of a worn model, so each worn piece keeps its own state.
    pub worn_slot: u8,
    pub is_paperdoll: bool,
    /// Marks a UI draw even when its owner rig was sampled in the world.
    pub is_in_ui: bool,
    pub frame_alpha: f32,
    /// Elapsed render time for clip application; absent inputs use the actor timestep.
    pub delta_seconds: Option<f32>,
    /// Animation frame of the selected item, shared unless the off hand has its own frame.
    pub animation_frame: u32,
    /// Frame and charge sampled for an independently usable off-hand ranged item.
    pub offhand_frame: Option<(u32, bool)>,
    /// Owner's elapsed use ticks, visible to both attachables.
    pub use_elapsed_ticks: Option<u32>,
    pub max_use_ticks: u32,
    pub hand_charged: bool,
    /// Both owner hands remain visible to item-name queries while one attachable is rendered.
    pub owner_main_hand: Option<&'a str>,
    pub owner_off_hand: Option<&'a str>,
    /// Additional owner variables copied before the item's scripts run.
    pub owner_variables: &'a [(&'a str, f32)],
}

impl AttachableAnimationInput<'_> {
    /// Index of the separately replicated body slot in worn-item query context.
    pub const BODY_SLOT: u8 = 4;

    /// Returns the model binding name assigned to the rendered equipment slot.
    pub fn item_slot(self) -> &'static str {
        item_slot(self.worn, self.worn_slot, self.off_hand)
    }

    /// Keeps owner item scaling independent of offhand and worn item models.
    pub fn main_hand_scale(self) -> f32 {
        if self.off_hand || self.worn {
            1.0
        } else {
            self.held_item_scale
                .filter(|value| value.is_finite() && *value > 0.0)
                .unwrap_or(1.0)
        }
    }

    /// Selects the rendered hand from the owner's first-person use frame.
    pub fn for_hand(self, off_hand: bool) -> Self {
        if off_hand {
            let (animation_frame, hand_charged) =
                self.offhand_frame.unwrap_or((self.animation_frame, false));
            Self {
                off_hand,
                animation_frame,
                hand_charged,
                ..self
            }
        } else {
            Self {
                off_hand,
                use_elapsed_ticks: self.use_elapsed_ticks.filter(|_| !self.off_hand),
                ..self
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AttachableQueryContext {
    pub first_person: bool,
    pub off_hand: bool,
    pub worn: bool,
    pub worn_slot: u8,
    pub is_paperdoll: bool,
    pub frame_alpha: f32,
    pub delta_seconds: Option<f32>,
    pub animation_frame: u32,
    pub use_elapsed_ticks: Option<u32>,
    pub max_use_ticks: u32,
    pub owner_life_tick: u64,
}

impl AttachableQueryContext {
    /// Returns the model binding name assigned to the rendered equipment slot.
    pub(super) fn item_slot(self) -> &'static str {
        item_slot(self.worn, self.worn_slot, self.off_hand)
    }
}

/// Shares the slot context between query evaluation and owner-bone placement.
fn item_slot(worn: bool, worn_slot: u8, off_hand: bool) -> &'static str {
    if worn {
        match worn_slot {
            0 => "head",
            1 => "torso",
            AttachableAnimationInput::BODY_SLOT => "body",
            _ => "",
        }
    } else if off_hand {
        "off_hand"
    } else {
        "main_hand"
    }
}

/// The owner bone an item slot draws on, as `query.item_slot_to_bone_name` answers. Other names
/// pass through.
pub(super) fn slot_bone_name(slot: &str) -> &str {
    match slot {
        "main_hand" => "rightitem",
        "off_hand" => "leftitem",
        name => name,
    }
}

/// Sets equipment-only context values after inheriting the owner's script variables.
pub(super) fn apply_context_variables(
    engine: &EngineSlots,
    variables: &mut MolangVariables,
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    input: &ActorTickInput,
) {
    if let Some(attachable) = context.attachable {
        variables.set_actor_reference(engine.context_owning_entity, actor.runtime_id());
        variables.set(
            engine.context_first_person,
            f32::from(attachable.first_person),
        );
        variables.set(engine.context_paperdoll, f32::from(attachable.is_paperdoll));
        variables.set_string(engine.context_item_slot, attachable.item_slot());
        variables.set(engine.attack_time, input.attack_time);
    }
}

/// Evaluated geometry and layers in the item's own model frame, before the owner bone.
#[derive(Clone, Copy, Debug)]
pub struct AttachableRigSnapshot<'a> {
    pub geometry: u32,
    pub pose: &'a [BoneTransform],
    pub bone_names: &'a [Box<str>],
    pub render: &'a [RenderTextureLayer],
    visibility: RenderVisibility,
    pub scale: f32,
    pub axis_scale: [f32; 3],
    bones: &'a [RuntimeBone],
    layer_skeletons: &'a BTreeMap<u32, Option<Arc<render::LayerSkeleton>>>,
    bound: &'a BoundBones,
}

/// The skeletal frame inherited by an attachable root and all its descendants.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AttachableBoneParent<'a> {
    Actor,
    OwnerNamed(&'a str),
    BindingExpression,
}

impl<'a> AttachableRigSnapshot<'a> {
    /// Whether the controllers are inactive or leave no visible primitives on any layer.
    /// A missing texture or sampler alone does not establish that intent.
    pub fn hides_model(&self, geometries: &[assets::EntityGeometry]) -> bool {
        if self.render.is_empty() {
            // An active controller can also lose its draw to an incomplete material.
            return self.visibility.controllers == crate::ControllerActivity::Inactive;
        }
        self.render.iter().all(|layer| {
            let bones = if layer.geometry.is_some() {
                layer.pose.len()
            } else {
                self.bone_names.len()
            };
            if bones != 0 && layer.hidden_bones.len() == bones {
                return true;
            }
            let index = layer.geometry.unwrap_or(self.geometry) as usize;
            geometries.get(index).is_some_and(|geometry| {
                // Inherited bones may supply faces absent from the local definition.
                geometry.inherits.is_none()
                    && geometry.bones.iter().enumerate().all(|(i, bone)| {
                        bone.never_render == Some(true)
                            || (bone.cubes.is_empty()
                                && bone.texture_meshes.is_empty()
                                && !bone.has_polygons())
                            || layer.hidden_bones.binary_search(&(i as u32)).is_ok()
                    })
            })
        })
    }

    /// Resolves the owner frame a bone hangs from, its own or its nearest bound ancestor's,
    /// without allocating or copying its pose.
    pub fn bone_parent(&self, geometry: u32, index: usize) -> Option<AttachableBoneParent<'a>> {
        let (bones, names) = self.skeleton(geometry)?;
        let mut root = index;
        for _ in 0..bones.len() {
            let bone = bones.get(root)?;
            if let Some(parent) = bone.frame_parent() {
                root = parent;
                continue;
            }
            return Some(match bone.attachable_root {
                AttachableRootFrame::Actor => AttachableBoneParent::Actor,
                AttachableRootFrame::MatchingOwnerName => {
                    AttachableBoneParent::OwnerNamed(names.get(root)?)
                }
                AttachableRootFrame::BindingExpression => AttachableBoneParent::BindingExpression,
                AttachableRootFrame::BindingTarget => {
                    AttachableBoneParent::OwnerNamed(self.bound.named(geometry, root)?)
                }
            });
        }
        None
    }

    /// Whether a bone that shares a body bone's name draws from its own pose, the one its children
    /// continue from, instead of copying that body bone. A binding the owner can follow keeps the
    /// bone's authored place, and a nested bone can take its name on a controller model the owner
    /// draws first. A root without a binding stays on the body.
    pub fn leaves_body(
        &self,
        geometry: u32,
        index: usize,
        owner: crate::attachment::OwnerSkeleton<'_>,
    ) -> bool {
        self.skeleton(geometry)
            .and_then(|(bones, names)| Some((bones.get(index)?, names.get(index)?)))
            .is_some_and(|(bone, name)| match bone.attachable_root {
                AttachableRootFrame::Actor => false,
                AttachableRootFrame::MatchingOwnerName => {
                    bone.parent.is_some() && owner.on_model(name)
                }
                AttachableRootFrame::BindingExpression => owner.has(self.bound.slot),
                AttachableRootFrame::BindingTarget => self
                    .bound
                    .named(geometry, index)
                    .is_some_and(|target| owner.has(target)),
            })
    }

    /// The body bone that bone `index` of a worn model copies: the one sharing its name, unless
    /// the bone [leaves the body](Self::leaves_body).
    pub fn body_bone(
        &self,
        geometry: u32,
        index: usize,
        owner: crate::attachment::OwnerSkeleton<'_>,
    ) -> Option<usize> {
        let (_, names) = self.skeleton(geometry)?;
        let name = names.get(index)?;
        let body = owner
            .names
            .iter()
            .position(|body| body.eq_ignore_ascii_case(name))?;
        (!self.leaves_body(geometry, index, owner)).then_some(body)
    }

    fn skeleton(&self, geometry: u32) -> Option<(&'a [RuntimeBone], &'a [Box<str>])> {
        if geometry == self.geometry {
            return Some((self.bones, self.bone_names));
        }
        let skeleton = self.layer_skeletons.get(&geometry)?.as_ref()?;
        Some((&skeleton.bones, &skeleton.names))
    }
}

#[derive(Debug)]
struct AttachableState {
    identifier: Arc<str>,
    bound: BoundBones,
    rig: ActorRigState,
    last_used: u64,
    preview: Option<Preview>,
    static_draw: Option<static_draw::StaticDraw>,
}

impl AttachableState {
    /// Marks the retained result as this evaluation's when no input it reads has changed.
    fn reuses_static(
        &mut self,
        identifier: &str,
        owner: &dyn AnimatedActor,
        owner_rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        evaluation: u64,
    ) -> bool {
        if self.identifier.as_ref() != identifier {
            return false;
        }
        self.discard_preview();
        let unchanged = self.static_draw.as_mut().is_some_and(|cached| {
            cached.input.matches(owner, owner_rig, input)
                && cached
                    .owner_names
                    .matches(owner_rig.bone_names, owner_rig.presentation_revision)
                && cached
                    .owner_layers
                    .iter()
                    .copied()
                    .eq(static_draw::owner_layer_models(owner_rig))
        });
        if unchanged {
            self.rig.completed_tick = owner_rig.completed_tick;
            self.last_used = evaluation;
        }
        unchanged
    }
}

/// Retained script/controller state per owner, hand and render perspective.
#[derive(Debug)]
pub struct AttachablesRuntime {
    assets: Arc<RuntimeEntityAssets>,
    layout: VariableLayout,
    prepared_variables: BTreeMap<usize, Option<static_draw::Preparation>>,
    states: BTreeMap<AttachableKey, AttachableState>,
    evaluations: u64,
    previewing: bool,
    previewed: Vec<AttachableKey>,
    selection_variables: MolangVariables,
    selection_stack: Vec<evaluation::MolangValue>,
    selections: selection::SelectionCache,
    #[cfg(test)]
    commits: u64,
}

impl AttachablesRuntime {
    pub fn new(assets: Arc<RuntimeEntityAssets>) -> Self {
        let layout = VariableLayout::new(&assets);
        let selection_variables = layout.fresh(1);
        Self {
            layout,
            selection_variables,
            selection_stack: Vec::new(),
            selections: selection::SelectionCache::default(),
            assets,
            prepared_variables: BTreeMap::new(),
            states: BTreeMap::new(),
            evaluations: 0,
            previewing: false,
            previewed: Vec::new(),
            #[cfg(test)]
            commits: 0,
        }
    }

    /// Discards owner lifetimes when a session ends or its active asset catalog changes.
    pub fn clear(&mut self) {
        self.layout.plans.clear();
        self.prepared_variables.clear();
        self.states.clear();
        self.selections = selection::SelectionCache::default();
        self.previewed.clear();
        self.previewing = false;
    }

    /// Starts exact readiness draws while keeping their authored VM results uncommitted.
    pub fn begin_preview(&mut self) {
        self.finish_preview(false);
        self.previewing = true;
    }

    /// Leaves preview evaluation mode while retaining the bounded hand results for selection.
    pub fn end_preview(&mut self) {
        self.previewing = false;
    }

    /// Commits reused readiness results once, or restores discarded geometry before final drawing.
    pub fn finish_preview(&mut self, commit: bool) {
        self.previewing = false;
        for key in self.previewed.drain(..) {
            if let Some(state) = self.states.get_mut(&key) {
                if commit {
                    let committed = state.commit_preview();
                    #[cfg(test)]
                    {
                        self.commits += u64::from(committed);
                    }
                    #[cfg(not(test))]
                    let _ = committed;
                } else {
                    state.discard_preview();
                }
            }
        }
    }

    /// Runs authored item scripts with owner queries and native render-time item inputs.
    /// The returned pose has already sampled `frame_alpha`; do not interpolate it again.
    pub fn evaluate(
        &mut self,
        identifier: &str,
        owner: &dyn AnimatedActor,
        owner_rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
    ) -> Option<AttachableRigSnapshot<'_>> {
        let key = (
            owner_rig.actor,
            input.off_hand,
            input.first_person,
            input.worn,
            if input.worn { input.worn_slot } else { 0 },
        );
        // An unchanged result needs neither the definition search nor the state admission below.
        if !self.previewing
            && self.states.get_mut(&key).is_some_and(|state| {
                state.reuses_static(identifier, owner, owner_rig, input, self.evaluations + 1)
            })
        {
            self.evaluations += 1;
            let state = self.states.get(&key)?;
            return state.snapshot(&self.assets, state.rig.rig_binding);
        }
        if self
            .states
            .first_key_value()
            .is_some_and(|((actor, ..), _)| actor.session_id != owner_rig.actor.session_id)
        {
            self.states.clear();
            self.previewed.clear();
        }
        if !self.states.contains_key(&key) {
            let first = ActorLifetimeId {
                spawn_revision: 0,
                ..owner_rig.actor
            };
            let last = ActorLifetimeId {
                spawn_revision: u64::MAX,
                ..owner_rig.actor
            };
            let mut stale = [None; STATES_PER_OWNER];
            for (slot, (&key, _)) in stale.iter_mut().zip(
                self.states
                    .range((first, false, false, false, 0)..=(last, true, true, true, u8::MAX)),
            ) {
                if key.0 != owner_rig.actor {
                    *slot = Some(key);
                }
            }
            for key in stale.into_iter().flatten() {
                self.states.remove(&key);
            }
        }
        let binding = self.assets.attachable_rig_binding(identifier)?;
        self.evaluations += 1;
        // Departed owners are never announced here; the least recently drawn state makes room.
        if !self.states.contains_key(&key)
            && self.states.len() >= MAX_ATTACHABLE_STATES
            && let Some(stale) = self
                .states
                .iter()
                .min_by_key(|(_, state)| state.last_used)
                .map(|(key, _)| *key)
        {
            self.states.remove(&stale);
        }
        if self
            .states
            .get(&key)
            .is_none_or(|state| state.identifier.as_ref() != identifier)
        {
            let rig = resolve_binding(
                &self.assets,
                &self.layout,
                owner,
                owner_rig.completed_tick,
                binding,
            )?;
            self.states.insert(
                key,
                AttachableState {
                    identifier: Arc::from(identifier),
                    bound: BoundBones::resolve(&self.assets, &rig, input),
                    rig,
                    last_used: 0,
                    preview: None,
                    static_draw: None,
                },
            );
        }
        let entry = self.states.get_mut(&key)?;
        entry.discard_preview();
        entry.last_used = self.evaluations;
        entry.static_draw = None;
        let state = &mut entry.rig;
        let mut context = selection::owner_context(owner_rig, input);
        if !input.worn && input.off_hand {
            context
                .off_hand
                .get_or_insert_with(|| Arc::from(identifier));
        } else if !input.worn {
            context
                .main_hand
                .get_or_insert_with(|| Arc::from(identifier));
        }
        state.history.clear();
        state
            .history
            .push_back(selection::owner_frame(owner, owner_rig, input));
        let allowance = molang_tick_budget(&self.assets, binding);
        let mut world_left = allowance;
        let mut budget = EvalBudget {
            actor_left: allowance,
            world_left: &mut world_left,
            work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
            used: 0,
            stack: OperandStack::lease(),
            static_draw: self
                .prepared_variables
                .entry(binding)
                .or_insert_with(|| static_draw::prepared_variables(&self.assets, binding))
                .as_ref()
                .filter(|_| !self.previewing)
                .map(static_draw::Proof::selecting),
        };
        let geometry = if self.previewing {
            geometry::reselect_geometry_preview(
                &self.assets,
                &self.layout,
                state,
                owner,
                &context,
                &mut budget,
            )
        } else {
            geometry::reselect_geometry(
                &self.assets,
                &self.layout,
                state,
                owner,
                &context,
                &mut budget,
            );
            None
        };
        render::bind_attachable_bones(
            state,
            self.assets.rig_geometries()[state.geometry_binding].geometry,
            &entry.bound,
            crate::attachment::OwnerSkeleton::body(&[], &[], owner_rig.bone_names)
                .with_layers(owner_rig),
        );
        let evaluated = match evaluate_state(
            &self.assets,
            &self.layout,
            state,
            owner,
            &context,
            owner_rig.completed_tick,
            &mut budget,
            EvaluationPass::Tick,
            Some(tick::EvaluationInheritance {
                variables: owner_rig.animation_variables,
                overrides: input.owner_variables,
            }),
            hud::Output::Full,
            &mut Default::default(),
        ) {
            Ok(evaluated) => evaluated,
            Err(_) => {
                if let Some(geometry) = geometry {
                    geometry.restore(state);
                }
                return None;
            }
        };
        let retain_static = budget.static_draw.filter(|_| {
            evaluated.render.is_some()
                && static_draw::clocks_are_timeless(&self.assets, &evaluated.clip_clocks)
                && static_draw::eligible(&self.assets, state, &evaluated.controllers)
        });
        if self.previewing {
            entry.preview = Some(Preview {
                evaluated,
                tick: owner_rig.completed_tick,
                geometry,
            });
            if !self.previewed.contains(&key) {
                self.previewed.push(key);
            }
        } else {
            let drawable = entry.commit(evaluated, owner_rig.completed_tick);
            #[cfg(test)]
            {
                self.commits += 1;
            }
            if !drawable {
                return None;
            }
            if let Some(proof) = retain_static {
                let mut owner_names = OwnerBoneNames::default();
                owner_names.retain(owner_rig.bone_names, owner_rig.presentation_revision);
                entry.static_draw = Some(static_draw::StaticDraw {
                    input: static_draw::Inputs::new(
                        owner,
                        owner_rig,
                        input,
                        proof.reads_attack_time,
                    ),
                    owner_names,
                    owner_layers: static_draw::owner_layer_models(owner_rig).collect(),
                });
            }
        }
        entry.snapshot(&self.assets, binding)
    }
}

/// Vanilla attachable setup binds every bone, nested ones included: a binding expression first,
/// then an owner bone of the same name. A bound bone leaves its authored parent chain and hangs
/// from the owner bone. Only name matches clear the authored default TRS; animation restores
/// the bone defaults of an expression afterward. Vanilla binds nothing when the owner lacks the
/// bone a binding names. Cinnabar chooses to keep a held root in its hand, and to try any other
/// bone's own name before leaving a worn root on the rendered slot.
pub(super) fn bind_bones(
    bones: &mut [RuntimeBone],
    names: &[Box<str>],
    geometry: u32,
    bound: &BoundBones,
    owner: crate::attachment::OwnerSkeleton<'_>,
) {
    for (index, (bone, name)) in bones.iter_mut().zip(names).enumerate() {
        let named = bound.named(geometry, index);
        bone.attachable_root = if named.is_some_and(|target| owner.has(target)) {
            AttachableRootFrame::BindingTarget
        } else if bone.has_binding_expression
            && (named.is_none() && owner.has(bound.slot)
                || bone.parent.is_none() && !(bound.worn && owner.has(name)))
        {
            AttachableRootFrame::BindingExpression
        } else if owner.has(name) {
            AttachableRootFrame::MatchingOwnerName
        } else {
            AttachableRootFrame::Actor
        };
    }
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
#[path = "attachable/preview_tests.rs"]
mod preview_tests;

#[cfg(test)]
#[path = "attachable/owner_reference_tests.rs"]
mod owner_reference_tests;

#[cfg(test)]
#[path = "attachable/owner_context_tests.rs"]
mod owner_context_tests;

#[cfg(test)]
#[path = "attachable/activation_clock_tests.rs"]
mod activation_clock_tests;

#[cfg(test)]
#[path = "attachable/parent_frame_tests.rs"]
mod parent_frame_tests;

#[cfg(test)]
mod spear_tests;

#[cfg(test)]
#[path = "attachable/selection_tests.rs"]
mod review_tests;

//! Owner conditions select an item definition before its animation state is created.
use super::*;
use crate::evaluation::{Evaluator, ObservedInputs};

type SelectionKey = (AttachableKey, u32);

/// Common owner inputs prepared lazily for one equipment search, never retained across calls.
struct PreparedOwner {
    context: ActorTickContext,
    input: ActorTickInput,
    frame_alpha: f32,
}

/// Bounded predicate results whose observed owner inputs are still identical.
#[derive(Debug, Default)]
pub(super) struct SelectionCache {
    entries: BTreeMap<SelectionKey, (ObservedInputs, bool)>,
    weight: usize,
    /// Type predicates depend on the exact owner identifier, including custom namespaces.
    types: BTreeMap<Arc<str>, BTreeMap<u32, bool>>,
    type_count: usize,
}

impl SelectionCache {
    /// Bound retained server identifiers independently of the observed-read journal.
    fn insert_type(&mut self, owner: &Arc<str>, condition: u32, result: bool) {
        if self.type_count == MAX_ANIMATED_ACTORS
            && let Some(mut first) = self.types.first_entry()
        {
            first.get_mut().pop_first();
            if first.get().is_empty() {
                first.remove();
            }
            self.type_count -= 1;
        }
        self.types
            .entry(Arc::clone(owner))
            .or_default()
            .insert(condition, result);
        self.type_count += 1;
    }

    /// Replaces an entry and evicts entries before retained reads exceed one world budget.
    fn insert(&mut self, key: SelectionKey, reads: ObservedInputs, result: bool) {
        if let Some((old, _)) = self.entries.remove(&key) {
            self.weight -= old.weight();
        }
        let weight = reads.weight();
        if weight > MAX_MOLANG_OPS_PER_WORLD_TICK {
            return;
        }
        while self.weight + weight > MAX_MOLANG_OPS_PER_WORLD_TICK {
            let Some((_, (old, _))) = self.entries.pop_first() else {
                break;
            };
            self.weight -= old.weight();
        }
        self.weight += weight;
        self.entries.insert(key, (reads, result));
    }
}

impl AttachablesRuntime {
    /// Tries owner-admitted item mappings before the ordinary definition within one budget.
    /// `drawable` rejects resources the caller cannot render without changing owner evaluation.
    #[allow(clippy::too_many_arguments)]
    pub fn select_equipment_binding(
        &mut self,
        catalog: &assets::RuntimeEquipmentCatalog,
        identifier: &str,
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        operations_left: &mut usize,
        drawable: impl Fn(&assets::EquipmentBinding) -> bool,
    ) -> Option<usize> {
        let range = catalog.binding_range(identifier);
        let start = range.start;
        let candidates = catalog.bindings()[range].iter().enumerate().rev();
        let mut prepared = None;
        candidates
            .clone()
            .filter(|(_, binding)| binding.attachable.is_some())
            .chain(candidates.filter(|(_, binding)| binding.attachable.is_none()))
            .find_map(|(offset, binding)| {
                let matches = self
                    .matches_prepared_owner(
                        binding.attachable_identifier(),
                        owner,
                        rig,
                        input,
                        operations_left,
                        &mut prepared,
                    )
                    .unwrap_or(binding.attachable.is_none());
                (matches && drawable(binding)).then_some(start + offset)
            })
    }

    /// Whether selecting `identifier`'s definition evaluates an owner condition, which may read
    /// per-frame owner state such as the frame fraction.
    pub fn has_item_condition(&self, identifier: &str) -> bool {
        self.assets
            .attachable_rig_binding(identifier)
            .is_some_and(|binding| self.assets.rig_bindings()[binding].item_condition.is_some())
    }

    /// Whether every player answers `identifier`'s owner condition alike, whatever its state.
    pub fn players_answer_alike(&self, identifier: &str) -> bool {
        self.assets
            .attachable_rig_binding(identifier)
            .and_then(|binding| self.assets.rig_bindings()[binding].item_condition)
            .is_none_or(|condition| reads_only_owner_type(&self.assets, condition))
    }

    /// Tests an owner condition within the caller's shared operation budget; absent rigs stay unresolved.
    pub fn matches_owner(
        &mut self,
        identifier: &str,
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        operations_left: &mut usize,
    ) -> Option<bool> {
        self.matches_prepared_owner(identifier, owner, rig, input, operations_left, &mut None)
    }

    /// Shares the owner prefix while each predicate restores its own writes before returning.
    #[allow(clippy::too_many_arguments)]
    fn matches_prepared_owner(
        &mut self,
        identifier: &str,
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        operations_left: &mut usize,
        prepared: &mut Option<PreparedOwner>,
    ) -> Option<bool> {
        let binding = self.assets.attachable_rig_binding(identifier)?;
        let Some(condition) = self.assets.rig_bindings()[binding].item_condition else {
            return Some(true);
        };
        if *operations_left == 0 {
            return Some(false);
        }
        let owner_type = query::owner_identifier(owner);
        if let Some(&result) = self
            .selections
            .types
            .get(owner_type)
            .and_then(|answers| answers.get(&condition))
        {
            *operations_left -= 1;
            return Some(result);
        }
        let prepared = prepared.get_or_insert_with(|| self.prepare_owner(owner, rig, input));
        let evaluator = Evaluator {
            assets: &self.assets,
            pack: true,
            layout: &self.layout,
            program: None,
            actor: owner,
            input: &prepared.input,
            context: &prepared.context,
            anim_tick: rig.animation_variables.anim_tick(),
            anim_time: None,
            swell_amount: None,
            frame: None,
            presentation_alpha: Some(prepared.frame_alpha),
            query_history: None,
            life_tick: rig.animation_variables.life_tick(),
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: None,
            bones: &[],
            bone_names: &[],
            camera_read: None,
        };
        let key = (
            (
                rig.actor,
                input.off_hand,
                input.first_person,
                input.worn,
                input.worn_slot,
            ),
            condition,
        );
        if self
            .selections
            .entries
            .first_key_value()
            .is_some_and(|((actor, _), _)| actor.0.session_id != rig.actor.session_id)
        {
            self.selections = SelectionCache::default();
        }
        if let Some((reads, result)) = self.selections.entries.get(&key) {
            match reads.matches(&evaluator, &self.selection_variables, operations_left) {
                Some(true) => return Some(*result),
                None => return Some(false),
                Some(false) => {}
            }
        }
        if *operations_left == 0 {
            return Some(false);
        }
        let mut reads = ObservedInputs::new(&self.selection_variables);
        let mut budget = EvalBudget {
            actor_left: *operations_left,
            world_left: operations_left,
            work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
            used: 0,
            stack: OperandStack(std::mem::take(&mut self.selection_stack)),
            static_draw: None,
        };
        let result = evaluator.run_observed(
            condition as usize,
            &mut self.selection_variables,
            0.0,
            &mut budget,
            Some(&mut reads),
        );
        self.selection_stack = std::mem::take(&mut budget.stack.0);
        reads.restore(&mut self.selection_variables);
        let matches = result.as_ref().is_ok_and(|value| value.truthy());
        if result.is_ok() {
            if reads_only_owner_type(&self.assets, condition) {
                self.selections.insert_type(owner_type, condition, matches);
            } else {
                self.selections.insert(key, reads, matches);
            }
        }
        Some(matches)
    }

    /// Resets the full layout and inherits immutable owner values once before conditional search.
    fn prepare_owner(
        &mut self,
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
    ) -> PreparedOwner {
        let frame_alpha = sample_alpha(input);
        let context = owner_context(rig, input);
        let tick_input = owner_frame(owner, rig, input);
        self.selection_variables
            .reset(owner.runtime_id() ^ owner.spawn_revision().rotate_left(32));
        tick::apply_engine_variables(
            &self.layout.engine,
            &mut self.selection_variables,
            owner,
            &context,
            &tick_input,
            &motion::MotionState::default(),
        );
        rig.animation_variables
            .copy_to(&self.assets, &self.layout, &mut self.selection_variables);
        rig.animation_variables.sample_spear_to(
            &self.assets,
            &self.layout,
            &mut self.selection_variables,
            owner,
            &tick_input,
            frame_alpha,
        );
        for (name, value) in input.owner_variables {
            self.selection_variables
                .set(self.layout.named_slot(&self.assets, name), *value);
        }
        apply_context_variables(
            &self.layout.engine,
            &mut self.selection_variables,
            owner,
            &context,
            &tick_input,
        );
        PreparedOwner {
            input: tick_input.evaluated_in(&context),
            context,
            frame_alpha,
        }
    }
}

/// Whether a condition reads nothing but the owner's type, as stock player armour does.
fn reads_only_owner_type(assets: &RuntimeEntityAssets, condition: u32) -> bool {
    static_draw::expression_ops(assets, condition as usize).is_some_and(|ops| {
        ops.iter().all(|op| match *op {
            MolangOp::LoadQuery(symbol)
            | MolangOp::CallQuery(assets::MolangCall {
                symbol,
                arguments: 0,
            }) => {
                assets
                    .molang_symbols()
                    .get(symbol as usize)
                    .and_then(|symbol| assets::MolangQuery::from_name(&symbol.identifier))
                    == Some(assets::MolangQuery::OwnerIdentifier)
            }
            MolangOp::Push(_)
            | MolangOp::PushString(_)
            | MolangOp::Pop
            | MolangOp::Not
            | MolangOp::Truthy
            | MolangOp::Equal
            | MolangOp::NotEqual
            | MolangOp::Jump(_)
            | MolangOp::JumpIfFalse(_)
            | MolangOp::JumpIfTrue(_)
            | MolangOp::Return => true,
            _ => false,
        })
    })
}

/// Builds the equipment owner's complete query context for selection and animation.
pub(super) fn owner_context(
    owner_rig: &ActorRigSnapshot<'_>,
    input: AttachableAnimationInput<'_>,
) -> ActorTickContext {
    let frame_alpha = sample_alpha(input);
    let query_context = AttachableQueryContext {
        first_person: input.first_person,
        off_hand: input.off_hand,
        worn: input.worn,
        worn_slot: input.worn_slot,
        is_paperdoll: input.is_paperdoll,
        frame_alpha,
        delta_seconds: input
            .delta_seconds
            .filter(|delta| delta.is_finite() && *delta >= 0.0),
        animation_frame: input.animation_frame,
        use_elapsed_ticks: input.use_elapsed_ticks,
        max_use_ticks: input.max_use_ticks,
        owner_life_tick: owner_rig.animation_variables.life_tick(),
    };
    let (main_hand_kinetic, main_hand_swing_seconds) = owner_rig.animation_variables.item_timings();
    let owner_context = owner_rig.animation_variables.owner_context();
    ActorTickContext {
        // Attachables use render time, independently of the owner's tick batching.
        animation_elapsed_ticks: None,
        main_hand_kinetic,
        main_hand_swing_seconds,
        main_hand_is_spear: owner_rig.animation_variables.is_spear(),
        is_local_first_person: input.first_person,
        is_in_ui: input.is_in_ui || owner_context.is_some_and(|owner| owner.is_in_ui),
        is_local_player: input.is_local_player
            || input.first_person
            || owner_context.is_some_and(|owner| owner.is_local_player),
        hand_charged: input.hand_charged,
        main_hand_max_use_ticks: input.max_use_ticks,
        attachable: Some(query_context),
        owner_locators: owner_rig.animation_variables.root_locators(),
        main_hand: input.owner_main_hand.map(Arc::from),
        off_hand: input.owner_off_hand.map(Arc::from),
        ..owner_context.cloned().unwrap_or_default()
    }
}

/// The attack channel follows the local physics fraction even when the arm uses render time.
pub(super) fn attack_time(rig: &ActorRigSnapshot<'_>, input: AttachableAnimationInput<'_>) -> f32 {
    rig.item_animation[0]
        .interpolate(
            rig.item_animation[1],
            rig.java
                .local_swing_alpha
                .unwrap_or_else(|| sample_alpha(input)),
        )
        .attack_time
}

/// Samples the owner frame shared by predicates and attachable evaluation, including Java swing.
pub(super) fn owner_frame(
    owner: &dyn AnimatedActor,
    rig: &ActorRigSnapshot<'_>,
    input: AttachableAnimationInput<'_>,
) -> ActorTickInput {
    let alpha = sample_alpha(input);
    let item = rig.item_animation[0].interpolate(rig.item_animation[1], alpha);
    let offhand = rig.off_hand_animation[0].interpolate(rig.off_hand_animation[1], alpha);
    ActorTickInput {
        position: owner.position(),
        velocity: owner.velocity(),
        on_ground: owner.on_ground(),
        body_yaw: rig.body_yaw,
        head_yaw: owner.head_yaw(),
        pitch: owner.pitch(),
        item_use_ticks: input.use_elapsed_ticks.unwrap_or(0),
        attack_time: attack_time(rig, input),
        arm_height: item.arm_height,
        off_hand_arm_height: offhand.arm_height,
        ..rig.animation_variables.input().unwrap_or_default()
    }
}

/// Normalizes the presentation fraction before every owner-frame consumer samples it.
pub(super) fn sample_alpha(input: AttachableAnimationInput<'_>) -> f32 {
    if input.frame_alpha.is_finite() {
        input.frame_alpha.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[test]
fn owner_type_pressure_evicts_individual_answers_and_keeps_namespaces_distinct() {
    let mut cache = SelectionCache::default();
    let mob: Arc<str> = "z:mob".into();
    cache.insert_type(&mob, 0, true);
    cache.insert_type(&mob, 1, false);
    for index in 0..2 * MAX_ANIMATED_ACTORS {
        let other: Arc<str> = format!("a{index}:mob").into();
        cache.insert_type(&other, 0, false);
        assert!(!cache.types[&other][&0]);
    }
    assert!(cache.types[&mob][&0]);
    assert!(!cache.types[&mob][&1]);
    assert_eq!(cache.types.len() + 1, MAX_ANIMATED_ACTORS);
    assert_eq!(cache.type_count, MAX_ANIMATED_ACTORS);
}

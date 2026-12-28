//! Owner variables and query inputs inherited by equipment.
use super::*;

impl<'a> ActorAnimationVariables<'a> {
    /// Changes the script component while retaining its actor clocks and query inputs. The new
    /// component keeps no tick start, so an authored spear pose stays at its tick.
    pub(crate) fn with_variables(mut self, variables: &'a MolangVariables) -> Self {
        self.variables = Some(variables);
        self.tick_start = None;
        self
    }

    /// Whether the owner's first-person hand keeps its 1.12 placement, whatever their posture.
    pub fn uses_legacy_hand(self, actor: &dyn AnimatedActor) -> bool {
        self.item_context
            .is_some_and(|context| super::super::legacy_swing::first_person(actor, context))
    }

    /// The attack profile the owner's last evaluated context used.
    pub fn combat_visuals(self) -> render_api::CombatVisuals {
        self.item_context
            .map_or_else(Default::default, |context| context.combat_visuals)
    }

    /// The variables of a rig from `assets` that ran no script.
    #[cfg(any(test, feature = "test-support"))]
    pub fn of_catalog(assets: &'a RuntimeEntityAssets) -> Self {
        Self {
            assets: Some(assets),
            ..Self::default()
        }
    }

    /// Borrows completed owner script values and retains its query clocks.
    pub(crate) fn new(
        assets: Option<&'a RuntimeEntityAssets>,
        variables: &'a MolangVariables,
        life_tick: u64,
        anim_tick: u64,
    ) -> Self {
        Self {
            assets,
            variables: Some(variables),
            life_tick,
            anim_tick,
            input: None,
            item_context: None,
            rig: None,
            tick_start: None,
        }
    }

    /// Equipment observes the same fixed-tick movement and swim blend as its owner.
    pub(crate) fn with_input(mut self, input: Option<ActorTickInput>) -> Self {
        self.input = input;
        self
    }

    /// Retains item component facts and the rig that samples the spear pose between ticks.
    pub(crate) fn with_rig(
        mut self,
        layout: Option<&'a VariableLayout>,
        state: &'a ActorRigState,
    ) -> Self {
        self.item_context = Some(&state.query_context);
        self.rig = layout.map(|layout| (layout, state));
        self.tick_start = state.render_frame.as_ref().map(|frame| &frame.motion);
        self
    }

    /// Borrows all owner query inputs, including equipment and synced property definitions.
    pub(crate) fn owner_context(self) -> Option<&'a ActorTickContext> {
        self.item_context
    }

    /// Root model offsets are shared across all equipment evaluating on this actor.
    pub(crate) fn root_locators(self) -> Option<Arc<RootLocators>> {
        self.rig?.1.layer_models.rest_pivots.locators.clone()
    }

    /// Selected owner component facts also serve owning-entity queries on held attachables.
    pub(crate) fn item_timings(self) -> (Option<protocol::KineticWeaponTiming>, Option<f32>) {
        self.item_context.map_or((None, None), |context| {
            (context.main_hand_kinetic, context.main_hand_swing_seconds)
        })
    }

    /// The owning item's explicit tag stays available to attachable query contexts.
    pub(crate) fn is_spear(self) -> bool {
        self.item_context
            .is_some_and(|context| context.main_hand_is_spear)
    }

    /// Samples the owner's spear pose at the held item's frame fraction, from the native formulas
    /// or the owner script that authors it. `output` belongs to `layout`, the item's catalog.
    pub(crate) fn sample_spear_to(
        self,
        assets: &RuntimeEntityAssets,
        layout: &VariableLayout,
        output: &mut MolangVariables,
        actor: &dyn AnimatedActor,
        input: &ActorTickInput,
        alpha: f32,
    ) {
        let (Some(context), Some((_, state))) = (self.item_context, self.rig) else {
            return;
        };
        let at_frame = || ActorTickContext {
            frame_alpha: alpha,
            ..context.clone()
        };
        if state.complete_spear_variables {
            let spear = &layout.engine.spear;
            spear.apply(output, actor, context, input, input.attack_time, alpha);
            return;
        }
        // Without a use or a moving swing, the pose is the one the owner's tick published.
        let moving = query::main_hand_elapsed_ticks(actor, context, input).is_some()
            || self
                .input
                .is_none_or(|tick| tick.attack_time != input.attack_time);
        if !context.main_hand_is_spear || !moving {
            return;
        }
        let Some(variables) = self.replay_pre_animation(actor, at_frame(), input) else {
            return;
        };
        let sampled = self.with_variables(&variables);
        for name in super::spear::names() {
            if let Some(slot) = layout.named_slot(assets, name)
                && let Some(value) = sampled.value(name)
            {
                output.assign_variable(slot, value);
            }
        }
    }

    /// The owner's variables after its tick scripts run again with these inputs. They start where
    /// the tick did, like the arm's frame, so a script that accumulates never counts it twice.
    fn replay_pre_animation(
        self,
        actor: &dyn AnimatedActor,
        mut context: ActorTickContext,
        input: &ActorTickInput,
    ) -> Option<MolangVariables> {
        let (assets, (layout, state)) = (self.assets?, self.rig?);
        let rig = assets.rig_bindings().get(state.rig_binding)?;
        let script = rig.pre_animation?;
        let start = self.tick_start?;
        let mut variables = start.variables.clone();
        // A view refresh after the tick retains a context in which no time passed.
        context.animation_elapsed_ticks = start.context.animation_elapsed_ticks;
        variables.set(layout.engine.attack_time, input.attack_time);
        let allowance = molang_tick_budget(assets, state.rig_binding);
        let mut world_left = allowance;
        let mut budget = EvalBudget {
            actor_left: allowance,
            world_left: &mut world_left,
            work_left: MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK,
            used: 0,
            stack: OperandStack::lease(),
            static_draw: None,
        };
        let evaluator = Evaluator {
            assets,
            pack: state.pack,
            layout,
            program: None,
            actor,
            input,
            context: &context,
            anim_tick: self.anim_tick,
            anim_time: None,
            swell_amount: None,
            frame: None,
            presentation_alpha: None,
            query_history: None,
            life_tick: self.life_tick,
            finished: (false, false),
            state_time: 0.0,
            rest_pivots: Some(&state.layer_models.rest_pivots),
            bones: state.posed_bones(),
            bone_names: state.posed_bone_names(),
            camera_read: None,
        };
        tick::scale::evaluate_held_item(&evaluator, rig, &mut variables, &mut budget).ok()?;
        evaluator
            .run(script as usize, &mut variables, 0.0, &mut budget)
            .ok()?;
        Some(variables)
    }

    /// Retains query inputs as well as script variables for worn animation clips.
    pub(crate) fn input(self) -> Option<ActorTickInput> {
        self.input
    }

    /// Returns elapsed fixed ticks for this owner lifetime.
    pub(crate) fn life_tick(self) -> u64 {
        self.life_tick
    }

    /// Returns completed fixed ticks since the owner's animation clock was reset.
    pub(crate) fn anim_tick(self) -> u64 {
        self.anim_tick
    }

    /// Reads one inherited value without constructing another variable layout.
    pub(crate) fn value(self, name: &str) -> Option<MolangValue> {
        let symbols = self.assets?.molang_symbols();
        let first = symbols.partition_point(|symbol| symbol.kind < MolangSymbolKind::Variable);
        let end = symbols.partition_point(|symbol| symbol.kind <= MolangSymbolKind::Variable);
        let slot = symbols[first..end]
            .binary_search_by(|symbol| symbol.identifier.as_ref().cmp(name))
            .ok()?;
        self.variables?.variable(slot)
    }

    /// The catalog that owns these retained rig script values.
    pub(crate) fn asset_catalog(self) -> Option<&'a RuntimeEntityAssets> {
        self.assets
    }

    /// Only reuse a rig's prepared models while its geometry indices name the same catalog.
    pub(crate) fn layer_models(self) -> Option<&'a rest_pivots::LayerModels> {
        let models = &self.rig?.1.layer_models;
        std::ptr::eq(models.catalog.as_ptr(), self.assets?).then_some(models)
    }

    /// Copies declared owner variables into the attachable catalog by name.
    pub(crate) fn copy_to(
        self,
        assets: &RuntimeEntityAssets,
        layout: &VariableLayout,
        output: &mut MolangVariables,
    ) {
        let (Some(owner_assets), Some(variables)) = (self.assets, self.variables) else {
            return;
        };
        if std::ptr::eq(owner_assets, assets) {
            for (slot, value) in variables.assigned_variables() {
                output.assign_variable(slot, value);
            }
            return;
        }
        let mapping = self
            .rig
            .and_then(|(owner_layout, _)| layout.owner_mapping(assets, owner_assets, owner_layout));
        if let Some(mapping) = mapping {
            for (offset, value) in variables.assigned_variables() {
                if let Some(&Some(slot)) = mapping.get(offset) {
                    output.assign_variable(slot, value);
                }
            }
        } else {
            // Detached snapshots have no catalog lifetime to anchor a cached mapping.
            let symbols = owner_assets.molang_symbols();
            let first = symbols.partition_point(|symbol| symbol.kind < MolangSymbolKind::Variable);
            let mut resolve = layout.owner_resolver(assets, &symbols[first..]);
            for (offset, value) in variables.assigned_variables() {
                if let Some(slot) = resolve(offset) {
                    output.assign_variable(slot, value);
                }
            }
        }
    }
}

/// One owner catalog per equipment layout. A replaced catalog cannot reuse its slots.
#[derive(Debug)]
pub(super) struct OwnerSlots {
    owner: std::sync::Weak<RuntimeEntityAssets>,
    slots: Box<[Option<usize>]>,
}

impl VariableLayout {
    /// Resolves the two ordered symbol tables once, including names absent from the item.
    fn owner_mapping(
        &self,
        assets: &RuntimeEntityAssets,
        owner: &RuntimeEntityAssets,
        layout: &VariableLayout,
    ) -> Option<&[Option<usize>]> {
        let map = self.owner_slots.get_or_init(|| {
            let source = &owner.molang_symbols()[layout.variable_base..][..layout.variable_count];
            let slots = (0..source.len())
                .map(self.owner_resolver(assets, source))
                .collect();
            OwnerSlots {
                owner: layout.plans.identity(),
                slots,
            }
        });
        std::ptr::eq(map.owner.as_ptr(), owner).then_some(map.slots.as_ref())
    }

    /// Source slots arrive in order, so each destination name is visited at most once.
    fn owner_resolver<'a>(
        &self,
        assets: &'a RuntimeEntityAssets,
        source: &'a [assets::MolangSymbol],
    ) -> impl FnMut(usize) -> Option<usize> + 'a {
        let target = &assets.molang_symbols()[self.variable_base..][..self.variable_count];
        let mut next = 0;
        move |offset| {
            let symbol = source.get(offset)?;
            while next < target.len() && target[next].identifier < symbol.identifier {
                next += 1;
            }
            (next < target.len() && target[next].identifier == symbol.identifier).then_some(next)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equipment_maps_owner_slots_once_and_rejects_another_catalog() {
        let owner = crate::test_support::counting_random_assets();
        let mut store = ActorAnimationStore::with_assets(Arc::clone(&owner));
        let actor = TestActor::default();
        store.insert(1, 0, &actor);
        let mut compiled = crate::test_support::compiled_fixture();
        compiled.molang_symbols[5].identifier = "context.a_unused".into();
        let target = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
        let layout = VariableLayout::new(&target);
        let mut values = store.layout.fresh(9);
        values.set_string(Some(0), "absent");
        values.set(Some(1), -0.0);
        values.set_actor_reference(Some(2), 42);
        let rig = store.get(1).unwrap();
        let inherited = rig.animation_variables.with_variables(&values);
        let mut output = layout.fresh(1);
        inherited.copy_to(&target, &layout, &mut output);
        let ((), allocations) =
            test_alloc::measure(|| inherited.copy_to(&target, &layout, &mut output));
        assert_eq!(allocations, test_alloc::Allocations::default());
        assert_eq!(output.variable(0), None);
        assert_eq!(output.get(Some(1)).unwrap().to_bits(), (-0.0f32).to_bits());
        assert_eq!(output.variable(2), Some(MolangValue::ActorReference(42)));
        let other = crate::test_support::counting_random_assets();
        let other_layout = VariableLayout::new(&other);
        assert!(
            layout
                .owner_mapping(&target, &other, &other_layout)
                .is_none()
        );
    }
}

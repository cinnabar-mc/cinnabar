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

    /// Selects the ordinary legacy attack path using the owner's retained posture and equipment.
    pub fn uses_legacy_swing(self, actor: &dyn AnimatedActor) -> bool {
        self.item_context.is_some_and(|context| {
            super::super::legacy_swing::ordinary(
                actor,
                context,
                self.input.map_or(0.0, |input| input.swim_amount),
            )
        })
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
            spear.apply(output, actor, &at_frame(), input, input.attack_time);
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
        let owner_symbols = owner_assets.molang_symbols();
        let first =
            owner_symbols.partition_point(|symbol| symbol.kind < MolangSymbolKind::Variable);
        for (offset, value) in variables.assigned_variables() {
            let Some(symbol) = owner_symbols.get(first + offset) else {
                break;
            };
            if let Some(slot) = layout.named_slot(assets, &symbol.identifier) {
                output.assign_variable(slot, value);
            }
        }
    }
}

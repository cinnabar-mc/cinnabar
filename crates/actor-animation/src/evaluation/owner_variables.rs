//! Owner variables and query inputs inherited by equipment.
use super::*;

impl<'a> ActorAnimationVariables<'a> {
    /// Changes the script component while retaining its actor clocks and query inputs.
    pub(crate) fn with_variables(mut self, variables: &'a MolangVariables) -> Self {
        self.variables = Some(variables);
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
            complete_spear: false,
        }
    }

    /// Equipment observes the same fixed-tick movement and swim blend as its owner.
    pub(crate) fn with_input(mut self, input: Option<ActorTickInput>) -> Self {
        self.input = input;
        self
    }

    /// Retains item component facts and whether the player needs native spear pose completion.
    pub(crate) fn with_item_context(
        mut self,
        context: Option<&'a ActorTickContext>,
        complete_spear: bool,
    ) -> Self {
        self.item_context = context;
        self.complete_spear = complete_spear;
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

    /// Samples the owner-provided spear variables at the held item's frame fraction.
    pub(crate) fn sample_spear_to(
        self,
        slots: &super::spear::Slots,
        output: &mut MolangVariables,
        actor: &dyn AnimatedActor,
        input: &ActorTickInput,
        alpha: f32,
    ) {
        if self.complete_spear
            && let Some(context) = self.item_context
        {
            let mut context = context.clone();
            context.frame_alpha = alpha;
            slots.apply(output, actor, &context, input, input.attack_time);
        }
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

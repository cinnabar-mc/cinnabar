//! Worn definitions write to the posed owner before its render controllers run.
use super::*;
use assets::item::armour::{ItemArmour, ItemArmourSlot, builtin_item_armour};

#[derive(Debug)]
pub(crate) struct Setups {
    assets: Arc<RuntimeEntityAssets>,
    layout: Arc<VariableLayout>,
    items: HashMap<Box<str>, Vec<Candidate>>,
}

#[derive(Debug)]
struct Candidate {
    condition: Option<u32>,
    script: Option<(Arc<assets::MolangProgram>, Box<VariableLayout>)>,
}

impl Setups {
    /// A session's attachables can dress a rig from either catalog.
    pub(crate) fn bind(
        assets: &Arc<RuntimeEntityAssets>,
        layout: &Arc<VariableLayout>,
    ) -> Option<Arc<Self>> {
        if assets.parent_setups().is_empty() {
            return None;
        }
        let mut items = HashMap::<Box<str>, Vec<Candidate>>::new();
        for setup in assets.parent_setups() {
            items
                .entry(setup.item.clone())
                .or_default()
                .push(Candidate {
                    condition: setup.condition,
                    script: setup.script.as_ref().map(|program| {
                        (
                            Arc::clone(program),
                            Box::new(VariableLayout::from_symbols(program.symbols())),
                        )
                    }),
                });
        }
        Some(Arc::new(Self {
            assets: Arc::clone(assets),
            layout: Arc::clone(layout),
            items,
        }))
    }

    /// Owner predicates run in the attachable's catalog and discard their writes.
    fn matches(
        &self,
        condition: u32,
        slot: usize,
        owner: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<bool, EvalError> {
        let context = ActorTickContext {
            attachable: Some(attachable::AttachableQueryContext {
                first_person: owner.context.is_local_first_person,
                off_hand: false,
                worn: true,
                worn_slot: slot as u8,
                is_paperdoll: owner.context.is_paperdoll,
                frame_alpha: owner.frame_inputs().alpha,
                delta_seconds: None,
                animation_frame: 0,
                use_elapsed_ticks: owner.context.local_item_use_ticks,
                max_use_ticks: owner.context.main_hand_max_use_ticks,
                owner_life_tick: owner.life_tick,
            }),
            ..owner.context.clone()
        };
        let mut scratch = self.layout.fresh(variables.random_state());
        scratch.copy_named_from(
            self.assets.molang_symbols(),
            owner.assets.molang_symbols(),
            variables,
        );
        attachable::apply_context_variables(
            &self.layout.engine,
            &mut scratch,
            owner.actor,
            &context,
            owner.input,
        );
        let evaluator = Evaluator {
            assets: &self.assets,
            pack: true,
            layout: &self.layout,
            context: &context,
            query_history: None,
            ..*owner
        };
        Ok(evaluator
            .run(condition as usize, &mut scratch, 0.0, budget)?
            .truthy())
    }
}

impl ActorRigState {
    /// Separate item programs can read frame inputs the owner's own expressions never reference.
    pub(crate) fn has_worn_setup(&self, context: &ActorTickContext) -> bool {
        self.parent_setups.as_ref().is_some_and(|setups| {
            (0..context.armor.len()).any(|slot| {
                context
                    .worn_item(slot)
                    .is_some_and(|item| setups.items.contains_key(item))
            })
        })
    }

    /// Runs each selected definition once, in equipment order, against the same owner variables.
    pub(crate) fn apply_parent_setup(
        &self,
        owner: &Evaluator<'_>,
        variables: &mut MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<(), EvalError> {
        let context = owner.context;
        if context.attachable.is_some() || query::is_spectator(owner.actor, context) {
            return Ok(());
        }
        'slots: for slot in 0..context.armor.len() {
            let Some(item) = context.worn_item(slot) else {
                continue;
            };
            if let Some(setups) = &self.parent_setups
                && let Some(candidates) = setups.items.get(item)
            {
                for candidate in candidates {
                    if let Some(condition) = candidate.condition
                        && !setups.matches(condition, slot, owner, variables, budget)?
                    {
                        continue;
                    }
                    if let Some((program, layout)) = &candidate.script {
                        run_script(owner, variables, program, layout, budget)?;
                    }
                    continue 'slots;
                }
            }
            // The startup carrier omits the stock scripts, each a single layer assignment.
            if let Some(layer) = stock_layer(item)
                && let Some(slot) = owner.layout.engine.armor_layers[layer]
            {
                variables.store(Place::Variable(slot), MolangValue::Number(0.0))?;
            }
        }
        Ok(())
    }
}

/// Only stock armour pieces and wings have a layer assignment. A pumpkin still counts as headgear.
fn stock_layer(item: &str) -> Option<usize> {
    let ItemArmour::Wearable { slot, .. } = builtin_item_armour(item) else {
        return None;
    };
    Some(match slot {
        ItemArmourSlot::Head => 0,
        ItemArmourSlot::Chest => 1,
        ItemArmourSlot::Legs => 2,
        ItemArmourSlot::Feet => 3,
    })
}

/// Only named writes and random draws cross the independent program's symbol table.
fn run_script(
    owner: &Evaluator<'_>,
    variables: &mut MolangVariables,
    program: &assets::MolangProgram,
    layout: &VariableLayout,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    let mut scratch = layout.fresh(variables.random_state());
    scratch.restore_random(variables.random_state());
    scratch.copy_named_from(program.symbols(), owner.assets.molang_symbols(), variables);
    let capture = scratch.begin_effects();
    let evaluator = Evaluator {
        layout,
        program: Some(program),
        ..*owner
    };
    evaluator.run(0, &mut scratch, 0.0, budget)?;
    let mut effects = scratch.finish_effects(capture);
    effects.writes.retain_mut(|(place, _)| {
        let Place::Variable(slot) = place else {
            return false;
        };
        let name = &program.symbols()[layout.variable_base + *slot].identifier;
        let Some(target) = owner.layout.named_slot(owner.assets, name) else {
            return false;
        };
        *slot = target;
        true
    });
    effects.apply(variables)
}

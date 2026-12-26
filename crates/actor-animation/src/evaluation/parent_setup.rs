//! Worn definitions write to the posed owner before its render controllers run.
use super::*;
use assets::item::armour::{ItemArmour, ItemArmourSlot, builtin_item_armour};

#[derive(Debug)]
pub(crate) struct Setups {
    assets: Arc<RuntimeEntityAssets>,
    layout: Arc<VariableLayout>,
    items: HashMap<Box<str>, Variants>,
}

#[derive(Debug, Default)]
struct Variants {
    candidates: Vec<Candidate>,
    has_script: bool,
    samples_frame: bool,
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
        vanilla: Option<(&RuntimeEntityAssets, &VariableLayout)>,
    ) -> Option<Arc<Self>> {
        if assets.parent_setups().is_empty() {
            return None;
        }
        let catalogs = [(assets.as_ref(), layout.as_ref())]
            .into_iter()
            .chain(vanilla);
        let samples_frame = |symbols: &[assets::MolangSymbol], ops: &[MolangOp]| {
            let reads = presentation::expression_reads(ops, |index| {
                let Some(symbol) = symbols.get(index as usize) else {
                    return PresentationReads::default();
                };
                let name = &symbol.identifier;
                match symbol.kind {
                    MolangSymbolKind::Query => PresentationReads {
                        frame: assets::MolangQuery::from_name(name).is_some_and(|query| {
                            query.descriptor().sampling != assets::MolangQuerySampling::Tick
                        }),
                        ..Default::default()
                    },
                    MolangSymbolKind::Variable => catalogs
                        .clone()
                        .filter_map(|(assets, layout)| {
                            let slot = layout.slot(assets, name)?;
                            Some(layout.symbol_inputs((layout.variable_base + slot) as u32))
                        })
                        .fold(PresentationReads::default(), PresentationReads::union),
                    _ => PresentationReads::default(),
                }
            });
            reads.frame || reads.camera || reads.swing
        };
        let mut items = HashMap::<Box<str>, Variants>::new();
        for setup in assets.parent_setups() {
            let variants = items.entry(setup.item.clone()).or_default();
            if variants
                .candidates
                .last()
                .is_some_and(|last| last.condition.is_none())
            {
                continue;
            }
            if let Some(condition) = setup.condition {
                let expr = assets.molang_expressions()[condition as usize];
                let start = expr.first_op as usize;
                let ops = &assets.molang_ops()[start..start + usize::from(expr.op_count)];
                variants.samples_frame |= samples_frame(assets.molang_symbols(), ops);
            }
            let script = setup.script.as_ref().map(|program| {
                variants.has_script = true;
                variants.samples_frame |= samples_frame(program.symbols(), &program.ops);
                (
                    Arc::clone(program),
                    Box::new(VariableLayout::from_symbols(program.symbols())),
                )
            });
            variants.candidates.push(Candidate {
                condition: setup.condition,
                script,
            });
        }
        // A scriptless override matters only if it can suppress a script or a stock assignment.
        items.retain(|item, variants| variants.has_script || stock_layer(item).is_some());
        if items.is_empty() {
            return None;
        }
        Some(Arc::new(Self {
            assets: Arc::clone(assets),
            layout: Arc::clone(layout),
            items,
        }))
    }

    /// A matching scriptless variant still replaces the stock layer assignment.
    fn apply(
        &self,
        variants: &Variants,
        slot: usize,
        owner: &Evaluator<'_>,
        variables: &mut MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<bool, EvalError> {
        if !variants.has_script && variants.candidates[0].condition.is_none() {
            return Ok(true);
        }
        let context = worn_context(owner, slot);
        for candidate in &variants.candidates {
            if let Some(condition) = candidate.condition
                && !self.matches(condition, &context, owner, variables, budget)?
            {
                continue;
            }
            if let Some((program, layout)) = &candidate.script {
                run_script(owner, &context, variables, program, layout, budget)?;
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// Owner predicates run in the attachable's catalog and discard their writes.
    fn matches(
        &self,
        condition: u32,
        context: &ActorTickContext,
        owner: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<bool, EvalError> {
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
            context,
            owner.input,
        );
        let evaluator = Evaluator {
            assets: &self.assets,
            pack: true,
            layout: &self.layout,
            context,
            query_history: None,
            ..*owner
        };
        Ok(evaluator
            .run(condition as usize, &mut scratch, 0.0, budget)?
            .truthy())
    }
}

/// Worn conditions and scripts see the same equipment context.
fn worn_context(owner: &Evaluator<'_>, slot: usize) -> ActorTickContext {
    ActorTickContext {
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
    }
}

impl ActorRigState {
    /// Visibility shortcuts must account for writes even from a constant script.
    pub(crate) fn has_worn_setup(&self, context: &ActorTickContext) -> bool {
        self.any_worn(context, |variants| variants.has_script)
    }

    /// Retained samples already include static writes. Only live inputs need another pass.
    pub(crate) fn samples_worn_setup(&self, context: &ActorTickContext) -> bool {
        self.any_worn(context, |variants| variants.samples_frame)
    }

    /// Checks only the definitions of the currently equipped items.
    fn any_worn(&self, context: &ActorTickContext, matches: fn(&Variants) -> bool) -> bool {
        self.parent_setups.as_ref().is_some_and(|setups| {
            (0..context.armor.len()).any(|slot| {
                context
                    .worn_item(slot)
                    .and_then(|item| setups.items.get(item))
                    .is_some_and(matches)
            })
        })
    }

    /// Reserve the owner's remaining work so a failed equipment script cannot block its first draw.
    pub(crate) fn apply_tick_parent_setup(
        &self,
        owner: &Evaluator<'_>,
        variables: &mut MolangVariables,
        budget: &mut EvalBudget<'_>,
        start_ops: usize,
    ) {
        let held = if self.parent_setups.is_some() {
            let reserve = state::rig_cost(owner.assets, self.rig_binding, 1)
                .saturating_sub(budget.used - start_ops);
            let available = budget.actor_left.min(*budget.world_left);
            budget.actor_left - available.saturating_sub(reserve)
        } else {
            0
        };
        budget.actor_left -= held;
        let _ = self.apply_parent_setup(owner, variables, budget);
        budget.actor_left += held;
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
        let mut result = Ok(());
        for slot in 0..context.armor.len() {
            let Some(item) = context.worn_item(slot) else {
                continue;
            };
            if let Some(setups) = &self.parent_setups
                && let Some(variants) = setups.items.get(item)
            {
                match setups.apply(variants, slot, owner, variables, budget) {
                    Ok(false) => {}
                    Ok(true) => continue,
                    Err(error) => {
                        result = Err(error);
                        continue;
                    }
                }
            }
            // The startup carrier omits the stock scripts, each a single layer assignment.
            if let Some(layer) = stock_layer(item)
                && let Some(slot) = owner.layout.engine.armor_layers[layer]
            {
                variables.store(Place::Variable(slot), MolangValue::Number(0.0))?;
            }
        }
        result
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
    context: &ActorTickContext,
    variables: &mut MolangVariables,
    program: &assets::MolangProgram,
    layout: &VariableLayout,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    let mut scratch = layout.fresh(variables.random_state());
    scratch.restore_random(variables.random_state());
    scratch.copy_named_from(program.symbols(), owner.assets.molang_symbols(), variables);
    attachable::apply_context_variables(
        &layout.engine,
        &mut scratch,
        owner.actor,
        context,
        owner.input,
    );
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

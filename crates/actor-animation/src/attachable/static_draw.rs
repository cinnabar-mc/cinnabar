//! Reuses only frame-independent controller results with explicitly bounded inputs.
use super::*;
use assets::entity::EngineVariable as V;
use assets::{MolangFunction, MolangOp};
use protocol_ids::ActorFlag;

#[derive(Debug, Eq, PartialEq)]
enum Value {
    Number(u32),
    String(Arc<str>),
    Actor(u64),
}

impl Value {
    /// Retains value type and exact floating-point bits for inherited input comparisons.
    fn from_molang(value: &evaluation::MolangValue) -> Self {
        match value {
            evaluation::MolangValue::Number(value) => Self::Number(value.to_bits()),
            evaluation::MolangValue::String(value) => Self::String(Arc::clone(value)),
            evaluation::MolangValue::ActorReference(value) => Self::Actor(*value),
        }
    }
}

/// Posture queries whose answers `Inputs` captures; stock wings pick their pose by them.
const POSTURES: [assets::MolangQuery; 4] = [
    assets::MolangQuery::IsGliding,
    assets::MolangQuery::IsSneaking,
    assets::MolangQuery::IsSleeping,
    assets::MolangQuery::IsSwimming,
];

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Inputs {
    first_person: bool,
    off_hand: bool,
    paperdoll: bool,
    worn: bool,
    blocking: bool,
    target: bool,
    /// Answers to `POSTURES`, in order.
    postures: [bool; POSTURES.len()],
    hurt: bool,
    elapsed: Option<u32>,
    duration: u32,
    off_hand_duration: u32,
    frame: u32,
    attack_time: Option<u32>,
    /// The owner's native brandish, which raises the stock trident.
    brandishing: Value,
    enchanted: Option<Value>,
    trimmed: Option<Value>,
    /// Native tint that colour-mask layers inherit.
    color: [u32; 4],
}

impl Inputs {
    /// Captures every external value admitted by the static-expression proof.
    pub(super) fn new(
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        reads_attack_time: bool,
    ) -> Self {
        let inherited = rig.animation_variables;
        let published = |wanted: V| {
            input
                .owner_variables
                .iter()
                .rev()
                .find(|(name, _)| *name == wanted.name())
                .map(|(_, value)| Value::Number(value.to_bits()))
                .or_else(|| {
                    inherited
                        .value(wanted.name())
                        .map(|value| Value::from_molang(&value))
                })
        };
        Self {
            first_person: input.first_person,
            off_hand: input.off_hand,
            paperdoll: input.is_paperdoll,
            worn: input.worn,
            blocking: query::actor_flag(owner, ActorFlag::Blocking.wire_value()),
            target: query::has_target(owner),
            postures: POSTURES.map(|posture| match posture.descriptor().handler {
                assets::MolangQueryHandler::Flag(bit) => query::actor_flag(owner, bit),
                // Sleeping is the one posture the evaluator answers without a flag.
                _ => owner.is_sleeping(),
            }),
            hurt: owner.shows_damage(),
            elapsed: input.use_elapsed_ticks,
            duration: input.max_use_ticks,
            off_hand_duration: inherited
                .owner_context()
                .map_or(0, |context| context.off_hand_max_use_ticks),
            frame: input.animation_frame,
            attack_time: reads_attack_time.then(|| selection::attack_time(rig, input).to_bits()),
            brandishing: published(V::IsBrandishingSpear).unwrap_or_else(|| {
                // An owner that publishes none leaves the item to evaluate the native pose.
                let main_hand = input.owner_main_hand.is_some() || !(input.worn || input.off_hand);
                let brandishing = main_hand
                    && inherited.owner_context().is_some_and(|context| {
                        let input = ActorTickInput {
                            item_use_ticks: input.use_elapsed_ticks.unwrap_or(0),
                            ..Default::default()
                        };
                        brandish::brandish_held(owner, context, &input).0
                    });
                Value::Number(f32::from(brandishing).to_bits())
            }),
            enchanted: published(V::IsEnchanted),
            trimmed: published(V::HasTrim),
            color: query::tint::default_render_color(owner, rig.completed_tick).map(f32::to_bits),
        }
    }

    /// Compares the same dependencies the retained draw proved.
    pub(super) fn matches(
        &self,
        owner: &dyn AnimatedActor,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
    ) -> bool {
        *self == Self::new(owner, rig, input, self.attack_time.is_some())
    }
}

#[derive(Debug)]
pub(super) struct StaticDraw {
    pub(super) input: Inputs,
    pub(super) owner_names: OwnerBoneNames,
    /// Models of the owner's controller layers, whose bones roots may also follow.
    pub(super) owner_layers: Vec<u32>,
}

/// The models the owner's controller layers draw beside its body, in controller order.
pub(super) fn owner_layer_models<'a>(
    owner: &'a crate::ActorRigSnapshot<'_>,
) -> impl Iterator<Item = u32> + 'a {
    owner
        .render
        .iter()
        .filter(|layer| layer.texture_slot == 0)
        .filter_map(|layer| layer.geometry)
}

/// The bytecode of one compiled expression.
pub(super) fn expression_ops(
    assets: &RuntimeEntityAssets,
    expression: usize,
) -> Option<&[MolangOp]> {
    let expression = assets.molang_expressions().get(expression)?;
    let first = expression.first_op as usize;
    assets
        .molang_ops()
        .get(first..first + expression.op_count as usize)
}

/// Pre-animation dependencies shared by every draw of this binding.
#[derive(Debug, Default)]
pub(super) struct Preparation {
    writes: Box<[u32]>,
    reads_attack_time: bool,
}

/// Geometry conditions see the previous draw's variables, before inheritance or preparation.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Proof<'a> {
    writes: &'a [u32],
    prepared: bool,
    pub(super) reads_attack_time: bool,
}

impl<'a> Proof<'a> {
    /// Starts with the script's reads and adds those of each evaluated expression.
    pub(super) fn selecting(plan: &'a Preparation) -> Self {
        Self {
            writes: &plan.writes,
            prepared: false,
            reads_attack_time: plan.reads_attack_time,
        }
    }

    /// Enables the rig's proven writes only after its pre-animation script ran.
    pub(crate) fn prepared(self) -> Self {
        Self {
            prepared: true,
            ..self
        }
    }

    /// Checks every path, including reads hidden by the current branch.
    pub(crate) fn accepts(&mut self, assets: &RuntimeEntityAssets, ops: &[MolangOp]) -> bool {
        ops.iter().all(|&op| match op {
            MolangOp::LoadVariable(index) => {
                self.prepared
                    && (captured_read(assets, index, &mut self.reads_attack_time)
                        || self.writes.binary_search(&index).is_ok())
            }
            MolangOp::StoreVariable(_) => false,
            _ => deterministic(assets, op),
        })
    }
}

/// Only pre-animation runs after the owner copies its variables on every draw. Initialization
/// alone cannot protect an item variable from an inherited value on the next draw.
pub(super) fn prepared_variables(
    assets: &RuntimeEntityAssets,
    binding: usize,
) -> Option<Preparation> {
    let Some(script) = assets.rig_bindings()[binding].pre_animation else {
        return Some(Preparation::default());
    };
    let ops = expression_ops(assets, script as usize)?;
    if !writes_are_unconditional(ops) {
        return None;
    }
    let mut written = std::collections::BTreeSet::new();
    let mut reads_attack_time = false;
    let mut stable = true;
    for &op in ops {
        match op {
            MolangOp::LoadVariable(index)
                if !captured_read(assets, index, &mut reads_attack_time)
                    && !written.contains(&index) =>
            {
                return None;
            }
            MolangOp::StoreVariable(index) => {
                let name = &assets.molang_symbols().get(index as usize)?.identifier;
                if !name.starts_with("variable.") || captured(name) {
                    return None;
                }
                if stable {
                    written.insert(index);
                } else {
                    written.remove(&index);
                }
            }
            // A varying query may feed any subsequent store through the stack.
            MolangOp::LoadQuery(_) | MolangOp::CallQuery(_) => stable &= deterministic(assets, op),
            _ if !deterministic(assets, op) => return None,
            _ => {}
        }
    }
    Some(Preparation {
        writes: written.into_iter().collect(),
        reads_attack_time,
    })
}

/// Only a load in this draw makes the owner's swing part of its cache key.
fn captured_read(assets: &RuntimeEntityAssets, index: u32, reads_attack_time: &mut bool) -> bool {
    let Some(symbol) = assets.molang_symbols().get(index as usize) else {
        return false;
    };
    let name = symbol.identifier.as_ref();
    *reads_attack_time |= name == V::AttackTime.name();
    captured(name)
}

/// Context and owner values compared by `Inputs` or fixed by the attachable key.
fn captured(name: &str) -> bool {
    matches!(
        name,
        "context.is_first_person"
            | "context.item_slot"
            | "context.is_paperdoll"
            | "context.owning_entity"
    ) || [
        V::AttackTime,
        V::IsBrandishingSpear,
        V::IsEnchanted,
        V::HasTrim,
    ]
    .iter()
    .any(|variable| variable.name() == name)
}

/// Whether a non-variable op depends only on its operands and captured inputs.
fn deterministic(assets: &RuntimeEntityAssets, op: MolangOp) -> bool {
    match op {
        MolangOp::LoadQuery(index)
        | MolangOp::CallQuery(assets::MolangCall { symbol: index, .. }) => {
            assets
                .molang_symbols()
                .get(index as usize)
                .and_then(|symbol| assets::MolangQuery::from_name(&symbol.identifier))
                .is_some_and(|query| match query {
                    assets::MolangQuery::Blocking
                    | assets::MolangQuery::HasTarget
                    | assets::MolangQuery::IsUsingItem
                    | assets::MolangQuery::MainHandItemUseDuration
                    | assets::MolangQuery::ItemRemainingUseDuration
                    | assets::MolangQuery::MainHandItemMaxDuration
                    | assets::MolangQuery::GetAnimationFrame => true,
                    query if POSTURES.contains(&query) => true,
                    // Stock armour offsets read it; it is constant only while unimplemented.
                    assets::MolangQuery::GetRootLocatorOffset => matches!(
                        query.descriptor().handler,
                        assets::MolangQueryHandler::Unimplemented
                    ),
                    _ => false,
                })
        }
        MolangOp::Call(
            MolangFunction::Random
            | MolangFunction::RandomInteger
            | MolangFunction::DieRoll
            | MolangFunction::DieRollInteger,
        )
        | MolangOp::Coalesce(_)
        | MolangOp::ForEachStart(_)
        | MolangOp::ForEachNext(_)
        | MolangOp::LoopStart(_)
        | MolangOp::LoopNext(_)
        | MolangOp::LoopBreak(_) => false,
        _ => true,
    }
}

/// A later dependent pose must refresh every preparation write before reading it.
/// Forward branches may select assignment values but may not skip the assignments.
fn writes_are_unconditional(ops: &[MolangOp]) -> bool {
    ops.iter().enumerate().all(|(index, op)| {
        let skipped = match *op {
            MolangOp::Jump(target)
            | MolangOp::JumpIfFalse(target)
            | MolangOp::JumpIfTrue(target)
            | MolangOp::Arrow(target) => {
                let target = target as usize;
                if target <= index || target > ops.len() {
                    return false;
                }
                &ops[index + 1..target]
            }
            MolangOp::Return => &ops[index + 1..],
            _ => return true,
        };
        !skipped
            .iter()
            .any(|op| matches!(op, MolangOp::StoreVariable(_)))
    })
}

/// Whether pausing these clocks is unobservable: each belongs to a direct clip that holds one
/// value for all time, so neither a pose nor a controller can read how far it ran.
pub(super) fn clocks_are_timeless(
    assets: &RuntimeEntityAssets,
    clocks: &crate::clock::ClipClocks,
) -> bool {
    clocks.keys().all(|&(clip, _, basis)| {
        basis == crate::clock::Basis::Direct
            && assets.animation_clips().get(clip).is_some_and(|clip| {
                let first = clip.first_channel as usize;
                clip.loop_mode != EntityAnimationLoop::Once
                    && clip.anim_time_update.is_none()
                    && assets
                        .animation_channels()
                        .get(first..first + clip.channel_count as usize)
                        .is_some_and(|channels| {
                            channels.iter().all(|channel| channel.keyframe_count == 1)
                        })
            })
    })
}

/// Static caching never pauses running clips, blends, or state-changing controller scripts.
pub(super) fn eligible(
    assets: &RuntimeEntityAssets,
    state: &ActorRigState,
    previous: &[ControllerState],
) -> bool {
    clocks_are_timeless(assets, &state.clips.clocks)
        && state.server_animations.is_empty()
        && state.controllers.len() == previous.len()
        && state
            .controllers
            .iter()
            .zip(previous)
            .all(|(current, previous)| {
                current.controller == previous.controller
                    && current.state == previous.state
                    && current.entered_tick == previous.entered_tick
                    && current.blend_from.is_none()
            })
}

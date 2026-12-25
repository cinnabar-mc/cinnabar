//! Liquid transition facts derived from the pinned block registry.

use std::sync::OnceLock;

use crate::{
    NetworkIdMode,
    facts::{BlockProperty, StateValue, pack::PackBlock},
    registry::BlockTraits,
};

/// Admitted primary-block properties for secondary water and neighbouring liquids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockLiquidFacts {
    pub air: bool,
    pub water: bool,
    pub water_source: bool,
    pub can_contain_liquid_source: bool,
    /// Whether the cell is excluded from liquid height and downhill-flow samples.
    /// `None` leaves families without an admitted classification unresolved.
    pub full_cell_barrier: Option<bool>,
}

/// Looks up built-in facts in the session's internal ID space; custom states stay unresolved.
pub fn pinned_facts(mode: NetworkIdMode, runtime_id: u32) -> Option<BlockLiquidFacts> {
    static FACTS: OnceLock<Box<[Option<BlockLiquidFacts>]>> = OnceLock::new();
    let facts = FACTS.get_or_init(|| {
        crate::registry::pinned_block_identities()
            .iter()
            .map(|record| {
                (record.name != crate::facts::block::RESERVED_BLOCK_NAME).then(|| {
                    let water = record.traits.contains(BlockTraits::WATER);
                    BlockLiquidFacts {
                        air: record.traits.contains(BlockTraits::AIR),
                        water,
                        water_source: water
                            && super::decode(record.canonical_state)
                                .expect("validated pinned block state")
                                .contains(&(BlockProperty::LiquidDepth, StateValue::Int(0))),
                        can_contain_liquid_source: record
                            .traits
                            .contains(BlockTraits::CAN_CONTAIN_LIQUID_SOURCE),
                        full_cell_barrier: (record.name == PackBlock::Beacon.identifier())
                            .then_some(true),
                    }
                })
            })
            .collect()
    });
    let id = match mode {
        NetworkIdMode::Sequential => runtime_id,
        NetworkIdMode::Hashed => crate::pinned_block_sequential_id(runtime_id)?,
    };
    facts.get(id as usize).copied().flatten()
}

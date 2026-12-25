//! Immutable block-state facts used by station UI and ambient presentation.

use std::{collections::BTreeMap, sync::OnceLock};

use crate::facts::candle::CandleFlames;
use crate::facts::{BlockProperty, BlockRenderKind, VanillaBlock, block_render_fact};
use crate::{NetworkIdMode, RegistryRecord, registry::RegistryIdentity};

/// Portal orientation, including a state whose axis is absent or unrecognized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PortalAxis {
    #[default]
    Unknown,
    X,
    Z,
}

/// The blocks a beacon pyramid may be built from.
pub const BEACON_BASE_BLOCKS: [&str; 5] = [
    VanillaBlock::EmeraldBlock.identifier(),
    VanillaBlock::GoldBlock.identifier(),
    VanillaBlock::DiamondBlock.identifier(),
    VanillaBlock::IronBlock.identifier(),
    VanillaBlock::NetheriteBlock.identifier(),
];

/// Presentation facts decoded from one canonical block state at admission.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlockPresentationState {
    pub crafter_triggered: Option<bool>,
    pub portal_axis: Option<PortalAxis>,
    /// The block counts toward a beacon pyramid.
    pub beacon_base: bool,
    /// The flames this state shows when it is a candle block.
    pub candle_flames: CandleFlames,
}

/// Whether `identifier` has any presentation facts to admit.
fn admitted(identifier: &str) -> bool {
    identifier == crate::facts::VanillaBlock::Crafter.identifier()
        || identifier == crate::NETHER_PORTAL_IDENTIFIER
        || BEACON_BASE_BLOCKS.contains(&identifier)
        || candle_kind(identifier).is_some()
}

/// The candle render kind of `identifier`, covering dyed candles and candle cakes.
fn candle_kind(identifier: &str) -> Option<BlockRenderKind> {
    let kind = block_render_fact(identifier).kind;
    matches!(kind, BlockRenderKind::Candle | BlockRenderKind::CandleCake).then_some(kind)
}

impl BlockPresentationState {
    /// Decodes supported facts while keeping missing or malformed values unknown.
    pub fn decode(identifier: &str, canonical: &str) -> Self {
        if BEACON_BASE_BLOCKS.contains(&identifier) {
            return Self {
                beacon_base: true,
                ..Self::default()
            };
        }
        if !admitted(identifier) {
            return Self::default();
        }
        let states = serde_json::from_str::<serde_json::Value>(canonical).ok();
        let value = |name: &str| {
            let raw = states.as_ref()?.get(name)?;
            Some(raw.get("value").unwrap_or(raw))
        };
        if let Some(kind) = candle_kind(identifier) {
            let lit = value(BlockProperty::Lit.name()).and_then(|value| value.as_u64()) == Some(1);
            let candle_flames = match kind {
                BlockRenderKind::CandleCake if lit => CandleFlames::Cake,
                BlockRenderKind::Candle if lit => value(BlockProperty::Candles.name())
                    .and_then(|value| value.as_u64())
                    .filter(|count| *count <= 3)
                    .map_or(CandleFlames::None, |count| {
                        CandleFlames::Candles(count as u8)
                    }),
                _ => CandleFlames::None,
            };
            return Self {
                candle_flames,
                ..Self::default()
            };
        }
        if identifier == crate::facts::VanillaBlock::Crafter.identifier() {
            Self {
                crafter_triggered: value("triggered_bit").and_then(|value| {
                    value
                        .as_bool()
                        .or_else(|| value.as_u64().map(|bit| bit != 0))
                }),
                portal_axis: None,
                beacon_base: false,
                candle_flames: CandleFlames::None,
            }
        } else {
            Self {
                crafter_triggered: None,
                portal_axis: Some(
                    match value("portal_axis").and_then(|value| value.as_str()) {
                        Some("x") => PortalAxis::X,
                        Some("z") => PortalAxis::Z,
                        _ => PortalAxis::Unknown,
                    },
                ),
                beacon_base: false,
                candle_flames: CandleFlames::None,
            }
        }
    }
}

/// Typed facts for one immutable registry generation and its two ID spaces.
#[derive(Debug, Default)]
pub struct BlockPresentationStates {
    sequential: BTreeMap<u32, BlockPresentationState>,
    hashed: BTreeMap<u32, BlockPresentationState>,
}

impl BlockPresentationStates {
    /// Builds a fresh generation without retaining source JSON or unrelated blocks.
    pub fn from_records(records: &[RegistryRecord]) -> Self {
        Self::index(records.iter().map(Into::into))
    }

    /// Decodes state text only for the admitted identities.
    fn index<'a>(records: impl Iterator<Item = RegistryIdentity<'a>>) -> Self {
        let mut result = Self::default();
        for record in records {
            if !admitted(record.name) {
                continue;
            }
            let state = BlockPresentationState::decode(record.name, record.canonical_state);
            result.sequential.insert(record.sequential_id, state);
            result.hashed.insert(record.network_hash, state);
        }
        result
    }

    /// Looks up admitted facts without parsing or allocating on the frame or tick path.
    pub fn get(&self, mode: NetworkIdMode, runtime: u32) -> BlockPresentationState {
        let records = match mode {
            NetworkIdMode::Sequential => &self.sequential,
            NetworkIdMode::Hashed => &self.hashed,
        };
        records.get(&runtime).copied().unwrap_or_default()
    }
}

/// Returns the typed facts for the build's immutable pinned registry generation.
pub fn pinned_block_presentation_states() -> &'static BlockPresentationStates {
    static STATES: OnceLock<BlockPresentationStates> = OnceLock::new();
    STATES.get_or_init(|| {
        BlockPresentationStates::index(crate::registry::pinned_block_identities().iter().copied())
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

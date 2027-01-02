//! Server-owned offers that initiate a villager's trading window.

use std::sync::Arc;

use bedrock_protocol_1_26_70::packets::UpdateTrade;

use super::ContainerIdentity;

use super::nbt::{Compound, Value};

/// A saved block-state descriptor carried by one trade item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeBlock {
    pub name: Arc<str>,
    /// Saved states in the pinned registry's canonical JSON form, when representable.
    pub canonical_state: Option<Arc<str>>,
    /// Hashed network ID of the descriptor's `{name, states}` NBT, when well-formed.
    pub network_hash: Option<u32>,
}

/// A named item in a trade, before the session registry resolves its numeric identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeItem {
    pub identifier: Arc<str>,
    pub metadata: u32,
    pub count: u16,
    /// Saved block-state descriptor, resolved against the session's block network IDs.
    pub block: Option<TradeBlock>,
    /// Saved tags and restrictions in item user-data format, before runtime-only fields.
    pub extra_data: Arc<[u8]>,
}

impl TradeItem {
    /// Adds a shield's runtime blocking tick after its saved tags and restrictions.
    pub fn extra_data_with_blocking_tick(&self, tick: i64) -> Arc<[u8]> {
        let mut data = self.extra_data.to_vec();
        data.extend_from_slice(&tick.to_le_bytes());
        data.into()
    }
}

/// One server recipe, in the order it appears in the trader's offer list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeOffer {
    pub network_id: u32,
    pub inputs: [Option<TradeItem>; 2],
    pub output: TradeItem,
    pub tier: i32,
    pub uses: i32,
    pub max_uses: i32,
}

/// Opens or refreshes a trader's window independently of ContainerOpen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TradeEvent {
    pub container: ContainerIdentity,
    pub actor_unique_id: i64,
    pub title: Arc<str>,
    pub modern: bool,
    pub tier: i32,
    pub offers: Arc<[TradeOffer]>,
}

/// Retains usable offers and skips unfamiliar entries without dropping the screen.
pub(crate) fn normalize_trade(packet: &UpdateTrade) -> Option<TradeEvent> {
    if packet.type_.0 != protocol_ids::WindowType::Trade.wire_value() as u8 {
        return None;
    }
    let root = Compound::root(&packet.data.0)?;
    let offers = root
        .field("Recipes")
        .and_then(|value| value.compounds())
        .unwrap_or_default();
    Some(TradeEvent {
        container: ContainerIdentity::window(super::raw_window_id(packet.container_id.0).ok()?),
        actor_unique_id: packet.entity_unique_id.0,
        title: Arc::from(packet.display_name.to_str().ok()?),
        modern: packet.use_new_trade_screen,
        tier: packet.trader_tier.0,
        offers: offers.iter().filter_map(offer).collect(),
    })
}

/// Reads one complete offer; missing required items leave just that offer unavailable.
fn offer(value: &Compound<'_>) -> Option<TradeOffer> {
    let first = item(value, "buyA")??;
    Some(TradeOffer {
        network_id: value
            .field("netId")
            .and_then(|value| value.int32())
            .unwrap_or_default() as u32,
        inputs: [Some(first), item(value, "buyB")?],
        output: item(value, "sell")??,
        tier: value.number("tier", 0.0) as i32,
        uses: value.number("uses", 0.0) as i32,
        max_uses: value.number("maxUses", i32::MAX as f64) as i32,
    })
}

/// Preserves saved item data; outer None is malformed, inner None is absent or empty.
fn item(offer: &Compound<'_>, name: &str) -> Option<Option<TradeItem>> {
    let Some(value) = offer.field(name) else {
        return Some(None);
    };
    let value = value.compound()?;
    if value.is_empty() {
        return Some(None);
    }
    let count = value.field("Count")?.count()?;
    if count == 0 {
        return Some(None);
    }
    Some(Some(TradeItem {
        identifier: Arc::from(value.field("Name")?.string()?),
        metadata: u32::from(value.number("Damage", 0.0) as i16 as u16),
        count,
        block: match value.field("Block") {
            Some(block) => Some(trade_block(block)?),
            None => None,
        },
        extra_data: value.item_data()?.into(),
    }))
}

/// Reads a saved block-state compound, retaining only identity facts the state resolver uses.
fn trade_block(value: Value<'_>) -> Option<TradeBlock> {
    let compound = value.compound()?;
    let name: Arc<str> = Arc::from(compound.field("name")?.string()?);
    let Some(states) = compound.field("states") else {
        let network_hash = crate::world::block_state_nbt_hash(&name, std::iter::empty());
        return Some(TradeBlock {
            name,
            canonical_state: Some(Arc::from("{}")),
            network_hash: Some(network_hash),
        });
    };
    let Some(states) = states.compound() else {
        return Some(TradeBlock {
            name,
            canonical_state: None,
            network_hash: None,
        });
    };
    let Some(fields) = states.sorted_fields() else {
        return Some(TradeBlock {
            name,
            canonical_state: None,
            network_hash: None,
        });
    };
    let mut hashed = Vec::with_capacity(fields.len());
    let mut canonical = std::collections::BTreeMap::new();
    let mut hashable = true;
    let mut canonical_ok = true;
    for (key, value) in fields {
        if let Some((tag, payload)) = value.canonical_scalar() {
            hashed.push((key, tag, payload));
        } else {
            hashable = false;
        }
        let scalar = match value.tag() {
            1 => value
                .unsigned_byte()
                .map(|byte| serde_json::json!({"type": "byte", "value": byte})),
            3 => value
                .int32()
                .map(|number| serde_json::json!({"type": "int", "value": number})),
            8 => value
                .string()
                .map(|text| serde_json::json!({"type": "string", "value": text})),
            _ => None,
        };
        match scalar {
            Some(scalar) => {
                canonical.insert(key.to_owned(), scalar);
            }
            None => canonical_ok = false,
        }
    }
    Some(TradeBlock {
        name: Arc::clone(&name),
        canonical_state: canonical_ok
            .then(|| serde_json::to_string(&canonical).ok())
            .flatten()
            .map(Arc::from),
        network_hash: hashable.then(|| crate::world::block_state_nbt_hash(&name, hashed)),
    })
}

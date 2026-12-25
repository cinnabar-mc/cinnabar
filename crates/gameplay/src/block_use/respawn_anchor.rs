//! Respawn-anchor block use before the held block item's placement fallback.

use assets::{facts::BlockFact, registry::BlockTraits};

/// Glowstone always uses the anchor: below full charge it charges; at full charge
/// it activates. A charged anchor also accepts other items or an empty hand.
/// Charging works in every dimension; charged
/// activation sets the Nether spawn or explodes elsewhere.
/// Those effects, including consuming glowstone, run only on the server, so this
/// successful interaction predicts no block or inventory change.
/// The Nether's non-glowstone retry at an already-selected spawn needs spawn
/// authority that the client does not yet retain; the server resolves it.
pub(super) fn uses_block(held: BlockFact, clicked_state: Option<&str>) -> bool {
    if held.traits.contains(BlockTraits::GLOWSTONE) {
        return true;
    }
    let Some(state) =
        clicked_state.and_then(|state| serde_json::from_str::<serde_json::Value>(state).ok())
    else {
        return false;
    };
    let charge = &state[assets::facts::BlockProperty::RespawnAnchorCharge.name()];
    charge
        .as_i64()
        .or_else(|| charge["value"].as_i64())
        .is_some_and(|charge| charge > 0)
}

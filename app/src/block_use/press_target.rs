//! Lets presses resolved before block use see whether the aimed block takes them.
use super::*;
use bevy::prelude::Res;
use gameplay::block_use::PickResult;

/// The retained frame pick and the world it was taken in, for input read before block use.
#[derive(SystemParam)]
pub(crate) struct UsePressTarget<'w> {
    food_hold: TouchFoodHold<'w>,
    runtime: Option<Res<'w, BlockUseRuntime>>,
    client_world: Option<Res<'w, ClientWorld>>,
    collisions: Option<Res<'w, PhysicsCollisionRegistries>>,
}

impl UsePressTarget<'_> {
    /// A second finger can change the hotbar after touch sampling. The eating
    /// hold still reserves the press, but must never use the replacement item.
    pub(crate) fn allows_item_use(&self, player: &client_state::PlayerRuntime) -> bool {
        self.food_hold.captured().is_none_or(|food| {
            player.selected_hotbar_slot() == Some(food.slot)
                && player
                    .selected_backing_stack()
                    .is_some_and(|stack| stack.network_id == food.item)
        })
    }

    /// Whether a use press or held repeat now goes to the aimed block's own use instead of the
    /// held item's, so block use sends it and the item's use, such as opening a book or eating,
    /// does not run. An indirect ledge hit counts like any block hit, as in vanilla's block
    /// branch. Missing picks, misses, actors and unloaded cells leave the use to the item.
    pub(crate) fn block_takes_press(&self, movement: &MovementTicker) -> bool {
        if self.food_hold.captured().is_some() {
            return false;
        }
        let (Some(runtime), Some(client_world), Some(collisions)) = (
            self.runtime.as_deref(),
            self.client_world.as_deref(),
            self.collisions.as_deref(),
        ) else {
            return false;
        };
        let (Some(stream), Some(state)) =
            (client_world.stream.as_ref(), movement.build_action_state())
        else {
            return false;
        };
        let Some(PickResult::Block(block)) =
            runtime.pick(movement).and_then(|pick| pick.hits.ordinary)
        else {
            return false;
        };
        let mode = stream.network_id_mode();
        let world = PaletteWorld::new(
            stream.collision_store(),
            collisions.registry(mode),
            stream.current_dimension(),
            Default::default(),
        );
        world
            .primary_runtime_id(block.position)
            .is_ok_and(|runtime_id| {
                gameplay::block_use::block_takes_use_press(
                    collisions.block_facts(mode, runtime_id),
                    state.sneaking,
                )
            })
    }
}

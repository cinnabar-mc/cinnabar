//! Calls a callback's export on a fresh instance of the guest.

use anyhow::Result;
use wasmtime::Store;
use wasmtime::component::Resource;

use super::{CallbackRes, Export};
use crate::host::HostState;
use crate::host::cinnabar::experience_server::types::GuestError;
use crate::load::Loaded;
use crate::protocol::Op;
use crate::value;

/// Instantiates the guest in `store`, lends it `res` for one export call, and returns the
/// export's result with the ops `res` staged. An error is a trap, or a failure to start.
pub(super) fn invoke(
    store: &mut Store<HostState>,
    loaded: &Loaded,
    res: CallbackRes,
    export: &Export<'_>,
) -> Result<(Result<(), GuestError>, Vec<Op>)> {
    let owned = store.data_mut().table.push(res)?;
    // The guest only borrows the callback, for this call; the host keeps `owned`.
    let ctx = Resource::new_borrow(owned.rep());
    let server = loaded.pre.instantiate(&mut *store)?;
    let result = match export {
        Export::Entity { handle, event } => server.call_on_entity(&mut *store, ctx, *handle, event),
        Export::Tick(step) => server.call_on_tick(&mut *store, ctx, *step),
        Export::Timer { handle, step } => server.call_on_timer(&mut *store, ctx, handle, *step),
        Export::Player { player, event } => server.call_on_player(&mut *store, ctx, player, event),
        Export::Place(change) => server.call_on_place(&mut *store, ctx, change),
        Export::Break(change) => server.call_on_break(&mut *store, ctx, change),
        Export::Interact {
            player,
            pos,
            face,
            hit,
            target,
        } => server.call_on_interact(&mut *store, ctx, player, *pos, *face, *hit, *target),
        Export::Neighbor { pos, neighbor } => {
            server.call_on_neighbor_changed(&mut *store, ctx, *pos, *neighbor)
        }
        Export::ClientMessage {
            player,
            channel,
            schema,
            payload,
        } => {
            let nodes = value::encode(payload);
            server.call_client_message(&mut *store, ctx, player, channel, *schema, &nodes)
        }
        Export::Epoch { player } => server.call_epoch(&mut *store, ctx, player),
        Export::ScheduledUpdate { pos } => server.call_on_scheduled_update(&mut *store, ctx, *pos),
    }?;
    let res = store.data_mut().table.delete(owned)?;
    Ok((result, res.ops))
}

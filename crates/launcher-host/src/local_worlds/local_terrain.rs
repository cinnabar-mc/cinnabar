//! Lets mods the player allows read blocks from the open native dedicated-server world.
//!
//! A script pack in the world, the [`companion`], samples the blocks. It takes queries from the
//! server's console and answers through its log, which the [`Bridge`] speaks. Only the script API
//! is used: no cheats, experiments or files shared between worlds change.

mod bridge;
mod companion;
mod queries;

use std::{
    path::Path,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use mod_api::local_terrain::Source;

pub(super) use bridge::Bridge;

use super::{lock, world::WorldError};

/// Access to the open world's blocks. Clones share it, and withdrawing it also ends the sources
/// already handed out.
#[derive(Clone, Default)]
pub struct LocalTerrain(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// Shared with every bridge, so a withdrawal reaches the sources already handed out.
    allowed: Arc<AtomicBool>,
    /// Openings so far, which keep the stamps of different ones apart.
    sessions: AtomicU64,
    /// The world opened last and its bridge, which its running server owns.
    open: Mutex<Option<(String, Weak<Bridge>)>>,
}

impl LocalTerrain {
    /// Allows or withdraws access. A server that starts without it runs no companion, so its
    /// world must reopen to answer.
    pub fn set_allowed(&self, allowed: bool) {
        self.0.allowed.store(allowed, Ordering::Release);
    }

    fn allowed(&self) -> bool {
        self.0.allowed.load(Ordering::Acquire)
    }

    /// The blocks of world `id` while access is allowed and its server can answer.
    pub fn source(&self, id: &str) -> Option<Arc<dyn Source>> {
        if !self.allowed() {
            return None;
        }
        let bridge = match lock(&self.0.open).as_ref() {
            Some((open, bridge)) if open == id => bridge.upgrade()?,
            _ => return None,
        };
        Some(bridge)
    }

    /// Readies world `id`, whose server folder is `level`, for its next server. With access, the
    /// world gets the companion and the server must be given the returned bridge; without it, a
    /// companion from an earlier opening is removed.
    pub(super) fn prepare(
        &self,
        id: &str,
        level: &Path,
    ) -> Result<Option<Arc<Bridge>>, WorldError> {
        if !self.allowed() {
            companion::remove(level)?;
            return Ok(None);
        }
        let session = self.0.sessions.fetch_add(1, Ordering::Relaxed) + 1;
        let bridge = Arc::new(Bridge::new(session, Arc::clone(&self.0.allowed))?);
        companion::install(level, bridge.nonce())?;
        *lock(&self.0.open) = Some((id.to_owned(), Arc::downgrade(&bridge)));
        Ok(Some(bridge))
    }
}

#[cfg(test)]
mod tests;

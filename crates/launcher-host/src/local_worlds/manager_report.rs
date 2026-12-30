//! What the menu and the core learn about the open world.

use bridge::{Backend, LocalTarget, LocalWorld, LocalWorldInfo, Transport, WorldState};
use launcher::local_worlds::world::{BdsStatus, World, WorldStatus};

use super::Manager;
use crate::local_worlds::{lock, process::Instance};

impl Manager {
    /// The open world's lifecycle and the dedicated server's setup.
    pub fn status(&self) -> WorldStatus {
        let mut status = {
            let life = lock(&self.inner.life);
            WorldStatus {
                state: life.state,
                world_id: life.world.as_ref().map(|world| world.id.clone()),
                backend: life.world.as_ref().map(|world| world.backend),
                paused: false,
                pause_supported: false,
                error: life.failure.clone(),
                setup: None,
                backend_unavailable_reason: None,
                max_players: life
                    .instance
                    .as_ref()
                    .and_then(|instance| instance.max_players()),
            }
        };
        if status.backend == Some(Backend::Unastar) {
            status.setup = self
                .inner
                .unastar
                .as_ref()
                .and_then(|runner| runner.setup_progress());
        } else {
            let BdsStatus { setup, unavailable } = self.bds_status();
            status.setup = setup;
            status.backend_unavailable_reason = unavailable;
        }
        status
    }

    /// Returns the dedicated server's setup and availability even while another server is open.
    pub fn bds_status(&self) -> BdsStatus {
        let Some(provisioner) = &self.inner.setup else {
            return BdsStatus::default();
        };
        let (setup, unavailable) = provisioner.status();
        BdsStatus {
            setup: Some(setup),
            unavailable,
        }
    }

    /// Takes the running Rust BDS world's upgrade notice, for its joined host.
    pub fn take_update_notice(&self) -> Option<String> {
        let life = lock(&self.inner.life);
        let unastar = life.state == WorldState::Running
            && life
                .world
                .as_ref()
                .is_some_and(|world| world.backend == Backend::Unastar);
        let runner = self.inner.unastar.as_ref().filter(|_| unastar)?;
        runner.take_update_notice()
    }

    /// The open world as the core routes and hosts it.
    pub(crate) fn core_report(&self) -> LocalWorld {
        let life = lock(&self.inner.life);
        let target = match (&life.instance, &life.world) {
            (Some(instance), Some(world)) if life.state == WorldState::Running => {
                Some(target_for(world, instance.as_ref()))
            }
            _ => None,
        };
        LocalWorld {
            state: life.state,
            world: life.world.as_ref().map(|world| LocalWorldInfo {
                id: world.id.clone(),
                name: world.name.clone(),
                game_mode: world.game_mode,
                backend: world.backend,
                multiplayer_disabled: world.backend != Backend::Bds
                    || !world
                        .options
                        .enabled(launcher::local_worlds::options::WorldOption::Multiplayer),
            }),
            target,
            error: life.failure.clone(),
        }
    }
}

/// The core dials NetherNet directly unless the server advertises over LAN.
pub(super) fn target_for(world: &World, instance: &dyn Instance) -> LocalTarget {
    let address = instance.address().to_owned();
    match instance.lan_address() {
        Some(lan) if !lan.is_empty() => LocalTarget {
            address,
            transport: Transport::NetherNetLan,
            lan_address: Some(lan.to_owned()),
            level_name: Some(world.id.clone()),
        },
        _ => LocalTarget {
            address,
            transport: Transport::NetherNet,
            lan_address: None,
            level_name: None,
        },
    }
}

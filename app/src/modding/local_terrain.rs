//! Connects the open local world's blocks to the mods granted them.

use super::ModRuntime;
use crate::session::SessionController;
use bevy::prelude::*;
use client_extensions::modding::multi::ModHosts;
use client_shell::local_worlds::LocalWorlds;

pub(super) fn configure(app: &mut App) {
    app.add_systems(Update, authorize.after(super::drive_mod));
}

/// Allows access exactly while a running mod holds the grant, menus included, since a world gets
/// its companion as it opens. This follows the frame's callbacks, so a mod that fails in one
/// loses access in the same frame.
fn authorize(runtime: Option<Res<ModRuntime>>, worlds: Option<Res<LocalWorlds>>) {
    if let Some(terrain) = worlds.as_deref().and_then(LocalWorlds::local_terrain) {
        terrain.set_allowed(runtime.as_deref().is_some_and(granted));
    }
}

/// Whether a running mod may read local worlds.
fn granted(runtime: &ModRuntime) -> bool {
    !runtime.suspended
        && (0..runtime.hosts.host_count()).any(|index| {
            let host = runtime.hosts.host(index);
            host.is_active() && host.grants().local_terrain
        })
}

/// Offers this frame's callbacks the blocks of the local world the session plays in, if any.
pub(super) fn offer(
    hosts: &mut ModHosts,
    worlds: Option<&LocalWorlds>,
    session: Option<&SessionController>,
) {
    let source = session
        .and_then(SessionController::local_world_id)
        .and_then(|id| worlds?.local_terrain()?.source(id));
    for host in hosts.iter_mut() {
        host.offer_local_terrain(source.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modding::registration::HostMetadata;
    use mod_host::{ModGrants, ModHost};

    /// A mod whose first frame fails when `traps`.
    fn host(local_terrain: bool, traps: bool) -> ModHost {
        let body = if traps { "unreachable" } else { "" };
        let source = format!(
            r#"(component
                (core module $m (func (export "init")) (func (export "frame") {body}))
                (core instance $i (instantiate $m))
                (func (export "init") (canon lift (core func $i "init")))
                (func (export "frame") (canon lift (core func $i "frame"))))"#
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("guest.wat");
        std::fs::write(&path, source).unwrap();
        let grants = ModGrants {
            local_terrain,
            ..Default::default()
        };
        ModHost::load_with_grants(&path, grants).unwrap()
    }

    fn runtime(hosts: impl IntoIterator<Item = ModHost>) -> ModRuntime {
        let mut hosts = hosts.into_iter().enumerate();
        let (index, first) = hosts.next().unwrap();
        let mut runtime = ModRuntime::new(first, HostMetadata::environment(index));
        for (index, host) in hosts {
            runtime.push_host(host, HostMetadata::environment(index));
        }
        runtime
    }

    #[test]
    fn a_mod_that_failed_no_longer_authorizes_the_companion() {
        let mut runtime = runtime([host(false, false), host(true, true)]);
        assert!(granted(&runtime));
        assert!(runtime.hosts.host_mut(1).frame(false).is_err());
        assert!(!granted(&runtime));
    }

    #[test]
    fn revoking_disabling_or_suspending_ends_authorization() {
        let mut runtime = runtime([host(false, false), host(true, false)]);
        assert!(runtime.hosts.host_mut(1).set_server_disabled(true));
        assert!(!granted(&runtime), "disabled by the server");
        assert!(runtime.hosts.host_mut(1).set_server_disabled(false));
        assert!(granted(&runtime));

        runtime.suspended = true;
        assert!(!granted(&runtime), "every mod is suspended");
        runtime.suspended = false;

        // A changed permission reloads the mod under its new grants.
        *runtime.hosts.host_mut(1) = host(false, false);
        assert!(!granted(&runtime), "revoked by the player");
    }

    /// Several mods share one companion, so it stays while any of them may read.
    #[test]
    fn another_granted_mod_keeps_authorization() {
        let mut runtime = runtime([host(true, true), host(true, false)]);
        assert!(runtime.hosts.host_mut(0).frame(false).is_err());
        assert!(granted(&runtime));
    }
}

//! Offers local-player MovePlayer rotations to granted teleport handlers.
use crate::runtime::world::MovePlayerRotation;
use mod_host::{TeleportContext, TeleportMode, TeleportRotation};

/// The rotation chosen by opted-in components or native teleport view preservation.
pub(crate) fn handle_move_player_rotation(
    mods: Option<&mut super::ModRuntime>,
    rotation: MovePlayerRotation,
) -> Option<[f32; 2]> {
    let mods = mods?;
    let preserve_view = mods.preserves_view_on_teleport();
    let default_rotation = if preserve_view {
        rotation.presented
    } else {
        rotation.server
    };
    if let Some(hosts) = mods.teleport_handlers() {
        let degrees = |[yaw, pitch]: [f32; 2]| TeleportRotation { yaw, pitch };
        let handled = hosts.handle_teleport(TeleportContext {
            mode: match rotation.mode {
                protocol::MovePlayerMode::Normal => TeleportMode::Normal,
                protocol::MovePlayerMode::Reset => TeleportMode::Reset,
                protocol::MovePlayerMode::Teleport => TeleportMode::Teleport,
                protocol::MovePlayerMode::Rotation => TeleportMode::Rotation,
                protocol::MovePlayerMode::Unknown(_) => TeleportMode::Other,
            },
            server: degrees(rotation.server),
            presented: degrees(rotation.presented),
            rotation: degrees(default_rotation),
        });
        return Some([handled.rotation.yaw, handled.rotation.pitch]);
    }
    preserve_view.then_some(rotation.presented)
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_preserve_view_on_teleport_works_without_teleport_handler_export() {
        let package = include_str!("../../../crates/mod-api/wit/extension.wit")
            .lines()
            .next()
            .unwrap()
            .trim_start_matches("package ")
            .trim_end_matches(';');
        let (name, version) = package.split_once('@').unwrap();
        let camera_iface = format!("{name}/camera@{version}");
        let wat = format!(
            r#"(component
  (import "{camera_iface}" (instance $camera
    (export "set-preserve-view-on-teleport" (func (param "enabled" bool) (result (result (error string)))))))
  (alias export $camera "set-preserve-view-on-teleport" (func $preserve))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower (canon lower (func $preserve) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "preserve" (func $preserve (param i32 i32)))
    (import "host" "memory" (memory 1))
    (func (export "init") i32.const 1 i32.const 256 call $preserve)
    (func (export "frame")))
  (core instance $host
    (export "preserve" (func $lower))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))"#
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nocam.wat");
        std::fs::write(&path, wat).unwrap();
        let host = mod_host::ModHost::load_with_grants(
            &path,
            mod_host::ModGrants {
                camera: true,
                ..Default::default()
            },
        )
        .unwrap();
        let mut runtime = crate::modding::ModRuntime::new(
            host,
            crate::modding::registration::HostMetadata::environment(0),
        );
        let chosen = crate::modding::handle_move_player_rotation(
            Some(&mut runtime),
            crate::runtime::world::MovePlayerRotation {
                mode: protocol::MovePlayerMode::Teleport,
                server: [90.0, 15.0],
                presented: [180.0, -30.0],
            },
        );
        assert_eq!(chosen, Some([180.0, -30.0]));
    }
}

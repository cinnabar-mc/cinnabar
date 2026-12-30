//! What a screen event callback reads, which runs before the frame's own observations arrive.

use super::*;
use crate::modding::screens::ScreenState;

/// A guest whose `view-closed` traps unless it reads a display revision, or, when `absent`,
/// unless it reads none.
fn guest(absent: bool) -> String {
    let (name, version) = package();
    let refuse = if absent { "" } else { "i32.eqz" };
    format!(
        r#"(component
  (import "{name}/player-state@{version}" (instance $player
    (export "read-display-revision" (func (result (result (option u64) (error string)))))))
  (alias export $player "read-display-revision" (func $read))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $lower-read (canon lower (func $read) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "read" (func $read (param i32)))
    (import "host" "memory" (memory 1))
    (func (export "idle"))
    (func (export "closed")
      i32.const 0 call $read
      (if (i32.load8_u (i32.const 0)) (then unreachable))
      i32.const 8 i32.load8_u {refuse}
      (if (then unreachable))))
  (core instance $host
    (export "read" (func $lower-read))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "idle")))
  (func (export "frame") (canon lift (core func $run "idle")))
  (func (export "view-closed") (canon lift (core func $run "closed"))))"#
    )
}

#[test]
fn screen_events_read_the_display_of_the_live_world() {
    for live in [true, false] {
        for absent in [true, false] {
            let grants = ModGrants {
                player_state: true,
                ..Default::default()
            };
            let mut app = app_in(&guest(absent), grants, live.then(live_world));
            app.world_mut().resource_mut::<ModRuntime>().screens =
                ScreenState::departing(0, mod_host::ModEvent::ViewClosed);
            app.update();
            let host = app.world().resource::<ModRuntime>().hosts.host(0);
            assert_eq!(host.is_active(), live != absent, "{live} {absent}");
        }
    }
}

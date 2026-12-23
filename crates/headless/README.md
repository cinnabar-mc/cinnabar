# Renderer-free fixture client

Build the two executables into the same directory from the workspace root.

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --locked --profile play -p cinnabar-headless
go build -o "$CARGO_TARGET_DIR/play/bedrock-core" ./core/cmd/bedrock-core

root=$(mktemp -d)
CINNABAR_USER_ROOT="$root" CINNABAR_DEVELOPER_CONTROL="$root/control.json" \
  "$CARGO_TARGET_DIR/play/cinnabar-headless"
```

Use the developer-control client with the published endpoint. Each process owns
its user directory and joins one offline loopback fixture at a time. The first
join starts one `bedrock-core`, which every later join and transfer reuses; it is
replaced only if it stops answering. It inherits `GOMAXPROCS` and `GOMEMLIMIT`.
Connect with a numeric loopback address and port. Wait for `state` to report
`in_world`, a positive `tick` and a server position before sending input.

The client runs terrain and movement simulation in any dimension, accepts look and
movement bindings, sends chat, selects hotbar slots and supports personal
inventory open, click and close. The inventory snapshot reports a zero-based
`selected_hotbar_slot`. State separates the last authoritative `server_position`
from predicted feet and eye positions. Its `chat` list holds up to 16 recent
messages or command message IDs, truncated to 1,024 characters each.
`ignored_events` counts, by event name, everything received that the client does
not simulate, such as `Abilities`, `ActorLink` or `ServerPolicy`. Check it before
trusting a scenario that depends on one of them.

Movement uses the graphical client's collision rules: columns that have not
arrived are solid barriers and solid actors collide. Block IDs outside the pinned
registry and the server's custom blocks become air. A latency probe is answered
only after every earlier movement input is queued.

A dimension change drops the old terrain and freezes the player until the server
acknowledges it and the columns around the destination arrive; `state` reports
`dimension` and `dimension_transfer`. Death withholds input and requests a respawn
at once, since there is no death screen; `respawn_input_held` stays true until the
server's spawn is accepted. A server transfer starts a new session on the same
core, with `in_world` false until it loads. A target off this machine, or more
redirects than the graphical client follows, ends the session with an error. These
checks cover transfers received after login; the Go core follows earlier ones itself.

A nonzero pack count reports admission only. There is no audio, window, camera,
screenshot or recording output. Unsupported commands fail. A terrain column has
five seconds of session time from its first accepted request to complete,
including retries.
Replacement requests wait for earlier replies to drain. Missing replies fail
the session.

Disconnect before reuse. The session, input and world are dropped; the core stays.
Check for `session_active=false`, `in_world=false`, `driven=false` and no
server position. A new session can reuse the registry and downloaded pack
archives. Send `quit` to stop the process and its core. A core that has not exited
two seconds after its input closes is killed.

## Reconnect check and timing

Start an offline overworld fixture on an unused loopback port that accepts
successive joins. Build the two executables above, then run the test with its
address. The test skips when no address is configured or the sibling `bedrock-core` is missing;
set `CINNABAR_REQUIRE_FIXTURES=1` to fail instead.

```sh
export CINNABAR_HEADLESS_FIXTURE="127.0.0.1:$fixture_port"
CINNABAR_HEADLESS_RECONNECTS=100 cargo test --locked --profile play \
  -p cinnabar-headless --test loopback -- --nocapture
```

The cold measurement includes both processes starting. Each warm session reconnects,
waits for the first physics tick, holds forward for at least six ticks, and
disconnects with input still held. The test checks the idle snapshot and input
state on rejoin. The default is one reconnect.

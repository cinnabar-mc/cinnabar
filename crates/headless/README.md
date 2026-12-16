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
its user directory and accepts one offline loopback fixture at a time. Connect
with a numeric loopback address and port. Wait for `state` to report
`in_world`, a positive `tick` and a server position before sending input.

The client runs overworld terrain and movement simulation, accepts look and
movement bindings, sends chat, selects hotbar slots and supports personal
inventory open, click and close. State is a subset of the graphical snapshot.
A nonzero pack count reports admission only. There is no audio, window, camera,
screenshot or recording output. Unsupported commands fail. A transfer, respawn
or dimension change ends the session with an error.

Disconnect before reuse. The session, core process, input and world are dropped.
Check for `session_active=false`, `in_world=false`, `driven=false` and no
server position. A new session can reuse the registry and downloaded pack
archives. Send `quit` to stop the process.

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
Connect with a loopback IP or `localhost`, which means 127.0.0.1; the port
defaults to 19132. The core
joins over NetherNet, through the HTTP signaling the server answers there.
Wait for `state` to report `in_world`, a positive `tick` and a server position
before sending input.

### Server trust

The core keeps trusted NetherNet server keys in `data/trusted_server_public_keys.json` under the
user root, where the graphical client keeps its own. A harness can add its server's key there before
connecting. The core neither checks nor saves keys for `connect` or for transfers between servers on
this machine. It checks the key when a server elsewhere sends the player here; the client accepts an
unknown one, and the core then saves it. A login redirect to an unknown `http` server elsewhere ends
the session with an error. A file the core cannot read is left as it is, and its keys count as
unknown.

## Commands

These are developer-control commands, named as for the graphical client. Any other command fails.

| Command | What it does here |
| --- | --- |
| `input` | Holds, releases or taps controls, turns the view and selects a hotbar slot |
| `chat` | Sends a chat line, or a command with a leading `/` |
| `inventory_open`, `inventory_close` | Opens the personal inventory; closes it or the open container |
| `inventory_click` | Clicks a cell; `shift` quick-moves, or crafts everything from `crafting_output` |
| `form_respond` | Answers or closes the open server form |
| `inventory`, `state` | Report snapshots |
| `wait_for` | Answers once a condition holds, checked after every tick |
| `connect`, `disconnect`, `quit` | Manage the session and process |

`input` takes `key.forward`, `key.back`, `key.left`, `key.right`, `key.jump`, `key.sneak`,
`key.sprint`, `key.attack` (or `MouseLeft`), `key.use` (or `MouseRight`), `key.inventory`, and `key.drop`
in `press` only. `key.inventory` opens the inventory, or closes it or the open container. Press `ControlLeft` with `key.drop` to throw the whole stack. `move`, `jump`, `sneak`,
`sprint` and `look` work as they do in the graphical client. Send `hotbar` on its own.

There are no commands for flying, gliding or swimming. The player starts them as a real one does,
using the same movement rules, game mode, abilities, hunger and equipment as the graphical client:

- **Fly:** tap `key.jump` twice within a few ticks, where the server or game mode allows flight.
- **Glide:** tap `key.jump` while falling with a usable elytra.
- **Swim:** hold `key.sprint` and `key.forward` under water.

### Attack and use

Presses aim along the view of the tick before, so turn first and press at least one tick later.
`state.target` shows what the next press would hit. Holding `key.attack` mines. A use press
interacts with an actor or block, places a block, or uses the held item in the air. Hold it to eat
or draw, and release it to let go.

Uses on a block resolve through the plan the graphical client uses, so buckets, bottles, seeds,
brushes, doors, beds, cakes and switches send the same packets and show the same prediction. A
swapped bucket shows in `held_item` once the server confirms it. Not covered:

- Repeating a use on a block while the button is held.
- Piercing weapons' own attack, and attack timers from item components.
- Riptide in rain. Water works.
- Riding. Mounts stay out of movement.
- NPC dialogues and server settings forms. `state.ignored_events` counts them as `Form`.
- Stations beyond moving items in and out of their cells.

### Forms

`state.form` is the open form, or null. Attack, use and drop do nothing while it is open, and the
inventory commands fail. A form that arrives while another form or an inventory screen is open is
answered as busy and never shown. A dimension change or server transfer drops the open form
unanswered.

`form_respond` takes the `form_id` that `state.form.id` reports and one `answer`:

| `answer` | Form |
| --- | --- |
| `{"button":{"index":1}}` | Menu; counts buttons only, from zero |
| `{"confirm":{"accept":true}}` | Two-button dialog; `false` is the second button |
| `{"submit":{"values":[null,true,4]}}` | Custom form; one value per element, labels included |
| `"close"` | Any |

A null value keeps what the server sent. Toggles take a boolean, inputs text, sliders a number they
can stop at, dropdowns and step sliders an option index, and multiselects a list of indexes. An
answer for a form that is no longer open, or one its controls could not give, fails and sends
nothing.

### Waiting

`wait_for` counts client ticks, never elapsed time. `max_ticks` sets the limit; `timeout_ms` is
converted to the ticks it spans, and the default is 2,400. A wait survives a server transfer and
fails when the session ends. The reply holds `met`, `ticks` and a `detail` value.

The graphical client accepts only `in_world`, `chunks_loaded`, `screen`, `entity` and the two
`inventory_` conditions, and refuses `max_ticks`.

| Condition | Holds when |
| --- | --- |
| `in_world` | The first input was sent |
| `{"ticks":{"count":20}}` | That many ticks have run |
| `{"grounded":{"value":true}}` | The last tick ended on the ground, or off it for `false` |
| `{"moved":{"distance":3}}` | The feet are that far from where the wait began |
| `{"chunks_loaded":{"radius":2}}` | Every column in that square has arrived |
| `{"dimension":{"id":1}}` | The player is there with no transfer in progress |
| `{"health":{"min":1,"max":20}}` | Health is known and within either bound |
| `{"item":{"matches":"stone","count":3}}` | The player's own slots hold that many |
| `{"chat":{"matches":"hi","after":4}}` | A retained message numbered above `after` matches |
| `{"form":{"matches":"Kits"}}` | The open form's title or JSON matches |
| `{"entity":{"matches":"cow","radius":8}}` | Such an actor is near |
| `{"screen":{"name":"Container"}}` | That screen is on top: `Gameplay`, `Container` (the inventory or a container) or `ServerForm` |
| `inventory_ready`, `inventory_settled` | Clicks are accepted; no request is unanswered |

Read `state.chat_received` before an action and pass it as `after` to match only its reply.

### State

Fields share the graphical client's names where both report them.

- **Player:** `feet`, `eye`, `rotation`, `server_position`, `grounded`, `health`, `hunger`,
  `game_mode`, `immobile`, and `player_motion` with `mode`, `velocity`, `on_ground`, `in_water`,
  `fall_distance`, `sneaking`, `sprinting`, `flying`, `item_use`, `mining`, `selected_item`,
  `dimension_transfer` and `respawn_input_held`. `server_position` is the last authoritative one;
  `feet` and `eye` are predicted. `selected_item` has `network_id` and `identifier`, without the
  graphical client's `use_profile`.
- **World:** `dimension`, `chunks.loaded_columns`, `actor_count`, the 32 nearest `actors`, and
  `target`, which is null while the player is frozen.
- **Items:** `held_item`, and `inventory` with `open`, `screen`, `window`, `ready`,
  `selected_hotbar_slot` (zero-based), `cursor`, `inventory`, `armor`, `offhand`, `crafting`,
  `container` and `pending_requests`.
- **Text:** `chat` holds 16 messages or command message IDs of up to 1,024 characters, and
  `chat_received` counts them all. `hud` holds the last `title`, `subtitle`, `action_bar`, `popup`
  and `tip`, which stay until replaced or cleared.
- **Shapes:** `primitive_shapes` counts the `shapes` the server keeps drawn and the
  `skipped_entries` it sent that no client can draw. Their geometry is not kept.
- **Coverage:** `ignored_events` counts, by event name, everything received that the client does
  not simulate, such as `ActorLink` or `ServerPolicy`. `protocol` counts inputs sent, pending and
  dropped. Check these before trusting a scenario that depends on one of them.

### Verification status

Unit tests cover the packets each action queues. The [scripted session](#scripted-session) covers
Dragonfly, but no run of it has been recorded yet. Attack, mining, use, container and form handling
are unverified against BDS, Geyser and Lunar servers, and have not been compared with retail
Bedrock.

## Behavior

Movement uses the graphical client's collision rules: columns that have not
arrived are solid barriers and solid actors collide. Block IDs outside the pinned
registry and the server's custom blocks become air. A latency probe is answered
only after every earlier movement input is queued.

A dimension change drops the old terrain and freezes the player until the server
acknowledges it and the columns around the destination arrive; `state` reports
`dimension` and `player_motion.dimension_transfer`. Death withholds input and requests a respawn
at once, since there is no death screen; `player_motion.respawn_input_held` stays true until the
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
server position. A new session reuses downloaded pack archives, and the block
tables when its server uses the same kind of block ID. Otherwise it replaces
them, so only one kind is in memory. Send `quit` to stop the process and its
core. A core that has not exited two seconds after its input closes is killed.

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

## Scripted session

`a_script_plays_through_one_session` walks, places and breaks a block, quick-moves a stack, answers
each kind of form, changes dimension, dies and respawns, then follows a server transfer. It starts
two offline [local servers](../../tools/localserver) itself on free loopback ports. Build one beside
the client; without it or `bedrock-core` the test skips and names what is missing.

```sh
(cd tools/localserver && GOWORK=off go build -o "$CARGO_TARGET_DIR/play/bedrock-local-server" .)
cargo test --locked --profile play -p cinnabar-headless --test loopback \
  a_script_plays_through_one_session -- --nocapture
```

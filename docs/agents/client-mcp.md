# Driving and recording the client (cinnabar-mcp)

## Angle conventions (read before aiming)

- `state.rotation`, `input.look` and `camera_path` use Bedrock view degrees: yaw 0 faces +Z (south), +90 faces -X (west); pitch is **positive looking down**. The client clamps the pitch of `input.look` and `look_at`, never of `camera_path`.
- `state.view_tilt.pitch_degrees` is an **additive picture tilt**, **positive up**. It never reaches packets; never use it as aim.
- Prefer `look_at` with an actor `unique_id` or a world `position`; it resolves the sign for you. The [renderer-free client](../../crates/headless/README.md) rejects it as unsupported, so send `input.look` there.
- `state.aim_forward` is the exact forward vector of `state.rotation`, not the quantized ray picks follow. See the [full reference](../reference/angle-conventions.md).

`tools/cinnabar-mcp` is a stdio MCP server that launches a client built with
`cargo build -p cinnabar --features developer-control` and drives
it over a loopback, token-authenticated endpoint written under `.local/developer-control/`. The tool
schemas document every argument. Agents drive the client only through this endpoint, headless
(`headless: true`); never with OS-level input or window automation.

- `connect` with `local_server` runs `make local-server`'s binary on a free loopback port. The client
  trusts servers on this machine without asking. Remote
  joins need `allow_remote`, since they sign in with the configured account; ask the owner first.
  The local server accepts `/give <item> [count] [data]`, `/fly`, `/speed`, `/tp`, `/weather` and
  `/time set <ticks|noon|midnight|…>` (frozen until `/time cycle`) for captures.
- `input` sends real key and mouse events, so mods' ability keys (`Digit1`…) work; `F1` hides the HUD.
  To test Retina rendering headlessly, pass `CINNABAR_WINDOW_SCALE_FACTOR=2` in the
  launch environment. Capture sizes stay in physical pixels; pointer input uses
  logical window pixels. The default scale factor is 1.
  Hotkey toggles and the camera path's hidden hand stay in memory and are never saved.
  `pointer: {x, y}` moves in logical window pixels; combine it with `press: ["MouseLeft"]` to click.
  `wheel: {y: -3}` scrolls down three lines; add `unit: "pixel"` for precise scrolling.
- `test_cape` with `enabled: true` installs an original cape on the local player for captures;
  `false` removes it. This presentation fixture does not modify the server or saved skin.
  `import_cape` imports and equips a PNG cape as the Dressing Room does, sending it in a world.
- Sign-in captures launch with `headless: true`, an isolated `CINNABAR_USER_ROOT`, and
  `env: {"CINNABAR_SIGN_IN_FIXTURE": "opened"}`. `sign_in_fixture` switches between
  `waiting`, `opened`, `browser_failed`, `success`, `expired`, and `error`. These fixed states accept no account
  data, skip account services, and never open a browser. Save screenshots in a temporary directory
  outside the checkout.
- `test_accounts` with `enabled: true` shows a signed-in launcher whose Accounts picker lists
  placeholder accounts, so recordings never show real gamertags; it never signs in or saves, and
  needs a signed-out install (an isolated `CINNABAR_USER_ROOT`).
- `global_packs` stages and applies global resource packs as the settings screen does; import
  packs with `launch_client` args `["--import-pack", path]`, then poll it until `pending` clears.
- `log_filter_set` replaces the client's runtime log filter: `spec` takes comma-separated
  `category=level` directives (such as `net=debug`; the tool description lists the categories)
  and raw tracing `EnvFilter` directives, layered over the defaults and `RUST_LOG`.
  `log_filter_get` reports the runtime `spec` and the `effective` filter.
- `state.hud` reports the latest `title` and `subtitle`, and the `action_bar` text until its title
  timing ends or it is cleared (then null), whatever a pack keeps drawn.
- `state.player_motion` includes the simulation tick, velocity, accepted motion sequence, jump
  eligibility, physical jump state, processed sprint state, active item use and the selected
  item's resolved use profile. `state.local_mods` also reports bounded
  host status and validated panel controls, so tests can verify module toggles and settings
  directly before sending a stimulus. These diagnostics do not grant movement authority.
- `state.hand_draw` reports the last published main-hand and offhand item instance counts.
  Check these alongside the selected item when verifying held-item captures; skin arms do not count.
- `state.client_part_screens` lists each running client part's open modal screen: its `bundle`,
  its `template` (such as `ui/terminal.json`), whether it is `focused` (owns input) and whether
  the last frame `drawn` it. `state.screens` lists only the client's own scenes.
- The endpoint's inventory commands drive the inventory screen through the player's own
  click path. `inventory_open` opens the inventory as its key does and replies once the screen
  accepts clicks. `inventory_click` takes `container` (`inventory` 0–35 with the hotbar at 0–8,
  `armor`, `offhand`, `container`, `crafting_input` in row-major order, `crafting_output`),
  `slot`, `button` (`left` or `right`) and `shift`. `inventory_close` closes the screen as Escape
  does. Clicks reply once the client has predicted them, without waiting for the server.
  `inventory` and `state.inventory` report the screen, cursor, slots and crafting grid as
  `{identifier, count}` or null; `crafting.output` is the crafting grid's result, never a
  station's. `wait_for` `inventory_settled` waits for the server's answers. Like the player's
  input, the commands refuse while another screen (a form, sign editor, menu or a mod's view)
  is in front.
- `form_respond` answers a server form in the [renderer-free client](../../crates/headless/README.md)
  only; here, click the targets `state.form.hits` reports.
- `record_start` needs `ffmpeg` on PATH. Its default fixed clock steps game time exactly 1/fps per
  rendered frame, so it suits the local showcase server; record remote servers with
  `fixed_clock: false`. Audio is captured to a WAV and muxed in. A real-time recording never
  waits for a lagging encoder: frames it has no room for are dropped and repeat the previous
  frame, and `record_stop` reports them as `dropped_frames`. A fixed-clock recording instead
  holds the game until the encoder catches up. Screenshots answer during either.
- For vertical video pass `size: [1080, 1920]` to `record_start`: a headless client renders at that
  size until the recording stops. `encoder: "auto"` uses the platform's hardware encoder
  (VideoToolbox, NVENC or AMF) and falls back to software if it is missing or fails to start;
  prefer it for real-time capture. Every recording is tagged BT.709 limited range.
- `record_start` replaces an earlier recording at its `path`, which must be an `.mp4` without `..`.
  It is refused while the last recording is still being written. A failed encode leaves no video.
- `quit` stops a recording and exits once its files are written. Closing the window instead gives
  the client only the two seconds any shutdown gets.
- `record_stop` or `quit` writes two files beside `clip.mp4`.
  `clip.capture.json` holds the build, OS, GPU, `server_type` (`local`, `remote` or `none`, never an
  address), settings and packs as recording began, frame counts and `verified_realtime`: true only
  for a complete `fixed_clock: false` recording with frames and none dropped or filled. After a
  failure `complete` is false and there may be no video. `build.commit` is `unknown` unless the
  client was built with `CINNABAR_BUILD_COMMIT` set.
  `clip.events.json` lists `events` by `tick`, `frame_index` and `timestamp_ms` in the video:
  `camera_keyframe`, `pack_changed`, `shader_toggled`, `combat_hit`, `kill`, `chunk_milestone` and,
  in real time, a `frame_time_sample` each second. Servers never name an attacker, so hits and kills
  are statuses of an actor the player attacked within the last second or five.
- A `screenshot` reply also names the frame its pixels show: `frame_count` is the counter `state`
  reports during that frame, so screenshots served on one frame share it, and `client_tick` is the
  last movement tick simulated before the frame was drawn; outside a world it is 0 or the last
  session's tick. A window that cannot be captured yet, such as a minimized one, serves the
  request on a later frame, and the reply names that frame.
- In a hidden client with an active movement session, the developer-control socket accepts
  `sample_screen` with `rect: [left, top, right, bottom]`
  in whole percentages, `min_delta` in 8-bit color levels, and `ticks` from 1 to 120. An optional
  `input` object uses the same fields as the input command. It applies in the update that starts
  sampling. The clip includes that update's frame even if movement catches up past
  `end_tick` before rendering, then every subsequent frame through the inclusive end tick.
  The reply includes `start_tick`, `end_tick` and each frame's `frame_count`, `client_tick` and
  `dominant_rgb` counts for pixels where that channel exceeds both others by at least
  `min_delta`. Separate frames can share a tick.
  The command uses the live render cadence and saves no PNGs. A rewind while sampling, a missed
  readback, or a window that cannot complete within eight seconds yields an error.

```json
{ "mcpServers": { "cinnabar": { "command": "target/debug/cinnabar-mcp", "args": ["--repo", "."] } } }
```

Keep default features enabled for client MCP builds so acceptance evidence remains available.
`make package-binaries` excludes acceptance runs and developer control.

## Local BDS worlds

Launch the graphical client with `headless: true` and an isolated `CINNABAR_USER_ROOT`.
Use `local_worlds` with `{}` or `{"action":"list"}` once the launcher has attached its world
service. It returns saved `worlds`, `available_experiments`, the routed server's `state` and
`world_id`, the world menu's `screen`, `error` and server `setup`. Use save IDs even when
names are unique. These operations change real saves in the selected install.

Send each line as a separate `local_worlds` call, replacing `SAVE` with the `id` from create.

```jsonl
{"action":{"create":{"name":"Pack test","gamemode":"creative","seed":37,"flat":true,"cheats":true,"experiments":["gametest"]}}}
{"action":{"import":{"id":"SAVE","kind":"behaviour","path":"fixtures/logic.mcpack"}}}
{"action":{"import":{"id":"SAVE","kind":"resource","path":"fixtures/art.zip"}}}
{"action":{"inspect":{"id":"SAVE"}}}
{"action":{"open":{"id":"SAVE"}}}
```

- Create saves a closed, single-player BDS world. Only `name` is required. Defaults are
  survival, random seed and natural terrain. Creative enables cheats unless explicitly disabled.
  Seeds accept signed 64-bit numbers or launcher seed text. Experiment names are level keys
  from `available_experiments` or launcher option names such as `beta_apis` for `gametest`.
- Import accepts checkout-relative or absolute `.mcpack`, `.mcaddon` and `.zip` paths. A linked
  add-on can install both kinds in one call. Both import and inspect return `behaviour` and
  `resource` in priority order with manifest IDs, versions, names, external flags and descriptions
  including dependency diagnostics. Check `needs_beta_apis` before opening.
- Open starts BDS and joins when the core has routed the world. Poll list for setup failures or
  prompts. If `screen` is `Eula`, only with permission to accept the Minecraft EULA send
  `{"action":"accept_eula"}` to continue. Use `wait_for` with `{"condition":"in_world"}` for the join.
- In a world, `state.packs.resource_packs` lists the session's admitted layers by ID, version
  and subpack. A matching installed copy can supply a server layer. `state.packs` also reports
  `rejected_resource_packs`, `custom_blocks`, non-Minecraft registry entries in `custom_items`,
  and enabled StartGame `experiments`. The `synced_actor_property_schemas` count includes each
  actor type once as its schema arrives and excludes pack-only defaults. Outside a session
  `state.packs` is null.
- Send `{"action":"close"}` to cancel an open or disconnect and save. Wait for list to report
  `state` of `idle` before editing or deleting. `{"action":{"delete":{"id":"SAVE"}}}`
  permanently removes that save.

## Join timing logs

Default developer builds include the `bridge/join-profile` feature through
`acceptance`; shipping `--no-default-features` builds omit it. `make play-build`
builds the core with `-tags joinprofile`; packaging leaves that tag off. For a
manual core build, use `go build -tags joinprofile` when collecting these timings.

Set `CINNABAR_LOG=join_profile=debug,core=debug` before launching. Rust milestones
and core logs share `join_profile_id`. Rust `elapsed_ms` starts when the accepted
menu request runs, including a wait for sign-in and core readiness. Core
`core_elapsed_ms` starts when it receives Connect; packet `dial_elapsed_ms` starts
at that dial attempt, including automatic pre-login transfers. HTTP records carry
`http_request_id`; background account requests can have no join ID. They log
redacted hosts and timing fields, with no URLs, headers or bodies.

The `terrain_ready` milestone uses the existing loading-screen gate and queues
loading completion. The terminal `first_world_presented` milestone waits until
the render world presents a frame extracted after that gate, with the loading
screen removed. It includes rendering stalls after readiness; a skipped present
does not complete the attempt. The timing includes completion of the submitted GPU
work. Hidden windows render without an OS swap chain, so headless runs instead
end at `first_world_frame_completed` after the same loading-free frame's GPU work.
Neither endpoint claims OS display feedback. `player_spawn` is an earlier
protocol milestone. Independent `duration_ms` sections, transport
setup and authentication can overlap; use cumulative milestones for total join
time. Cancellation, failure and replacement end the old attempt. Detailed frame
and packet traces remain available for attributing work between these milestones.

`devtool diag` includes both processes in `join-timeline.txt` alongside the full
retained logs, without uploading them. Client and core sections retain their
own monotonic origins; correlate them by ID and their recorded timestamps.

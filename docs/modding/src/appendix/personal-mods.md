# Personal client mods

Personal mods run under the user's grants in local and remote worlds. Server
consent does not control these grants, though a server can stop a mod by ID on its
own connection; see [Server policy](../guides/how-mods-run.md#server-policy). For
server-delivered client parts, use [paired mods](paired-mods.md). Personal mods use [`mod-api`](https://github.com/cinnabar-mc/cinnabar/tree/main/crates/mod-api),
not the Experience SDK's client world.

## Build and load

The [hello example](https://github.com/cinnabar-mc/cinnabar/tree/main/examples/mods/hello) uses the `extension` world:

```sh
rustup target add wasm32-unknown-unknown
cargo build -p hello-mod --target wasm32-unknown-unknown --locked
cargo run -p mod-host --bin mod-host --locked -- pack \
  target/wasm32-unknown-unknown/debug/hello_mod.wasm /tmp/cinnabar-hello.wasm
cargo run -p mod-host --bin mod-host --locked -- probe /tmp/cinnabar-hello.wasm
```

Import the component in Settings → Mods, review permissions and Enable it.
Reload rereads the installed path; atomically replace that file to update the same
registration. Invalid replacements retain the previous instance. Successful reloads
reset guest memory and preserve companion settings. A guest trap quarantines that
mod and clears its outputs. Reload a valid changed component to recover.

For explicit development selection, set `CINNABAR_MOD_COMPONENT` to an absolute
component path. `CINNABAR_MOD_PACKAGE` takes precedence, and `CINNABAR_MOD_SET` can
select an ordered JSON list. Registered enabled mods run before environment mods.
The client still needs its normal runtime carriers.

## API and grants

[`extension.wit`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/extension.wit) defines the low-level
world. The `player-mod` world supports package screens and session catalogs;
implement [`PlayerMod`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/guest.rs) and call
`export_player_mod!`. Init and frame are required; event callbacks default to no-ops.
Input edges expire, while latest layout/session changes wait for a callback lane.
Frame, event and load work have separate budgets.

Optional grants default off in [`ModGrants`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-host/src/grants.rs).
A component may request them in top-level `cinnabar:grants` JSON; requests grant
nothing by themselves. Commands authorize only the requested names. Settings can
revoke individual grants or all grants; permission changes reload that mod.

Joining, disconnecting or changing connections creates a fresh guest so observations
cannot carry across connection boundaries. Same-connection dimension transfers retain
guest memory and HUD surfaces, including while world observations are unavailable.
World drawing handles, observations and pending world output are cleared on transfer
and rebound to the destination; mods must rebuild their world drawing. Replacements
reuse an in-memory compiled component only for identical mod bytes and engine policy.
Changed bytes invalidate that entry, and unloading the mod releases it.
Explicit environment-selected components get the environment grant and opt into
other grants with the [development switches](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/client-extensions/src/modding/grants.rs).

| Capability group | Contract source |
| --- | --- |
| Read-only inventory/effects, poses and physics | `player-state` and `gameplay` in extension WIT; unavailable data is optional, not inferred |
| Camera, item use, movement and attack requests | WIT `gameplay`; frame-local policies expire even when a callback is deferred |
| Native damage shake | `camera.read-damage-shake` with `camera`: the last presented shake at full strength, in `view-tilt` degrees, so a suppressing tilt can redraw it at another intensity |
| Raw physical input and player bindings | WIT `input.read-controls` and `input.read-bindings`; `controls`; mods resolve action holds themselves |
| Controls, settings and personal panels | WIT `input`, `settings`, `panel`; settings use a bounded companion file |
| Touch buttons | WIT `touch`; `controls`; labelled buttons in the built-in touch style, placed by players in the touch layout editor |
| HUD surface, text metrics and vanilla elements | WIT `hud`; see [HUD surfaces](#hud-surfaces); retained output clears on quarantine/reload/unload |
| Nametag style and visibility, actor annotations and tints, tooltip lines, chat actions | WIT `presentation`; `hud`, plus `players`/`entities` for per-actor rows; merged across mods in load order |
| Item, food, potion and effect facts, and every installed food | WIT `facts`; `player-state`, with its own per-callback read budget |
| Time, weather, fog, hidden effect visuals and local menu branding | WIT `environment`; changes presentation, not server state |
| World primitives and post passes | WIT `render`; [render example](https://github.com/cinnabar-mc/cinnabar/tree/main/examples/mods/render-sample) |
| Retained world drawing | [drawing WIT](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/deps/world-draw/drawing.wit); separate material/depth/post/through-wall grants |
| Entity masks | [Mask reference](entity-masks.md) |
| Loaded terrain, near the player or as whole columns at any distance | [Terrain reference](terrain.md) |
| Block search and fullbright | `terrain.find-blocks` drawn with world drawing; `environment.set-fullbright` |
| Attack/use filtering | Opt-in `filter-actions` export through `mod_api::filtered_player_mod`; `controls` |
| Sound playback and filtering | `audio` grants [`gameplay.play-sound`](../reference/gameplay.md#play-sound) for nonempty names using only `[a-z0-9._-]` and [`handle-sound`](../guides/presentation.md#sounds) for cancellation |
| Remaining callback fuel | WIT `budget`; no grant: it reads only the running callback's own allowance |
| Modules and features the server turns off | WIT `server-policy`; no grant: it reads only this mod's entries and the shared feature IDs |

Callbacks publish only after success. Session changes, reload, revocation and traps
invalidate scoped handles and outputs. Check typed errors rather than silently
assuming an import succeeded. Shared values and ceilings live in
[`mod-api`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/lib.rs),
[drawing limits](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/drawing.rs) and
[host limits](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-host/src/lib.rs).

`gameplay.set-attack-reach` requires `interaction`; a non-`none` request also
requires a current gameplay frame. It sets the local actor pick and attack distance
up to `MAX_ENTITY_REACH_BLOCKS`. `none` restores the current mode and input profile.
The override preserves attack eligibility and block obstruction checks, leaves
mining and block-use reach alone, and does not change the server's attack validation.
The existing generic `interaction` grant covers this request; individual mod
features do not get separate grants.

## HUD surfaces

`hud.set-surface` publishes the mod's JSON-UI layer over gameplay, below vanilla
screens and never hit-tested. It takes the panel surface schema, `screen`,
`document`, `bindings`, `collections` and `transitions`, without input actions,
glass backdrops or `cinnabar_hud_control`. Empty text removes it.
`hud.update-surface` takes `remove_bindings`, `bindings` (replace all),
`binding_changes` (sparse), `collection_order` and `controls`.

`remove_bindings:["#row_7","#row_8"]` unbinds names before the patch's other
bindings apply, which frees room in the binding budget. Each name must be bound and
listed once, the same patch must not also set it, and the list holds at most the
512-binding limit; otherwise the whole patch is rejected. The document may still
read a removed name: it then draws exactly as an unbound name does in a fresh
`set-surface`, and a control that followed a removed projection stays at its
authored place.

`controls` replaces or removes top-level control definitions of the document by
name, without namespace:

```json
{"controls":{"armor_card":{"type":"panel","size":[60,20],"controls":[]},
 "preview_ping@card":{},"old_preview":null}}
```

A key may carry an `@` base as a document key does. The patched document is
admitted exactly as `set-surface` would admit it whole, with the same errors, but
the host rechecks only the replaced definitions and the root children that read
them, so patching a control every frame stays cheap. A patch to the root's own
properties, a rejected patch, and documents with collections, a root base or an `@`
inside a string value are validated whole. Only the controls whose resolution reads
a replaced definition, embedded ones included, are laid out again; everything else
keeps its cache. Values, documents and limits live in
[`surface`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/ui/src/mod_panel/surface.rs): 512 bindings, 192 KiB of
document and 64 KiB per update. Only the `screen` root draws on gameplay; other
named controls in the document stay embeddable. The layer hides with the gameplay
HUD, under F1, screens and panels that hide it; it stays under a panel that sets
`show_gameplay_hud`. Several mods' layers draw in load order.

`panel.set-content` sets a panel's `show_gameplay_hud`, and a `panel.update-content`
patch `{"show_gameplay_hud":true}` changes it, so one panel can show the HUD on
only some of its routes. The flag lasts until another patch changes it or
`set-content` replaces the panel.

A route change keeps each scroll view offset shared by layout key, clamped to the
new content; absent keys are discarded. Closing or removing the panel resets its
scroll positions.

Surface scroll views take four Cinnabar extensions that server and resource-pack
JSON-UI never see:

- `cinnabar_default_control`, `cinnabar_hover_control` and `cinnabar_pressed_control`
  on a `scrollbar_box` or `scroll_track` name the child shown at rest, under the
  pointer, and while the box is dragged or the track held. A missing state falls back
  to the next less specific one.
- `cinnabar_min_thumb_fraction` on the `scroll_view` sets the box's minimum length as a
  fraction of the track, from 0 to 1 (default 0.1).
- `cinnabar_scroll_seconds` on the `scroll_view` sets how long a wheel notch eases under
  panel `motion`, from 0 to 1 second (default 0.14); 0 scrolls at once.
- `cinnabar_scrollbar_auto_hide: true` on the `scroll_view` hides the box until the view
  scrolls or the pointer is on its box or track, then fades it out over a second. With
  panel `motion` off or reduced motion set, the box shows and hides at once instead,
  staying shown for that second.

The three `scroll_view` settings also accept a `#name` binding reference. Panel and HUD
surfaces reject literal values outside these bounds; values a binding supplies are clamped.

Each top-level control of the root is laid out, painted and cached on its own, so
a binding change repaints only the controls that read it. A root that draws
itself, a `stack_panel` root or sizes measured from children or siblings keep the
root as one cached control.

Surfaces in HUDs and panels accept host-resolved values:

```json
{"#helmet":{"item":{"identifier":"minecraft:diamond_helmet","metadata":0}},
 "#home":{"project":{"world":[10.5,64,-3]}},
 "#target":{"project":{"actor":42,"offset":[0,2.1,0]}}}
```

Bind an item value to an `inventory_item_renderer` node's `#item_renderer_data`;
unknown items draw nothing. A projected value becomes the point's `[x, y]` GUI
offset from the root's top left every frame, using the actor's interpolated feet;
bind it to `#offset`. The host also publishes `#home_visible`, true only while the
point is in front of the camera, inside the root and, for an actor, present. Actor
points need `players` for players and `entities` for other actors. When a control's
own `#offset` and `#visible` are its only projected bindings, the host moves its
cached artwork instead of painting it again.

<a id="player-heads"></a>

**Player heads.** Set a global binding such as `{"#face":{"player_head":42}}` using
a runtime ID from an actor read. The image control uses the usual size, colour,
alpha, clipping, rounding and layer properties.

```json
{"type":"image","size":[16,16],"texture":"",
 "bindings":[{"binding_name":"#face","binding_name_override":"#texture"}]}
```

This needs `players` plus `hud` for a HUD or `controls` for a panel.
`player-state.read-player-heads` accepts up to `MAX_PLAYER_HEADS` IDs and returns
a boolean for each, in order. Surfaces share cached faces with the player list,
including hat pixels. A missing actor, an
unlisted player or an unusable skin gives false and draws nothing. The read
reports source availability. A full atlas can still skip an image when no
unprotected space remains. The host keeps the pixels private, follows skin
changes and drops the reference on a session or dimension change. Publish the
binding again in the new world.

A panel node `{"type":"custom","renderer":"cinnabar_hud_control","control":"armor"}`
draws the named control `armor` of the same mod's HUD document, with the HUD's
bindings. `"control_binding":"#item_card"` reads the name from a text binding or a
collection field instead. The control is centred in the node. By default its
laid-out size is fitted uniformly to the node, so authored padding frames a preview.
`"scale":s` instead draws the laid-out box at `s` times its HUD size.
`"fit":f`, a fraction in (0, 1], fits the control's painted ink instead, ignoring
`scale`: the ink fills `f` of the node along its limiting axis, at most `max_scale`
times its HUD size, 5 by default, so a short caption fills its preview as a card
does. `scale` and `max_scale` accept 0.25 to 5. Each property reads its binding
override first, `#scale`, `#fit` or `#max_scale`; the surface rejects literals out
of bounds, and a bound value out of bounds draws nothing. The bounds live in
[`hud_control`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/ui/src/mod_panel/surface/hud_control.rs). A mod keeps
up to 128 named controls built for embedding; the least recently drawn makes way
for another.

Panels lay out in panel units, which differ from the HUD's GUI units with the GUI
scale and a `reference_size` fitted to a small window. `panel.read-layout`, with
`controls`, reports the open panel root's size in panel units, the HUD GUI units one
panel unit spans and the root's offset from the HUD root, so a pointer `p` from
`input.read-controls` lies at `(p - offset) / scale` in panel units.
`panel.read-press` reports the last pointer press on one of the panel's declared controls:
its `id`, the box where that control was laid out when pressed, in its own layout
coordinates, the `to-local` map from panel units into those coordinates (undoing a painted
scale or rotation) and whether the button is still `held`. The press stays held while the
pointer leaves the control or the panel, so a mod can draw its own sliders and other pointer
widgets: on a press event it maps each frame's pointer through `to-local` into the pressed
control's box until `held` turns false.

`budget.remaining-fuel` returns the fuel left in the running callback, roughly the
instructions it may still execute. It needs no grant and exposes no game state; use
it to spread large work, such as encoding a document, over later callbacks.

`hud.read-viewport` reports the HUD root in GUI units and the GUI scale.
`hud.measure-text` returns a line's width at text scale 1 in the `native` or
`sans` face, as a label lays it out. `hud.set-hidden-elements` hides the crosshair,
status effects, sidebar, hunger row or position line; `hud.read-elements` reports whether
vanilla draws each element this frame, ignoring hiding, and its bounds in GUI units when
laid out.

## Gameplay wheel input

`input.read-scroll()` reads the current captured-gameplay frame under the `controls`
grant, with separate line and pixel X/Y deltas and positive Y upward. Reads are
stable within the callback; no input replays after a deferred frame. Screens, lost
focus and earlier capture return zero. Existing `controls` records remain unchanged.
`input.reserve-scroll(["KeyC"])` claims the wheel while that physical chord is held,
as sampled for the current frame, before native hotbar selection. Empty releases it;
the keys themselves stay available.
Reservations commit only after a successful callback and clear on revocation.
The first active matching mod wins in load order; UI wheel handling is unaffected.

## Action filtering

A player mod opts into `filter-actions(action-frame) -> action-verdict` with
`mod_api::filtered_player_mod` and the `controls` grant; ordinary `PlayerMod`
exports claim nothing. Only the earliest active, granted exporter runs, after
ordinary frames and before gameplay, with its own fuel and no host imports. It sees
resolved Attack/Use transitions, physical and logical holds, a continuity epoch and
monotonic microseconds, and returns one accept/suppress decision per transition.
Suppressing a release retains the hold; suppressing a fresh press blocks that
gesture until physical release. Traps, invalid verdicts, owner changes, absorbing
UI, suspension and session changes clear continuity and change the epoch. The host
owns projection and lifecycle only; the module owns every filtering rule.
Pulses from `gameplay.pulse-attack` and `item-use.pulse-use` reach the filter as
repeats on a physically held control. An `act.use-item` tap reaches it as a
single repeat with `held-after` false. Its press and release stay together.

## Touch buttons

With the `controls` grant, `touch.set-buttons` retains up to four labelled buttons,
drawn in the built-in touch style while touch controls are shown. Each has a default
anchor, inward offset and size; players move and resize it in the touch layout editor, and the
placement is saved under the button id, so prefix ids with the mod's name. Across mods
the earliest use of an id wins and at most sixteen buttons are shown. A tap completes
when the finger lifts inside the button without interrupting other fingers, and
`touch.read-presses` returns it during the owner's next `frame`. A mod can then open
its panel with `panel.open()` or take any other action it is granted.

## Packages and screens

A package directory contains `mod.toml`, `mod.wasm`, `ui/` templates and `textures/`.
Use [`screen-probe`](https://github.com/cinnabar-mc/cinnabar/tree/main/examples/mods/screen-probe) as the complete example.
The manifest indexes declared files with SHA-256 and names permissions, templates,
actions and keys. IDs and templates must belong to its namespace. The build script
uses `experience_sdk::declarations::generate_mod`, then the guest includes generated
constants with `experience_sdk::include_declarations!()`.

The manifest request and loader grant must both allow each package capability.
Inventory requests also need the explicit inventory development switch. Reload
narrows against the original authorization, so editing a manifest cannot add grants.
The settings companion is `<package>.settings.json`, outside the indexed package.

Players import a package as one component file:

```sh
cargo run -p mod-host --bin mod-host --locked -- pack --package PACKAGE_DIRECTORY my-mod.wasm
```

It embeds the manifest, templates and textures in the component's
`cinnabar:extension/package@1` section, and the client checks them against the same
manifest hashes. The file imports in **Settings → Mods** like any other component: the
Mods list shows the manifest's permissions as requested, and each one stays off until the
player allows it. The manifest hashes `mod.wasm` as packed, so add other custom sections
to the component before computing its hash; only the asset sections below may follow.

An overlay draws beside the active container, clipped away from its panels and
excluded areas. A view hides the container's presentation without closing its
server container. Escape returns to the container; closing the container closes
both. `screen_changed` reports layout in GUI units, and `view_closed` reports a
host-closed view. Declared actions, keys, text, wheel events and data revisions
arrive through `PlayerMod` callbacks. UI values and collections use the same
[tagged bindings](https://github.com/cinnabar-mc/cinnabar/blob/main/docs/server-experiences.md#modal-screens) as client parts.

## Single-file resources

Only binary components support embedded resources. Put each in one top-level
custom section, not inside a nested core module. Resource budgets are separate
from executable bytes; directory packages retain their own lifecycle.

| Section | Payload/grant |
| --- | --- |
| `cinnabar:extension/panel-bundle@1` | Panel JSON; `controls` |
| `cinnabar:extension/panel-bundle@2` | Panel JSON as one Brotli stream; `controls` |
| `cinnabar:extension/font@1` | Outline font; `controls` |
| `cinnabar:extension/menu-logo@1` | PNG; `environment` |
| `cinnabar:extension/menu-title@1` | Single-line UTF-8 heading; `environment` |
| `cinnabar:extension/notices@1` | UTF-8 copyright/license text |
| `cinnabar:extension/icon@1` | PNG Mods-tab icon |
| `cinnabar:extension/package@1` | `mod.toml`, templates and textures; the manifest's permissions |
| `cinnabar:extension/mod-id@1` | Stable mod ID, such as `example.zoom`: 1 to `MAX_MOD_ID_BYTES` ASCII letters, digits and `_.:-` |

[SDK constants](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/lib.rs) define byte/image limits.
A component carries at most one panel bundle version. Version 2 holds the same JSON
compressed with Brotli; its decompressed JSON has the same byte limit as version 1.
Earlier clients reject version 2 as an unsupported asset version.
Duplicate, nested, malformed or oversized presentation resources are rejected;
invalid icon/metadata affects only the card. `CINNABAR_MOD_FONT` and
`CINNABAR_MOD_UI` sidecars override embedded font/panel data. Mod cards read standard
component name, description, version, authors and licenses metadata.

## Mod updates

Marketplace mods receive signed compatible updates through the marketplace. Do not
embed update URLs or repositories: the client ignores `update-repository@1` and
`update-url@1`. Local imports other than the official Cinnabar mod have no automatic
update channel.

Only the official Cinnabar mod uses `cinnabar:extension/revision-update@1`. Its
package must match the client's official package constant in
`ui::mod_metadata::OFFICIAL_UPDATE_PACKAGE`; its JSON also names `source` (the
exact release asset), `revision` (the full mod source commit), and `api_revision`.
The existing revision-checked `/v1/mod/update` path verifies the native build's
stamped revision, supported API revisions and the downloaded replacement identity.
It never falls back to GitHub latest. The replacement keeps the player's grants, so
permissions it newly requests stay off: the update message names them, and the card
shows Review permissions while any requested permission is off.

Marketplace updates use `/v1/mods/{slug}/update` with the same native revision and
supported API list, plus the installed version and digest. The signed statement
must name a supported `api_revision` and a strictly newer version. Settings →
Updates controls checks and automatic installation; with automatic installation
off, use Update in Mods. Updates with unchanged or fewer signed grants preserve
enabled state and the player's remaining permission choices. Additional signed
grants require a disabled successor and explicit Enable and permission review;
the old version keeps running until that selection.

`crates/mod-api/compatibility-revisions.json` lists supported API revisions, oldest
to newest. Adding capabilities appends their stable revision while retaining older
supported entries. Breaking changes remove revisions that can no longer run.
Local installation still admits binaries through the native compatibility checks.

## Removed packet delay

Updates no longer accept API revisions that exposed `gameplay.set-packet-delay`
and `gameplay.read-relayed-position`. Mods that import either function or request
the `packet_delay` grant fail to load. Remove those imports and the grant from the
mod and rebuild against the current WIT. Saved mod lists discard only the retired
grant and keep the player's other permissions.

## Removed observation reads

Three reads that duplicated other imports were removed, retiring earlier revisions.
Components importing them no longer link; rebuild against the current WIT:

| Removed | Use instead |
| --- | --- |
| `gameplay.read-mobs` | `player-state.read-actors-limited` under `entities`: non-player rows carry runtime and unique IDs, identifier, position, health and maximum health |
| `players` in `gameplay.read-frame` | Player rows from `player-state.read-actors` under `players`, at the pose drawn in the same frame |
| `player-state.read-equipment-matches` | `player-state.read-equipment`, re-read only when `read-revisions` reports a new equipment token |

`read-actors` returns the nearest `MAX_READ_ACTORS` (16) actors within 128 blocks of the
local feet, and `read-actors-limited` the nearest 1 to `MAX_OBSERVED_ACTORS` (64), nearest
first among the kinds the mod's grants admit. The client observes the 64 nearest actors of
each kind, so an entities-only mod reads at least as many mobs as `read-mobs` gave.

## Trusted packet mods

`CINNABAR_PACKET_MOD` selects a packet mod on its own; the `packets` grant exposes
session packets and pack insertion through the private core relay. A component with
ordinary callbacks too runs both under one registration; `CINNABAR_PACKET_MOD` runs
only its packet callbacks. Grant changes
revoke current authority; reload selects the next session's source. Optional
`CINNABAR_PACKET_MOD_WASI=1` adds clocks, randomness and captured output, never
files or network. See [packet WIT](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/extension.wit) for callbacks.

Native-frame guests must be rebuilt with the current SDK, including guests using
only the legacy `frame` callback. The version-one JSON payload now includes look,
movement and elapsed-time fields; older strict decoders reject these added fields
even though the version number is unchanged.

### Movement input

With the `movement` grant, `set_movement_input` replaces the walking axes a mod
supplies, for input remapping and assisted controls. An axis left as `None` keeps
the player's own input. Its buttons hold their controls as if bound, so the
player's toggle sprint, toggle sneak and always-sprint modes still apply. Supplied
axes must be finite and within -1..1. The earliest active mod supplying an override
owns all of it for that frame, including the axes it leaves to the player.

`read_movement_input` returns admitted walking axes and jump, sneak and sprint holds
before mod output is applied. It is deprecated: leave an axis as `None` instead of
reading it to supply it again. Components built when both axes were required still
load. Rebuilding one needs `MovementOverride` with each axis wrapped in `Some`.

The host preserves camera direction. Supplying the forward axis lets sprint apply in
any direction; otherwise sprint needs ordinary forward input. Hunger, item-use,
collision, input locks and server authority remain in force. The override only
operates while focused gameplay owns walking input; passing `None`, omitting renewal or unloading restores ordinary controls. Older
hosts cannot load components importing these operations.

## Explicit panel ownership

Panel visibility belongs to the mod. Read physical keys with controls authority,
choose your own opening and closing policy, and call `panel.open`, `panel.close`
or `panel.toggle`. Open and close are idempotent; toggle flips the latest requested
state, including earlier calls in the same callback. The host handles no opening
shortcut. The removed `toggle_key` panel field is rejected instead of silently ignored;
remove it and rebuild mods against the explicit visibility imports.
The most recent explicit opener owns input and closes every other mod panel.
Escape dismissal (unless `capture_key`) and native text editing remain standard UI
navigation. Packet reactors use [panel and input imports](packet-panels.md).

This behavior change retires earlier supported mod API revisions from update
eligibility. Manual installation still admits compatible binaries; revision-update
metadata on the official mod and signed marketplace release statements must name a supported revision. The WIT
package remains `cinnabar:extension@0.1.0` because these existing component function
signatures have not changed. Server-experience client parts use the separate
`cinnabar:extension/server-bundle@0.1.0` world and do not import the personal-mod panel interface, so this change
does not alter their bundle contract.

`camera.set-perspective` selects first person, third-person back or third-person
front for a successful focused gameplay frame under the camera grant. Renew the
request each frame while needed. Omission, menus, focus loss, callback failure and
unload restore the player's own perspective; cycling the player's perspective
while overridden still updates the choice restored afterwards.
`camera.read-perspective` reports that choice under the camera grant, so a mod can
notice the player cycling it, by any binding or device, while its override hides it.

`camera.set-view-yaw-offset` adds a world-up heading offset in -180..180 degrees
to the presented camera for a successful focused gameplay frame. The camera grant
is required. The eye position, player look, movement and interaction direction are
unchanged. Off-axis views hide the body-aligned first-person hand; body visibility
follows the chosen perspective. Use `camera.set-perspective(first-person)` when a
view should stay at the eye with the local body hidden. Omission, neutral zero,
menus, focus loss, traps and unload restore the aligned view.

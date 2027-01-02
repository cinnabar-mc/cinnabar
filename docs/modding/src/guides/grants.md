# Grants

Every capability beyond the ungated basics is off until the player grants it. A personal mod with no grants can still run `init` and `frame`, set a HUD label, read the demo action, exchange cues, and read its own remaining fuel and the [server policy](how-mods-run.md#server-policy). Gated imports check their grants, but denial is not always an error: some reads return none or an empty list. Others return an error such as `"clock capability denied"`. A personal mod can load with fewer grants than it requested and handle those denials.

## How a grant is given

The flow is the player's, not the mod's:

1. When you import a component in Settings → Mods, the client shows the permissions the mod requests. The player reviews them and enables the mod.
2. A component may declare what it wants in a top-level `cinnabar:grants` custom section containing a `ModGrants` JSON object. The declaration requests; it grants nothing by itself. A personal component with no declaration has no declared requests.
3. The player can revoke individual grants, or all of them, at any time in Settings. Permission changes reload that mod, so it restarts under the new grants.

Some capabilities are marked sensitive in the permission list because they can change combat, movement, gameplay input or the world, read what the player sends, or write files outside the client: `camera`, `act`, `item_use`, `interaction`, `packets`, `controls`, `movement`, `commands`, `chat`, `files`, `keys`, `inventory` and `local_terrain_load`. Expect players to read those twice.

Server consent does not control personal-mod grants. A personal mod runs under its player's grants in local and remote worlds alike. A server can stop a mod on its connection through its [policy](how-mods-run.md#server-policy), but it can never add, remove or change a grant. Paired mods are different: the server offers the client part, and its permissions are declared in the project — see [Paired mods](paired-mods.md).

### Declaring the request

The section payload is UTF-8 JSON, for example `{"environment":true,"settings":true}`; omitted fields default to denied. It must be at most 16 KiB, use known `ModGrants` fields, and occur only once at the top level of the final component. A section nested in the core module is not a component declaration.

There is currently no author-facing embedding command in `mod-host pack` or `cinnabar-cxb`, and the personal examples do not embed this section. You must add it to the finished component with your own WebAssembly section tooling; `pack` alone does not create it. The six retained-drawing grants (`world_draw`, `entity_observe`, `entity_highlight`, `render_through_walls`, `render_material`, `render_post`) require both the component's explicit request and the player's grant. Packages, in a directory or embedded in a single file, declare their requests for package permissions in `mod.toml` instead. Packet modules without a section have an inferred request for `packets` and their detected native capabilities, including WASI when needed.

## The capabilities

Grant names below are the `ModGrants` field names; the label is what the permission controls show.

| Grant | Label | Admits |
| --- | --- | --- |
| `player_state` | Player status | The `facts` interface and all `player-state` reads except actor and player-head reads. Includes active HUD texts, boss bars and original server form content. |
| `clock` | Clock | `clock.read-local-time` |
| `environment` | Environment | Visual time and weather overrides, local fog suppression, hidden effect visuals, local menu branding |
| `fullbright` | Fullbright | `environment.set-fullbright`, separately from `environment` |
| `players` | Player poses | Player body bones (including your own in third person), remote player rows, equipment and visible effects, player-head images and availability with `hud` or `controls`; `gameplay.read-frame`, `gameplay.read-camera` and `gameplay.read-projection`; per-actor presentation rows for players |
| `entities` | Entities | Non-player bodies, bones, equipment and visible effects; per-actor presentation rows for other actors |
| `hud` | HUD | HUD surfaces, [vanilla HUD visibility and bounds](presentation.md#vanilla-hud-elements), nametag style and rules, display names, annotation policy, actor tints, tooltip lines, chat actions, dropped-item sizes, the GUI scale |
| `audio` | Sound | Observe and cancel playback with `handle-sound` and request one-shot sounds with `gameplay.play-sound` |
| `controls` | Controls | Physical keyboard and mouse button state, reservations, binding reads and edits, text input, touch buttons, the panel, chat-action clicks, [clipboard writes on a panel press or field submission](input.md#copying-text) |
| `camera` | Camera rotation | Camera rotation, rigs, view tilt and scale, local hand motion, teleport handlers |
| `interaction` | Attack reach | Bounded attack reach, held-attack press pulses and ordinary crosshair mining holds |
| `item_use` | Item use | Press pulses while the player holds use |
| `act` | Act without input | Authority to use items, attack, place blocks and send chat while the player presses nothing. Currently exposes only [one use tap](input.md#use-without-physical-input). |
| `movement` | Movement | Movement snapshots, jump pulses, movement intents and control modes |
| `commands` | Commands | Requesting the named commands only; the list is part of the grant |
| `chat` | Chat | [Chat handlers](presentation.md#outgoing-chat): read and stop the messages and commands the player sends, and read, rewrite and hide [received chat](presentation.md#incoming-chat), including whispers and command output |
| `settings` | Settings file | The companion settings file and private byte documents in [Settings and storage](settings-and-storage.md) |
| `files` | Output folders | Writing files in new folders the player names with the listed commands; the list is part of the grant. See [Settings and storage](settings-and-storage.md#output-folders) |
| `render` | Rendering | Post-process passes and world primitives |
| `render_depth` | Scene depth | Lets render passes read scene depth |
| `world_draw` | World drawing | Retained world geometry |
| `entity_observe` | Entity observation | Session-authorized actor observations for drawing |
| `entity_highlight` | Entity highlights | Drawing attached to authorized actors and masks of the first-person hand and held item |
| `render_through_walls` | Through walls | Elevated drawing and protected world observations |
| `render_material` | Drawing materials | Procedural drawing materials |
| `render_post` | Post effects | Scene post effects over retained drawing and masks |
| `terrain` | Terrain | All loaded terrain: `terrain.read-region`, `terrain.read-region-light`, `terrain.read-block-changes` and `terrain.find-blocks` near the player, `terrain.list-columns` and `terrain.read-column` at any distance with biomes and block entities; `gameplay.read-frame`, `gameplay.read-camera` and `gameplay.read-projection` |
| `local_terrain` | Local server terrain | `local-terrain.read-region`, whose [script pack](../appendix/local-terrain.md) joins local worlds opened while a mod holds the grant |
| `local_terrain_load` | Local chunk simulation | Lets those reads load and tick the chunks they cover, in addition to `local_terrain` |
| `screen` | Screens | Visible container slots and their bounds, plus a `player-mod` package's overlay and view beside container screens |
| `items` | Items | Reading the session's items (`player-mod` packages) |
| `recipes` | Recipes | Reading the session's recipes (`player-mod` packages) |
| `keys` | Keys | Delivering a package's declared keys |
| `inventory` | Inventory requests | Hotbar selection during focused gameplay, offhand exchanges, creative takes and recipe fills |
| `block_highlights` | Block highlights | A packet mod's full-block highlights in its render frame |
| `packets` | Session packets | Reading, changing and dropping every session packet, in a packet mod or an ordinary mod's packet callbacks |
| `wasi` | WASI runtime | WASI clocks, randomness and captured output for a packet mod; never files or network |

The [facts](../reference/facts.md), [player-state](../reference/player-state.md) and other reference pages name the grant each function checks.

## Requesting only what you need

Ask for the smallest set that implements your feature, for three practical reasons. The player sees the list before enabling your mod, and a short list is easier to accept. Sensitive grants get extra scrutiny. And every grant is a promise your code has to keep: with `commands`, for example, the grant covers only the command names it lists (`MAX_COMMAND_GRANTS` is 8 names, each at most `MAX_COMMAND_BYTES` bytes), so declare the exact names you send.

Handle denial as a normal case. The time-changer example shows the pattern: it attempts the override, and on `Err` it publishes a "denied" label and keeps its previous state instead of trapping.

```rust
use mod_api::bindings::cinnabar::extension::environment;

let ticks = Some(6_000);
match environment::set_time_override(ticks) {
    Ok(()) => { /* update the label, keep the new mode */ }
    Err(_) => { /* tell the player, keep the old mode */ }
}
```

From `examples/mods/time-changer/src/lib.rs`, shortened. A denied import is information, not a failure of your mod.

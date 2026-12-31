# World and player

These interfaces expose the `player-state` observations, the `facts` tables, the `clock`, the local `environment` overrides, and `events`, the cue channel between mods. Player-state observations are read-only and session-bound. Unknown facts remain absent: some fields use an `option`, inventory slots have a `known` flag, and unavailable lists can be empty.

## Player state

Most `player-state` reads need the `player_state` grant; actor reads need `players` or `entities`. Many observation records carry a `session` and `dimension`, but some reads return bare values, and chat, sidebar and world-time records do not carry both fields. Use `read_world` to track your current session and dimension, and compare session-scoped values only within one session.

| Read | Returns |
| --- | --- |
| `read_snapshot` | The presented inventory (exactly 36 slots, hotbar first), armour (4 slots), offhand, selected slot, and visible effects sorted by effect id |
| `read_revision`, `read_revisions`, `read_equipment`, `read_effects` | Exact content tokens, and the equipment/effects halves separately, so effect ticks do not invalidate equipment |
| `read_equipment_details` | The custom name and enchantments of each stack in the snapshot's inventory, armour and offhand cells |
| `read_world` | Session-fenced feet position, alive state, the stable world identity and the local player's runtime id |
| `read_motion` | Yaw and pitch (YXZ degrees, yaw left, pitch up), velocity in blocks per tick, on-ground |
| `read_vitals` | Hunger, maximum hunger and saturation as attribute points, and the held item's server food definition |
| `read_attributes` | Current actor attribute rows sorted by server name, with current value, minimum, maximum and optional default |
| `read_abilities` | Known game mode and names of active abilities |
| `read_movement_states` | Current physics mode and independent sneak, sprint, water and fire states |
| `read_actors`, `read_actors_limited` | The nearest 16 (`MAX_READ_ACTORS`) actors within 128 blocks; the limited form reads the nearest 1 to 64 (`MAX_OBSERVED_ACTORS`) and adds each actor's maximum health and unique ID |
| `read_actor_bones` | Each requested body’s named bone pivots and axes in the last presented frame |
| `read_player_heads` | One boolean per runtime ID indicating whether a [surface image](../appendix/personal-mods.md#player-heads) is available. Requires `players` and either `hud` or `controls`. |
| `read_actor_lives` | Per runtime id, the actor's current `life` and whether it is dead; at most `MAX_ACTOR_LIFE_READS` (64) ids |
| `read_actor_equipment` | Main hand, offhand, helmet, chestplate, leggings, boots and body per ID. Each slot distinguishes unknown from known empty. |
| `read_actor_effects` | Visible effect IDs and ambient flags per ID. Missing metadata gives none, an explicit clear gives an empty list. |
| `read_combat`, `read_combat_lives` | Retained combat events — `attack-admitted`, `hurt`, `death`, `totem` — at most 4 events per `read_combat`; `read_combat_lives` takes up to `MAX_COMBAT_LIFE_READS` (64) event sequences and returns the actor life at each |
| `read_chat` | Newest 32 retained received messages, filtered by sequence, at most 4 per read, each text at most 256 bytes |
| `read_world_time` | The server world clock: absolute ticks last set, advanced 20 per second while the daylight cycle runs, 24,000 per day |
| `read_sidebar` | The resolved sidebar title and ordered rows, when the server has one |
| `read_ping` | Measured upstream round-trip milliseconds |
| `read_fps` | Measured completed client frames per real second, never the configured limit |

Players among actors need the `players` grant, other actors need `entities`; rows you cannot see are filtered before the requested prefix is taken. The three actor ID reads each accept up to `MAX_ACTOR_LIFE_READS` IDs and return one optional result per requested runtime id, including actors beyond the nearby-actor limit. Equipment and visible effects are for remote actors only. The `player-mod` event callbacks can make these three reads too. A suspended callback keeps the rows from the frame in which it started. `read_snapshot` and its revision family are available while a screen owns input, because they carry no camera, interaction or packet authority. All these imports share an allowance of 8 reads (`MAX_PLAYER_STATE_READS` in `mod-api`), including denied calls; a ninth traps the callback. The host renews it with the frame lifecycle, so event callbacks between resets share that allowance too. Prefer the narrow read: check `read_revisions` and only re-read equipment when its token moved, instead of pulling a full snapshot every frame.

`read_equipment_details` has the same cells in the same order as `read_equipment`, with none for a plain, empty or unknown cell. `custom_name` is the raw name, with its formatting codes. `enchantments` holds numeric Bedrock IDs and levels; an empty list still makes the item glint. The revision tokens cover only the equipment itself, so read both in the same callback when a token moves, and read the details again if you must notice a stack replaced by one that differs only in its name or enchantments.

`read_attributes`, `read_abilities` and `read_movement_states` work while a menu owns input. Each result includes the session and dimension and is absent outside that live world. Attribute values come from spawn and attribute updates. `SetHealth` also updates `minecraft:health`, clamped to the actor’s range. If no range was supplied, the client’s initial player health uses 0 through 20 and leaves the default value absent. Missing rows stay absent, including experience level and progress when only one arrived.

Game modes are `survival`, `creative`, `adventure` and `spectator`. Ability names include `build`, `mine`, `doors-and-switches`, `open-containers`, `attack-players`, `attack-mobs`, `operator-commands`, `teleport`, `invulnerable`, `flying`, `may-fly`, `instant-build`, `lightning`, `muted`, `world-builder`, `no-clip` and `privileged-builder`. The client applies its mode and layer rules. Before the server sends ability layers, only abilities the game mode itself assigns are listed, so `build` and `mine` stay absent until the server grants them. A missing name can mean inactive or unknown.

Movement reports the simulated mode (`walking`, `swimming`, `crawling`, `gliding`, `flying` or `riding`) when available, plus `sneaking` and `sprinting` from the last completed tick, and `in-water` and `on-fire` when active. For example, permission to fly and current flight are separate observations.

Two cautions belong in your head while reading combat events. `attack-admitted` is outbound intent, not server confirmation — it records that the client admitted your attack. And `hurt` carries no attacker attribution. A life value changes whenever an actor spawns again or dies; death events carry the life after the death, which is how you tell one life of a runtime id from the next.

## Body poses

Pass runtime IDs and a list of exact, case-sensitive model bone names to `player-state.read-actor-bones`. An empty name list selects the whole model. Results follow the IDs, including repeats. Each available body returns matching bones once in model order. Unknown names match nothing. While a player performs an emote, the drawn model can have extra joints with their own names. A parent keeps its model name even when filtered out. Roots have no parent.

A pose comes from the last published main-pass body, the frame that `gameplay.read-camera` describes when available in the same invocation. Both stay frozen across suspension. The pivot is a world position in blocks. Subtract the camera position in double precision before converting to single precision. The three axes are the columns of the drawn linear transform, including animation, rotation and scale. They need not have unit length or be perpendicular.

A player body requires `players`, including your own third-person body. Other bodies require `entities`. With neither grant the call fails. Each unauthorized, unknown, hidden, culled, dead or unloaded body gives none, as does a body without matching model data or whose session, dimension or life has changed. A body whose graphics upload failed also gives none, but the renderer can report a new failure one callback late. Admission means the body was submitted for drawing. A wall may still obscure it, and the skeleton includes joints without visible cubes. Equipment, the first-person hand and actors prepared only for drawing masks are excluded. This read never requests a pose or changes culling. Capture begins with the first actor publication after an authorized component imports the read.

A call accepts up to 64 IDs and 128 names and returns at most 2,048 bones across all results. Input and output list data together may use up to 256 KiB, including UTF-8 strings. Exceeding a limit returns an error. Request fewer IDs or narrow the name list to retry.

## Facts

The `facts` interface answers questions about items and effects from the pinned tables and the installation's food definitions, without a session. It rides on the `player_state` grant but has its own callback allowance: `MAX_FACT_READS` (128) reads per callback, counted apart from player-state reads, and one more traps the callback.

- `read_item(identifier, metadata)` returns the pinned maximum durability, the food definition and the carried potion effects for an item — none when neither table knows the identifier. Tipped arrows report the carried potion's effects; lingering potions report a quarter of the potion's durations. Server item components are not consulted; `read_vitals`' `held_food` reports those.
- `read_foods` returns the installation's food definitions, sorted by identifier, omitting identifiers over `MAX_ITEM_IDENTIFIER_BYTES` and keeping at most `mod_api::facts::MAX_FOOD_ITEMS` entries. It counts as one read, which makes it the cheap way to build a food index in `init`.
- `read_effect(effect_id)` returns an effect's localization key and HUD icon texture name, none for an unknown id.
- `read_invisible_effects` returns the ids of effects a server has hidden: neither their name nor their HUD icon shows anything. A status list should skip the listed effects. Read it every frame you draw them: a pack or language change alters the list without changing the effects or their revision. It returns an error in `init`, before the client has reported the list.
  - A name shows if the client's default font draws part of it, or if a named font of the server's packs has a drawn glyph of its own for part of it. Characters a pack font borrows from the client's font don't count.
  - The list leaves an effect out when it is unsure: a name over 1,024 bytes or an icon file over 4 MiB always counts as visible.
  - It can trail the screen: a font that finishes loading after your frame callback shows in the next frame's list, and a callback suspended across frames keeps the list it started with.

## Clock

`clock::read_local_time` returns `unix_ms` and the local zone's current `utc_offset_seconds`, under the `clock` grant. It is wall-clock time for timestamps and daily resets. Use `read_world_time` to display the server's daylight clock — visual time overrides never apply to it. That clock can pause with the daylight-cycle rule; it is not a simulation-tick counter.

## Environment: local visual overrides

The `environment` interface changes local presentation only, never server state:

- `set_time_override(ticks)` fixes visual time to 0–23999 ticks; none restores the tracked server clock. Needs `environment`.
- `set_weather_override(clear | rain | thunder)` sets the local visual weather target; none restores tracked server weather. Needs `environment`.
- `set_fullbright(enabled)` retains a local lighting override and needs the separate `fullbright` grant. Server light data is unchanged.
- `set_fog_suppression(mediums)` retains the camera mediums whose distance fog the view skips: `air`, `water`, `lava` and `powder-snow`. The empty set restores native fog. Needs `environment`. `air` covers every dimension, so a mod that clears only Nether fog reads the dimension and sets it there. Requests from loaded mods combine; no mod owns fog as one owns time and weather. Blindness and darkness bring native fog back while their visuals apply. Server boss fog and the screen overlays in water and lava stay.
- `set_hidden_visuals(names)` replaces your mod's set under the `environment` grant. Choose `nausea` for distortion outside portals, `blindness` or `darkness` for their sky, fog and lighting changes, and `night-vision` for brightening. Portals retain their own distortion and texture. Hiding both fog restrictions leaves ordinary fog settings and suppression in control.
- The same list accepts `movement-speed-fov`. It skips the whole speed term, including sprinting and slowness. The camera receives an effective speed, so it cannot separate a speed effect from other speed changes. Flying, bow draw and spyglass zoom still apply.

These requests leave the effects, icons and movement intact. A finger on the world keeps the aim it would have with nothing hidden, so while a visual that changes the projection is hidden, a touch away from the center can hit slightly beside what is drawn under it. Hidden visual sets combine across mods. Send an empty list to clear yours. An unknown name or a list exceeding [the limits](../reference/limits.md#environment) rejects the whole replacement. Successful changes last until replaced, the mod stops or loses permission, or the world or dimension changes.

`examples/mods/time-changer` is a complete tour of the time override.

## Events between mods

The `events` interface is a cue channel shared by loaded mods; it carries no authority and needs no grant. `events::emit(name, values)` publishes a named cue with up to `MAX_CUE_VALUES` (8) finite floats after a successful frame. Names contain lowercase ASCII letters, digits, `.`, `_` and `-`. `events::poll` returns the cues committed last frame by all loaded personal mods, including your own — the same bounded list for every call in a callback, at most `MAX_INCOMING_CUES` (64).

| Limit | Value | Constant |
| --- | --- | --- |
| Cues emitted per frame | 16 | `MAX_CUES_PER_FRAME` |
| Bytes in a cue name | 32 | `MAX_CUE_NAME_BYTES` |
| Values per cue | 8 | `MAX_CUE_VALUES` |
| Incoming cues per callback | 64 | `MAX_INCOMING_CUES` |

Cues are how co-operating mods coordinate — one mod detects, another displays — without either holding a grant over the other. Names are a shared namespace, so prefix them with your mod's name.

See the [player-state](../reference/player-state.md), [facts](../reference/facts.md), [clock](../reference/clock.md), [environment](../reference/environment.md) and [events](../reference/events.md) reference pages for exact record fields.

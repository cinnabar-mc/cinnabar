# Cinnabar roadmap

Priorities, phases and release criteria. Live gaps and acceptance evidence are in the
[domain ledgers](#domain-ledgers), change history in the [release notes](../CHANGELOG.md), and code
ownership in the [workspace map](architecture/workspace.md).

**Routine PRs edit only the owning `docs/evidence/gates/<domain>.toml`: add the gaps they leave, delete those they close.**
**Edit this file only when priorities, phases or release scope change.**

## Current priorities

1. Resolve confirmed terrain, actor, movement and UI gaps with version-matched evidence.
2. Qualify frame pacing, streaming, joining and retained memory on the reference hardware.
3. Verify complete session and input paths across supported platforms.
4. Simplify existing subsystem ownership without adding unnecessary crates or adapter layers.

## Domain ledgers

| Ledger | Covers |
| --- | --- |
| [networking](evidence/gates/networking.toml) | Accounts, transports, joins, services and server packs |
| [world](evidence/gates/world.toml) | Terrain, blocks, block entities and chunk streaming |
| [rendering](evidence/gates/rendering.toml) | Atmosphere, materials, particles, frame pacing and shader packs |
| [actors](evidence/gates/actors.toml) | Rigs, live actors, items and cosmetics |
| [movement](evidence/gates/movement.toml) | Movement, camera, touch and vehicles |
| [gameplay](evidence/gates/gameplay.toml) | Placement, combat, mining and inventory |
| [ui](evidence/gates/ui.toml) | JSON-UI, HUD, chat, forms, menus and settings |
| [audio](evidence/gates/audio.toml) | Playback, routing and timing |
| [mod-api](evidence/gates/mod-api.toml) | Mod host, mod presentation and server experiences |
| [platform](evidence/gates/platform.toml) | Platforms, local worlds, packaging and ownership |

Each `[[gap]]` is one missing behavior or piece of evidence:

- `id`: `<domain>-<slug>` in `a-z`, `0-9` and `-`, unique across the ledgers.
- `kind`: `defect` (missing or wrong), `provisional` (our own approximation or bound), `unverified`
  (no matching retail comparison or acceptance run) or `unmeasured` (no hardware capture).
- `gate`: the phase requirement it keeps open, if any.
- `paths`: the existing files that own it.
- `summary` and `closes_when`: one sentence each. Detailed behavior belongs with its code or
  reference docs.

Each `[[gate]]` is a phase requirement; `[[gate.area]]` covers part of the gate above it, and
`[[area]]` advances none. `built` names what exists, `open` what is missing, and an absent field
means no evidence is recorded. `tests` lists coverage, not a fresh run; "unrun" marks tests never
run when recorded. A gate is `complete` only with every evidence field, no open item and no gap. A
merged PR, passing unit test or refactor alone closes no parity or performance gate.

The architecture check validates every ledger, requires the links above to match the files and
each requirement ID once in its phase below, and caps this file's size.

## Phase 0: End-to-end acceptance

A sustained streamed-world run: join, move at speed, break and place blocks, classify every decode
error, and meet the [live-testing budgets](agents/live-testing.md).

## Phase 1: Core service

The Go core owns authentication, encryption and upstream transports; Rust owns client behavior.
Changes keep protocol conformance, bounded framing and lifecycle coverage for the
[pinned target](../assets/bedrock-target.json).

## Phase 2: World rendering

- `P2.5-NATIVE-BIOME`: biome palettes and tint match native output ([world](evidence/gates/world.toml)).
- `P2-CHUNK-PUBLICATION`: publication, streaming and remesh meet budget ([world](evidence/gates/world.toml)).
- `P2.7-ATMOSPHERE`: lighting, sky, fog, weather and clouds ([rendering](evidence/gates/rendering.toml)).

## Phase 3: Movement and the local player

- `P3-MOVEMENT`: movement, collision, prediction and correction on live servers ([movement](evidence/gates/movement.toml)).
- `P3.4-INPUT-CAMERA`: semantic input, camera and every device, touch included ([movement](evidence/gates/movement.toml)).

## Phase 4: Entities and equipment

- `P4.3-RIGS`: assets, Molang, controllers, poses and skeletal rendering ([actors](evidence/gates/actors.toml)).
- `P4.4-LIVE-ACTOR`: spawn, movement, rotation and teleport ground contact ([actors](evidence/gates/actors.toml)).
- `P4.5-ITEM-ACTIONS`: held and dropped items, actions and viewmodels ([actors](evidence/gates/actors.toml)).

## Phase 5: Interaction, inventory and UI

- `P5.1-UI`: pack-driven UI, text, scaling, focus and every input device ([ui](evidence/gates/ui.toml)).
- `P5.2-HUD`: titles, action bar, toasts and status HUD ([ui](evidence/gates/ui.toml)).
- `P5.3-CHAT`: history, completion, editing and session routing ([ui](evidence/gates/ui.toml)).
- `P5.4-SCOREBOARD`: objectives, scores and boss bars ([ui](evidence/gates/ui.toml)).
- `P5.5-INTERACTION-COMBAT-INVENTORY`: targeting, mining, placement, combat and containers ([gameplay](evidence/gates/gameplay.toml)).
- `P5.6-FORMS`: form navigation, validation, responses and layout ([ui](evidence/gates/ui.toml)).
- `P5.7-PARITY-PERF`: combined screens and frame work on supported devices ([rendering](evidence/gates/rendering.toml)).
- `P5.8-SETTINGS`: menus, controls, video and persistence ([ui](evidence/gates/ui.toml)).

## Phase 6: Online product surface

Authenticated server, Realm and friend-world joins, transfers, reconnects, account switching,
presence, invites, required packs and cosmetics, keeping transport and session identity.

## Phase 7: Local worlds

Creation, offline play, reload, import, persistence and teardown on every supported platform. All
player worlds use BDS; see [local worlds](local-worlds.md).

## Phase 8: Audio, polish and packaging

Audio, clean install, first run, update and recovery, crash diagnostics and platform packaging.

## Release criteria

Qualification starts from a clean install and covers sign-in, a server, a Realm and a friend's
world; survival movement, building, mining, containers and crafting; chat and forms; resource packs;
and an offline local world followed by a reload. Required platform, parity and performance evidence
must be complete for the claimed release scope. Keep hidden-window pixel coverage separate from
displayed-frame pacing and OS input evidence. CI checks deterministic work: bounded queues,
invalidation, stale-work rejection, retained memory, allocations and uploads.

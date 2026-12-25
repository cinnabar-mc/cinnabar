# Local terrain reads

[Personal mods](personal-mods.md) with the default-denied `terrain` grant can call
`terrain.read-region`, `terrain.read-region-light` and `terrain.find-blocks` and read local pose from
`gameplay.read-frame` and `gameplay.read-camera`. Actor reads
need their own grants. Screens suspend reads. Limits are `MAX_TERRAIN_*` in
[`mod-api`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/lib.rs).

## Query lifecycle

A region has an inclusive minimum and exclusive maximum. Block queries can request
collision geometry, selection geometry, both or neither. Extents and distance from the player's feet
must fit the SDK limits. Errors are `denied`, `unavailable`, `invalid-query`,
`out-of-range`, `budget-exhausted` or `limit-exceeded`.

Queries read in a callback replace its subscriptions. Deferred/skipped callbacks
retain them. New queries first return `pending`; the client refreshes subscriptions
before callbacks. Pass the previous stamp as `after` to receive `unchanged(stamp)`
without copying unchanged terrain. Stamps compare only within the same query,
session, dimension and registry generation.

Subscriptions refresh when their session, dimension, registry or read columns
change. A shared round-robin frame-cell budget defers remaining refreshes as
`pending`. Oversized geometry/metadata/responses return `limit-exceeded`; shrink
the query. Sampling is host work; guest pathfinding and caches still consume the
ordinary frame fuel and should be incremental.

## Light reads

`terrain.read-region-light(query, after)` accepts a `light-query` with `min`, `max`
and at least one of the `sky` and `block` channels. It uses the same limits and
cell order as `read-region`. The two reads count as separate subscriptions.
Keep a stamp for each so a light change alone leaves the block sample unchanged.

In `changed(light-region)`, each requested list (`sky-light` or `block-light`)
holds one byte per cell. Values 0–15 are the last solved levels, including zero
for darkness. Unloaded cells and sections awaiting their first solve read 255.
Unrequested lists are empty. Each entry in `chunks` records the terrain and
light revisions for one column. A new solve can change the light revision
even when no blocks changed.

## Block search

`terrain.find-blocks(identifiers, range, limit)` returns loaded blocks whose
identifier matches one of up to `MAX_FOUND_BLOCK_IDENTIFIERS` namespaced names,
nearest the player's feet first, within `range` blocks (1 to
`MAX_TERRAIN_DISTANCE`), at most `limit` (1 to `MAX_FOUND_BLOCKS`). A search is a
subscription like a region query and shares `MAX_TERRAIN_QUERIES` and the call
budget with them. Mods searching for the same names and range share one scan. A
new search returns no positions; the client then scans loaded terrain
incrementally between frames under a per-frame budget shared by every mod, so
results fill in nearest first. Unloaded terrain is never searched. Mods draw what
they find with world drawing.

## Region layout

| Field | Interpretation |
| --- | --- |
| Cell index | `((x * size-z) + z) * size-y + y`, relative to minimum |
| `loaded[cell / 64]` | Bit `cell % 64` marks known cells; unknown is not air |
| `states[l * cells + cell]` | Palette index at layer `l`; 65535 means no layer |
| `palette` | Runtime ID, identifier, canonical state JSON, tags and available physics; missing facts stay absent |
| `shape-offsets`, `shape-boxes` | Shared block-local boxes; shape 0 is known-empty |
| `overrides` | Per-cell geometry, sorted by slot |
| `chunks` | Every consulted column and its revision, including neighbor geometry reads; none means absent terrain |

A known section without storage is air in layer 0. Geometry may be `fixed`,
`not-requested`, `per-cell` or `unavailable`. Position-dependent shapes include
neighbors, block actors and native offsets. `unavailable` means required facts
are missing. Selection uses the default interaction context. See the
[terrain WIT](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/extension.wit).

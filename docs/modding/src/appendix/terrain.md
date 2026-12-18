# Local terrain reads

[Personal mods](personal-mods.md) with the default-denied `terrain` grant can call
`terrain.read-region` and `terrain.find-blocks` and read local pose from
`gameplay.read-frame` and `gameplay.read-camera`. Actor reads
need their own grants. Screens suspend reads. Limits are `MAX_TERRAIN_*` in
[`mod-api`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/lib.rs).

## Query lifecycle

A query has inclusive minimum, exclusive maximum and requested collision/selection
geometry (either, both or neither) and sky/block light channels (either, both or
neither). Each requested light channel costs one per-cell read. Extents and distance
from the player's feet must fit the SDK limits. Errors are `denied`, `unavailable`,
`invalid-query`, `out-of-range`, `budget-exhausted` or `limit-exceeded`.

Queries read in a callback replace its subscriptions. Deferred/skipped callbacks
retain them. New queries first return `pending`; the client refreshes subscriptions
before callbacks. Pass the previous stamp as `after` to receive `unchanged(stamp)`
without copying unchanged terrain. Stamps compare only within the same query,
session, dimension and registry generation.

Subscriptions refresh when their session, dimension, registry or read columns
change; light-requesting subscriptions also refresh when a consulted column's light
generation changes. A shared round-robin frame-cell budget defers remaining refreshes
as `pending`. Oversized geometry/metadata/responses return `limit-exceeded`; shrink
the query. Sampling is host work; guest pathfinding and caches still consume the
ordinary frame fuel and should be incremental.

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
| `sky-light`, `block-light` | One byte per cell, 0–15, or 255 when not loaded or not solved; empty unless requested |
| `palette` | Runtime ID, identifier, canonical state JSON, tags and available physics; missing facts stay absent |
| `shape-offsets`, `shape-boxes` | Shared block-local boxes; shape 0 is known-empty |
| `overrides` | Per-cell geometry, sorted by slot |
| `chunks` | Every consulted column, its revision and, for light queries, the light generation used; none means absent terrain |

A known section without storage is air in layer 0. Geometry may be `fixed`,
`not-requested`, `per-cell` or `unavailable`. Position-dependent shapes include
neighbors, block actors and native offsets. `unavailable` means required facts
are missing. Selection uses the default interaction context. See the
[terrain WIT](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/extension.wit).

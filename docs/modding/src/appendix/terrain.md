# Terrain reads

[Personal mods](personal-mods.md) with the default-denied `terrain` grant can call
`terrain.read-region`, `terrain.read-region-light`, `terrain.read-block-changes`, `terrain.find-blocks`,
`terrain.list-columns` and `terrain.read-column`, and read local pose from
`gameplay.read-frame` and `gameplay.read-camera`. Actor reads
need their own grants. Region reads and block searches pause behind screens. Column and block-change
reads remain available while connected. Limits are `MAX_TERRAIN_*` in
[`mod-api`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/lib.rs).

## Query lifecycle

A region has an inclusive minimum and exclusive maximum. Block queries can request
collision geometry, selection geometry, both or neither. Extents and distance from the player's feet
must fit the SDK limits. Errors are `denied`, `unavailable`, `invalid-query`,
`out-of-range`, `budget-exhausted` or `limit-exceeded`.

Queries read in a callback replace its subscriptions. Deferred/skipped callbacks
retain them. New block and light samples first return `pending`; the client refreshes subscriptions
before callbacks. Pass the previous stamp as `after` to receive `unchanged(stamp)`
without copying unchanged terrain. Stamps compare only within the same query,
session, dimension and registry generation; those of one [column](#whole-columns)
also compare across its pages.

Subscriptions refresh when their session, dimension, registry or read columns
change. A shared round-robin frame-cell budget defers remaining refreshes as
`pending`. Oversized geometry/metadata/responses return `limit-exceeded`; shrink
the query. Sampling is host work; guest pathfinding and caches still consume the
ordinary frame fuel and should be incremental.

## Block changes

Call `terrain.read-block-changes(min, max)` each frame, including while a screen is open.
The minimum is inclusive and the maximum exclusive. Each axis can span up to
`MAX_TERRAIN_CHANGE_EXTENT` (128) blocks. Every included corner must lie within
`MAX_TERRAIN_DISTANCE` (128) blocks per axis of the block containing the player's feet.
For example, offsets of −64 through +63 fit on all three axes.
Each distinct box shares the four subscription slots and eight call
attempts per callback with the rest of terrain. The first batch is empty with sequence
zero. Watching begins when that frame succeeds. Skipping the call in a successful
frame drops the subscription. A new subscription starts over, including after a
session or dimension change.

The batch names its session and dimension. Each position represents a loaded cell
whose block layers changed in a committed edit. Loading, replacing or unloading a
chunk or section does not count. Local predictions count immediately. A matching
server confirmation adds nothing. A correction that changes the cell counts again.
The same position can occur in multiple edits. Use `read-region` for current state,
which may have changed again or become unavailable.

The sequence counts positions since subscription, including dropped positions.
Repeated reads in one frame return the same batch. Only a successful frame
acknowledges it. If more than `MAX_TERRAIN_CHANGES` (256) positions accumulated,
`overflow` is true and only the newest 256 remain. Refresh the watched area in smaller region reads or use column reads then.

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

## Whole columns

Column reads copy the client's own packed storage instead of sampling cells, so they
suit mods that map, export or analyse everything the server sent. They work at any
distance from the player and keep working while a screen is open. Coordinates are
column coordinates: block coordinates divided by 16, rounded down.

- `terrain.list-columns(area)` lists the held columns of an area of up to
  `MAX_TERRAIN_COLUMN_EXTENT` columns per axis, each with its `revision` and whether it
  is `complete`. Compare revisions with the ones you already handled to find new and
  changed columns; a revision covers blocks, biomes and block entities.
- `terrain.read-column(query, after)` copies the `parts` of one column the query
  selects. Its stamp's revision is the one the list reports, unless the column changed
  since.

Both are subscriptions: the first call returns none or `pending`, and a later frame
delivers the answer. A callback that does not repeat a request drops it, so repeat the
same call every frame until it answers. Then wait before starting the next list rather
than listing every frame. Both kinds share `MAX_TERRAIN_QUERIES` and the call budget with
the other reads. Across all mods, each frame re-samples up to
`MAX_TERRAIN_FRAME_COLUMNS` columns and `MAX_TERRAIN_FRAME_COLUMN_LISTS` lists.

A column the client no longer holds reads as `unavailable`. `limit-exceeded` means the
answer, or the palettes its states are named from, needs more than
`MAX_TERRAIN_COLUMN_BYTES`: select fewer parts, or fewer sections with `min-section` and
`max-section`. The changed columns one callback receives share the same number of bytes.
Past it, `read-column` returns `budget-exhausted`; repeat the read in the next callback.

States and block entities arrive in pages. `MAX_TERRAIN_STATE_BYTES` and
`MAX_TERRAIN_BLOCK_ENTITY_BYTES` are page thresholds, not maximum sizes: a page ends
before it passes its threshold, but its first item may be larger, within
`MAX_TERRAIN_COLUMN_BYTES`. While you have fewer than `state-count` or
`block-entity-count`, read again with `first-state` or `first-block-entity` set to the
number you have. Request each new page with `after` set to none: an earlier page's stamp
returns `unchanged` without the new page's items. A page is empty once no item is left.
Stamps of one column compare across pages, so combine answers only while they are equal,
and start over if the stamp changes.

The client holds up to `MAX_TERRAIN_RETAINED_COLUMN_BYTES` of answers for all mods
together, and equal requests share one. When that is full, answers take turns: one that
already arrived can read as `pending` again before it returns. These byte limits count
strings at twice their UTF-8 length, the most any component string encoding needs.

| Field | Interpretation |
| --- | --- |
| `sections` | Known sections from the bottom up. No layers is air; an absent section is unknown, never air |
| `layers` | Packed runtime IDs, from layer 0 |
| `packed-storage` | Cell `((x * 16) + z) * 16 + y`; each little-endian word holds `32 / bits` palette indices from its low bits up; zero `bits` is uniform |
| `states` | Identifier and canonical state JSON of every runtime ID used, including custom blocks'. Copying these costs guest fuel per name, so cache them per stamp `registry` and request them only for columns with new runtime IDs |
| `biomes` | Numeric biome IDs per section, including sections whose blocks are unknown |
| `block-entities` | World positions, each with its byte count in `block-entity-nbt`: network little-endian NBT packed in the same order. It is the server's data, or only an ID and position for a block entity the client placed and the server has not described |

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

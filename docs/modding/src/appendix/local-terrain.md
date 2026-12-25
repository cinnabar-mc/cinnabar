# Local world terrain

[Personal mods](personal-mods.md) with the default-denied `local_terrain` grant can call
`local-terrain.read-region` to read blocks anywhere in the local world the player has
open, such as the far side of a portal. [`terrain`](terrain.md) reads what the client has
loaded near the player instead. Limits are the constants of
[`mod_api::local_terrain`](../reference/limits.md#local-world-terrain).

## Which worlds answer

Only local worlds on a native dedicated server answer. Remote servers, container and
translated local servers, and servers without the script API read as `unavailable`.

A world gets a small behaviour pack, *Cinnabar local terrain*, when it opens while a
running mod holds the grant. The pack reads blocks and creates the ticking areas described
below, and accepts messages only from the launch that installed it. It leaves the world's
other packs, cheats and experiments alone. A world already open when the player grants the
permission must be reopened.

Revoking the grant, or disabling or losing the last mod that holds it, ends reads at
once and frees the chunks it loaded. The pack leaves the world the next time it opens.

## Reading a region

A query names a dimension, its lowest corner, a size and whether to load chunks. Reading
it subscribes it, and it stays subscribed while it is read at least every second or so.
All mods share `MAX_QUERIES` subscriptions, and equal queries share one.

| Result | Meaning |
| --- | --- |
| `pending` | The first scan has not completed. Slow chunk loading stays `pending`. |
| `changed(region)` | The latest contents. Keep the stamp and pass it as `after`. |
| `unchanged(stamp)` | The contents still match `after`. |
| `unavailable` | The world cannot answer now. Keep reading to notice when it can. |
| `budget-exhausted` | Too many reads this callback, or `MAX_QUERIES` other queries are subscribed. |

Regions are rescanned continuously, a few hundred blocks per server tick across all
queries. A scan can span ticks, so moving structures can appear torn. Stamps compare only
within one query and one opening of the world.

## Region contents

Cell `((x * size-z) + z) * size-y + y` holds a palette index, or 65535 for a block the
server could not read: its chunk is not loaded, it lies outside the world's height, or its
description exceeds a limit. Palette entries hold the block name and its canonical typed
states, which `world-draw` block grids accept. Light, biomes, water layers, block entities
and entities are not included.

## Loading chunks

With `load`, a query also needs the `local_terrain_load` grant. The server then keeps the
region's chunks loaded and ticking, so mobs move, crops grow and redstone runs there. The
ticking area ends with the query and never outlives the server. Leave `load` off to read
only chunks that something else keeps loaded.

The host does not resolve portals or place previews; those choices belong to the mod.

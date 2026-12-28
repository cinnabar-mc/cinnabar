# Entity masks

[Personal mods](personal-mods.md) use `cinnabar:world-draw/masks@0.2.0` to retain
actor and first-person selections across successful callbacks. User grants apply in local and
remote worlds. Server grants do not authorize this interface.

| Operation | Required grants/behavior |
| --- | --- |
| `create(test)` | `entity_highlight`; scene-depth-tested coverage |
| `create(always)` | Also `render_through_walls` |
| `entity` | `entity_observe`; resolves an authorized runtime ID without exposing pose/mesh data. Without `render_through_walls`, only actors `observe-entities` reports resolve; others return `stale-handle` |
| `select` | Atomically replaces the actor list only |
| `set-subjects` | Replaces the named subjects only, with `entity_highlight` |
| `set-style` | Host outline/glow; no arbitrary shader permission |
| `register-effect` | Also `render_post`; binds only this owner's explicit live masks |
| `remove` | Releases the mask; remove referencing render passes first or get `in-use` |

## First-person coverage

Call `set-subjects(mask, ["first-person-hand", "first-person-item"])` for both
arms and their held items. Pass either name alone to isolate it, or an empty
list to clear both. The list accepts up to two names of at most 32 UTF-8 bytes
each. Duplicates have no extra effect. An unknown name rejects the whole change.
No actor lookup or `entity_observe` grant is needed for these subjects.

The native first-person pass draws over the world with its own depth. Both
depth policies follow that pass, so a wall never clips an arm and an opaque
held item can hide part of it. Pack player layers follow the hand and held
models follow the item. A frame without that native draw contributes nothing,
including when a shader pack replaces it. In third person, select the player's
body as an actor. Actor positioning and depth policy apply only to the actor
part of a mixed mask.

A translucent pack model hides the hand by as much as its material's blend does.
One that only adds light keeps the hand below it and covers as much as it glows.

The first mask that names a subject compiles the pipelines for both, so its
coverage can start a few frames late, as it can when a new pack material appears.
After that, changing the names leaves no gap. To be ready for a short
effect, name a subject beforehand on a mask without a style.

The renderer combines the two silhouettes before styles and post effects. While
only the actors or only the first-person part of a mixed mask can draw, the mask
covers that part.
Its per-mask vertex limit includes the whole first-person draw, even unselected
parts that can occlude the selection. A frame over budget skips the mask.

## Ownership and appearance

Each component owns its handles and quota. Foreign, removed and replaced actors
return `stale-handle`. Session changes, transfers, reloads, traps and revocation
clear masks. Numeric bounds live in [`mod_api::drawing`](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/src/drawing.rs).

Coverage is the union of admitted body/equipment draws, preserving alpha cutouts
and blended-material alpha. Shared edges have no internal boundary. Missing
pipelines, artwork or geometry fail closed. No unadmitted attachment is enumerated.
Exceeding the aggregate attachment budget disables masks for that frame.
While an active mod holds `entity_highlight`, the player's Entity Distance setting
limits only dropped items, so actors stay drawn and selectable at the full distance.

Style colours are sRGB `[0, 1]`, including alpha; radii are physical pixels.
Alpha zero disables a layer; `none` removes style. One mask gives intersecting
actors one exterior outline; use separate masks for different colours. Identical
permitted unions share coverage and blur work. Failed glow allocation retains the
crisp outline. Composition follows grading/post effects and precedes UI; it is
independent of world HDR emission and bloom.

Effects read declared selections with `mask(index, uv)`; undeclared indices read
zero. Missing coverage skips the whole effect. No graphics resources or global
entity-ID buffer are exposed. See the [WIT](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-api/wit/deps/world-draw/drawing.wit)
and [host checks](https://github.com/cinnabar-mc/cinnabar/blob/main/crates/mod-host/src/masks.rs).

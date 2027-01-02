# Presentation

The `presentation` interface restyles native presentation: how nametags read, what clings to actors, how items describe themselves, how large and how posed dropped items draw, how large the interface draws, and which chat text is clickable. It needs the `hud` grant, and per-actor rows need more: a row for a player needs the `players` grant, a row for any other actor — including a dropped-item pose — needs `entities`. Nametag and tint rules need only `hud` unless they name an actor by runtime id. Rows your grants do not admit never apply.

Every successful call but `set_gui_scale` is retained: it replaces your mod's previous value of that kind once the callback succeeds, and stays until you replace it, clear it, or the mod is unloaded or quarantined. A dimension transfer also clears these world-scoped policies. A callback may make at most 8 presentation calls; one more traps it.

```rust
use mod_api::bindings::cinnabar::extension::presentation::{
    self, Annotation, AnnotationPosition, TextSpan,
};
```

Types below are the generated Rust names for the WIT records in the [presentation reference](../reference/presentation.md).

## Vanilla HUD elements

With the `hud` grant, call `hud.read-named-elements` with a list of names. Each row reports
whether vanilla drew that element in the last frame and its bounds in GUI units from the
HUD root's top left. Rows follow request order, including repeats. A row can have no bounds
when there was no layout or artwork to measure.

Use these exact names:

- `crosshair`, `status-effects`, `sidebar`, `hunger`, `position`
- `health`, `armor`, `air-bubbles`, `experience` (bar and level), `mount-health`
- `hotbar` (including the offhand slot), `selected-item-name`, `paper-doll`
- `item-tooltips` (inventory item hover text, including a pack's own), `boss-bars`, `title` (including subtitle), `actionbar`, `touch-controls`

`hud.set-hidden-element-names` replaces your named set when the callback succeeds.
Pass an empty list to clear it. It combines with `hud.set-hidden-elements` and with
other granted requests. Both sets survive dimension changes and clear on a new connection,
unload, quarantine or revocation.
Both named calls reject the entire list for an unknown name or a [limit](../reference/limits.md)
violation. Both consume the shared import write budget. Exceeding that budget traps the callback.

Hiding leaves vanilla visibility readable. The first five names follow the enum elements'
[layout rules](../reference/hud.md), except that `crosshair` covers everything its overlay
painted, including a pack's image. For the additional names, bounds cover the clipped
artwork before hiding. A pack that replaces a control with unrelated artwork can put that
artwork outside the named element. Hidden gameplay touch controls lose their touch regions,
including the look surface, and let go of fingers already on them. Mod buttons and the layout editor stay available. Hiding the
hotbar alone leaves slot selection active.

## Reading the server display

With `player_state`, call `player-state.read-display-revision` once per callback and skip the following reads while the token is unchanged. Discard cached rows when it returns none. The token covers all three reads and changes across sessions and dimensions. Menus leave these reads available in a live world, and screen event callbacks can make them too. The four functions share `MAX_DISPLAY_READS` calls per callback. Exceeding the limit traps the callback.

- `read-display-texts` returns resolved, nonempty rows while the HUD shows them. A pack can keep a text past its default timer or fade it sooner, and the row follows. A replaced text stays while the pack still draws it, until the HUD draws the new one. Popups end when the selected hotbar item changes, and spectators have none. The kinds are `title`, `subtitle`, `actionbar`, `tip`, `popup` and `jukebox-popup`. Text over `MAX_DISPLAY_TEXT_BYTES` is cut to a UTF-8 prefix.
- `read-boss-bars` returns the bars the HUD draws, at most `MAX_DISPLAY_BARS`, in first-show order. Each has a signed target entity ID, title, progress, color and overlay. Colors are `pink`, `blue`, `red`, `green`, `yellow`, `purple`, `rebecca-purple` and `white`. Overlays are `progress`, `notched-6`, `notched-10`, `notched-12` and `notched-20`.
- `read-open-form` returns none or the active form's session, ID, revision and original request JSON. For NPC dialogue this is the action JSON. Check `truncated` before parsing. The UTF-8 prefix fits `MAX_OPEN_FORM_BYTES`. A form can remain visible briefly after submission. This read exposes no edited answers and sends no response.

## Nametag style

`set_nametag_style` takes an optional `nametag-style`; none releases your mod's style so the next mod's style, or native nametags, can apply. The style covers how every tag looks: `opacity` from 0 to 1, `scale` from 0.5 to 3, `border_width` from 0 to 8, `shadow`, and optional `rgba` colours for text, your own text, border and background. Present text colours replace the native ones; annotation spans keep their own colours.

## Nametag visibility

`set_nametag_rules` decides which tags draw, for every actor a rule covers. Each `nametag-rule` has an `actor-selector` — `all`, `players` (the local player included), `non-players`, `local-player`, `riding` (actors riding another actor) or `actor` with one nonzero runtime id — an optional `hud_hidden` condition (true: only while the player hides the HUD; false: only while it shows), and a `nametag-visibility`:

- `native`: as the client draws it; the local player's own tag shows only when the player's settings or an annotation show it.
- `shown`: also the local player's own tag.
- `hidden`: not drawn.

Each tag starts at the client's own rule — `hidden` while the HUD is hidden, `native` otherwise — and every rule covering the actor then applies in list order, so the last match decides. Tags never draw while the HUD is hidden and a menu is open, your own tag never draws in first person, and no rule draws a tag the actor lacks or the player's name settings remove. Rules naming an `actor` need the grant for that actor's kind and apply only to kinds your grants admit; the others need only `hud`.

| Behaviour | Rules, in order |
| --- | --- |
| Show your own tag | `local-player` → `shown` |
| Show tags while the HUD is hidden | `all`, `hud_hidden: true` → `native` |
| Hide passengers' tags | `riding` → `hidden` |
| Hide players' tags | `players` → `hidden` |
| Hide every tag | `all` → `hidden` |

Put hiding rules after showing ones. To show your own tag only while the HUD shows, follow `local-player` → `shown` with `all`, `hud_hidden: true` → `hidden`.

## Display names

`set_display_names` takes a list of `DisplayName { runtime_id, text }` rows. Each call replaces your whole set. Omit a row to release that name or send an empty list to release all names. IDs must be distinct and nonzero. Use nonblank plain text without control characters or `§`. An invalid row rejects the whole call. To hide a tag, use a `hidden` nametag rule.

Only the actor's eligible nametag and, for a known player, their player-list row show the replacement. Nametag visibility and style still apply. Scores stay separate and annotations go around the replacement. Everything else keeps the real name, including chat, commands, scoreboards, facts read by mods and anything sent to the server.

## Annotations

`set_annotations` attaches your text spans to actors' nametags and, for players whose actor the client knows, to their player-list rows. Each `annotation` names a nonzero `runtime_id` (distinct within one call) and two span lists, `nametag` and `roster`, each with a position: `before` or `after` extend the name's line with exactly one host-inserted space between name and spans, while `above` and `below` put the spans on their own centred line. A player-list row has one line, so roster spans placed `above` or `below` follow the name as `after` does.

A span is plain single-line text with an `rgba` colour — no style codes. Spans draw end to end in list order with nothing inserted between them, so put separators in the spans themselves. Nametag spans on the local player also show on its own tag.

| Limit | Value | Constant |
| --- | --- | --- |
| Display names per mod | 128 | `MAX_DISPLAY_NAMES` |
| Bytes per display name | 64 | `MAX_DISPLAY_NAME_BYTES` |
| Annotated actors per mod | 128 | `MAX_ANNOTATIONS` |
| Spans per surface | 4 | `MAX_ANNOTATION_SPANS` |
| Bytes per span | 32 | `MAX_ANNOTATION_SPAN_BYTES` |
| Nametag rules per mod | 128 | `MAX_NAMETAG_RULES` |
| Tint rules per mod | 128 | `MAX_TINT_RULES` |
| Tooltip lines per mod | 256 | `MAX_TOOLTIP_LINES` |
| Mod lines on one item's tooltip | 8 | `MAX_ITEM_TOOLTIP_LINES` |
| Dropped-item sizes per mod | 64 | `MAX_ITEM_SCALES` |
| Dropped-item poses per mod | 64 | `MAX_ITEM_TRANSFORMS` |
| Bytes per tooltip line | 96 | `MAX_TOOLTIP_LINE_BYTES` |
| Chat actions per mod | 32 | `MAX_CHAT_ACTIONS` |
| Bytes of chat text one action matches | 96 | `MAX_CHAT_ACTION_TEXT_BYTES` |
| Bytes in an action id | 48 | `MAX_CHAT_ACTION_ID_BYTES` |

All in `mod_api::presentation`. An empty span list leaves that surface native, so clearing one actor's annotation means republishing the set without it — every call replaces every annotation from your mod.

## Tints

`set_actor_tints` replaces your retained tint rules. Each `actor-tint` has an `actor-selector` as nametag rules do, a `state`, `hurt` or `not-hurt`, and optional `body` and `armor` colours, at least one set; an absent colour keeps that part native. The `hurt` state lasts exactly as long as the native damage flash, whose timing the client keeps. While hurt, the body colour replaces the native damage overlay only where that overlay draws, so items the flash skips stay untinted. For an actor in a state, the last tint in the list that covers it and names that state decides, both colours together. Recolouring the damage flash for every actor is one `all` `hurt` tint; an overlay on one actor is a `not-hurt` tint for that `actor` with the same body and armour colour.

## Tooltip lines

`set_tooltip_lines` replaces your mod's list of extra plain-text tooltip lines. Each line names an `identifier`, an optional `metadata` (none matches every variant), the `text`, and a colour. Use the `facts` interface from [World and player](world-and-player.md) to decide what a line should say: durability, food and potion facts are exactly the raw material tooltip lines are for.

## Dropped-item sizes

`set_item_scales` replaces your mod's list of dropped-item sizes. Each row names an item `identifier` and a factor from `MIN_ITEM_SCALE` (0.1) to `MAX_ITEM_SCALE` (8) that multiplies the native size. A list holds at most `MAX_ITEM_SCALES` (64) rows with distinct identifiers; an invalid row refuses the whole list. Only the drawing changes, not the item's position or pickup.

## Dropped-item poses

`set_item_transforms` replaces your mod's list of draw-time pose overrides, one row per dropped item's nonzero runtime id. While your transform covers an item, the item draws rotated by `Ry(yaw) · Rx(pitch) · Rz(roll)` — roll about Z, then pitch about X, then yaw about Y, each in degrees and world axes — lifted by `offset_y` blocks in place of the native bob, and without the native bob or spin; copies of one stack still fan out by `yaw`. A list holds at most `MAX_ITEM_TRANSFORMS` (64) rows with distinct runtime ids; an empty list restores native poses, and an invalid row refuses the whole list. Angles are bounded by `MAX_ITEM_TRANSFORM_ANGLE` (36,000 degrees) and `offset_y` by `MAX_ITEM_TRANSFORM_OFFSET_Y` (8 blocks), either way.

Only the drawing changes: pickup flight, hitboxes and the item's position are untouched. Rows need the `entities` grant — a dropped item is an entity-kind actor — and apply only while the item stays in view. To decide poses, read `player_state.read_dropped_items` each frame for the nearest stacks' positions, velocities and last-reported ground contact, then publish the transforms your physics wants. `on_ground` is optional and only echoes the last move's flag — an absent or false value does not prove motion, so settle on a near-zero `velocity` (it decays to zero once move updates and interpolation stop) rather than on the flag alone.

## GUI scale

`set_gui_scale` sets the physical pixels per GUI unit for the HUD and every menu, whole or fractional, from `MIN_GUI_SCALE` (0.5) to `MAX_GUI_SCALE` (8). The client lowers a scale above 1 to fit the window, and never touches the player's saved setting. Unlike the other calls it is not retained. Call it in every `frame`, with or without a world:

```rust
presentation::set_gui_scale(Some(2.5))?;
```

The scale holds until your next `frame` completes, so a deferred or suspended callback does not make the interface jump. A completed frame that omits it restores the player's scale, as does passing none, unloading or quarantining the mod. Dimension changes and loading screens leave it alone. `init` can set it too; calls from other callbacks are dropped.

## Chat actions

`set_chat_actions` makes spans of chat text clickable. Each action pairs a `text` to match inside a message of the open chat history with an `action` id of `[A-Za-z0-9_.-]`. A primary click or tap on the text closes the chat and reports your action id, with value 1, among the `input::read_controls` events on your next frame — reading it needs the `controls` grant, on top of the `hud` grant that sets the actions.

## When several mods present

The client merges loaded mods in load order:

- The earliest mod with a nonempty nametag style, nametag rule list or chat-action list owns that policy outright, and for each tint state the earliest mod with a tint for that state owns every tint for it. Later mods' values for the same policy are ignored while the owner's stand; clearing it lets a later mod take over.
- For each runtime ID, the earliest mod with a replacement and the actor’s required grant supplies the display name on both surfaces. Annotation ownership is independent.
- For each runtime id and surface, the earliest mod whose grants admit the actor's kind owns the annotation for that actor.
- For each dropped-item identifier, the earliest mod naming it decides the size; for each dropped-item runtime id, the earliest entities-admitted mod naming it decides the pose.
- The earliest mod setting a GUI scale decides it. Every mod's own value is accepted, so the next one applies as soon as an earlier mod stops setting its own.
- Tooltip lines append in load order, up to the per-item cap.

So a mod loaded later cannot restyle what an earlier mod owns, but its tooltip lines still show. Design for coexistence: set only the policies your feature needs, because claiming the nametag style to change one colour also blocks every later mod's style.

## Event handlers

Some host events can be changed or cancelled by an optional `handle-<event>` export.
Each handler receives a context with the event's facts and its changeable values and
returns it. The host applies only the changeable values. Include the handler worlds
you implement (`sound-handler`, `teleport-handler`, `chat-send-handler`,
`chat-message-handler`) in your component's world, or use `handled-player-mod`, which also
includes the action filter.

Handlers run in load order, each receiving the previous handler's changes, and
cancellation is sticky. They cannot call host imports, so cache any other facts during
ordinary frame callbacks. Each call has `HANDLER_CALL_FUEL` within a shared allowance
per event family; handlers that the remaining allowance cannot cover are skipped.
Missing grants and absent handlers leave the event unchanged. Traps, invalid values and
results over `MAX_HANDLER_RESULT_BYTES` quarantine the component and keep the context it
received. Received chat can be long, so its handler has [larger limits](#incoming-chat).

### Sounds

With the `audio` grant, `handle-sound` receives each new playback request before it
enters decoding or playback: its exact routed sound-definition name, optional world
position and loop flag. Set `cancelled` to discard it. At most 256 requests per audio
frame and 128 bytes per name are offered; excess or oversized requests play unhandled.

Cancellation discards a one-shot rather than delaying it. Previously approved
decodes are not offered again, and playing sounds are not stopped. Managed loops
offer a new start when they need one, so a later call may admit a previously
cancelled loop. Resource packs are observed after routing to their sound definitions.

With the same grant, call [`gameplay.play-sound`](../reference/gameplay.md#play-sound)
from `frame` for a one-shot sound without a world position. Only committed frames
can play sounds. Requests from `init` and event callbacks expire without playback.
Each attempt counts toward `MAX_SOUNDS_PER_FRAME`, even on error. Exceeding the
limit traps the frame and discards its sounds. An unknown definition plays nothing.

The client queues built-in cues first, then takes one request per mod per round
up to [`TOTAL_SOUNDS_PER_FRAME`](../reference/limits.md). The first mod rotates
with frame priority. Extra requests expire that frame. Sound handlers can cancel
these requests like any other playback.

### Teleports

With the `camera` grant, `handle-teleport` receives each committed local-player
MovePlayer with a finite rotation, before the rotation applies: the mode, the server's
rotation, the view's rotation just before the move, and the rotation about to apply.
Change `rotation` to replace it, for example to `presented` to keep the current view.
Position, physics and the teleport acknowledgment always follow the server.

### Outgoing chat

With the `chat` grant, `handle-chat-send` receives lines the player submits before they
reach the server: typed chat, slash commands, command macros and clicked chat commands,
but not mods' own `gameplay.request-command` requests. Set `cancelled` to drop the line
instead of sending it; it stays in the player's chat history.

The client's send limit applies first. A line it refuses never reaches a handler, so your
own command can be refused right after a burst of messages. Each admitted line is offered
once, even if its send is retried, and a cancelled line no longer counts toward the limit.

To add a command, match `/mymod` and its arguments, cancel the line, keep the text in
guest memory and act on it in the next `frame`, answering with `hud.local-message`, which
also needs the `hud` grant. Each line has its own `TOTAL_CHAT_SEND_HANDLER_FUEL`. Leave
lines you do not recognise unchanged; server UI may have supplied a line's words, and the
handler cannot tell.

In Rust, `mod_api::chat_send_handler` binds only this handler. Implement its `Guest` and call
`mod_api::chat_send_handler::export_chat_send_handler!(MyMod with_types_in mod_api::chat_send_handler)`
beside your world's own export macro; packing combines both worlds, so you do not take on
the action filter that `handled-player-mod` claims.

### Incoming chat

With the same `chat` grant,
[`handle-chat-message`](../reference/worlds.md#chat-message-handler-handle-chat-message)
receives each chat row from the server before it is shown, including whispers and every line
of command output. Tips, popups and lines the client adds itself bypass it.

Read `kind` and `source` to choose rows. Return a new `text` to rewrite one, for example with
`§a[Team] §r` in front; line breaks and style codes are allowed. Set `cancelled` to keep the
row out of the HUD, chat history and `player-state.read-chat`.

A rewrite changes only what is shown:

- The client puts its own `[Unverified]` warning back in front of it.
- `player-state.read-chat` and a server row's Send button keep the original. Links and chat
  actions in the open chat screen match the rewritten text.
- In the open chat screen, a server pack label that computes its caption from `#text`, instead
  of showing `#text` directly, still shows the original. Set `cancelled` to hide text reliably.

The sender and text may each hold `MAX_CHAT_MESSAGE_BYTES`; longer rows pass through
unchanged, and a longer replacement quarantines the mod. Each call has
`CHAT_MESSAGE_HANDLER_CALL_FUEL`, enough for one simple scan of the longest text but not of an
equally long sender too. Its result, including the unchanged sender, may hold
`MAX_CHAT_MESSAGE_RESULT_BYTES`, so the longest row can always be returned.
All handlers share `TOTAL_CHAT_MESSAGE_HANDLER_FUEL` per frame, so rows late in a large burst
can pass through. If a rewrite would push its packet over the chat history byte budget, the
original is shown.

# Selected-item HUD label

The selected-item name uses Bedrock's JSON-UI factory and label template. Its
built-in Java layout omits the frame. A server HUD can add the frame or
replace the template.

Stack-name precedence, custom formatting and slot-change refresh behavior are
documented in [Stack display names](item-display-names.md).

## Vanilla rules

- The resource pack pinned by `assets/vanilla-source.json`, `ui/hud_screen.json`:
  `item_name_text_root` is a bottom-middle, child-measured panel. Its
  `item_text_aligner` stacks the bound `item_text_label` above the optional
  `survival_buffer`. The label owns its selected-item binding, center alignment,
  shadow and item-name animation. The classic item-name factory sits inside
  `exp_progress_bar_and_hotbar`. Its creations share that panel as their parent.
- The HUD controller feeds the `item_text` role into `item_text_factory`, with
  the item name’s lifetime/background/interact/survival creation variables.
Retain that factory/template path and the pack’s geometry for the JSON-UI label.

## Correction

The built-in Java-look pack had placed its hotbar-clearance offset on the
zero-height `item_text_factory`. Factory-created controls deliberately join the
factory's parent after its siblings (`crates/json-ui/src/bind.rs`,
`Binder::literal_children`), so they do not inherit that offset. The selected
name consequently landed on the hotbar.

Only the built-in pack changes: the item-text role now creates
`java_item_name_text@hud.item_name_text_root`, carrying the pack's existing
hotbar-clearance offset. Native centering, binding, sizing and animation remain
inherited. The existing Java-look survival spacing is unchanged. Vanilla
factory semantics and the jukebox role are unchanged.

The JSON-UI regression renders creative and survival item names against the
installed pinned pack, checks centering, verifies clearance above the hotbar and
survival status rows, and computes expected geometry from the authored root
offset and spacer rather than restating those constants. It also retains the
native animation and the Java-look no-background policy. Live framebuffer
verification remains a separate acceptance step.

The inspected survival/creative framebuffer witnesses and integrated checks are
recorded in [the correction acceptance record](../reviews/inventory-hud-crafting-fixes.md).

## Server HUDs

With Bedrock Hotbar Position on, selected-item and ordinary popup frames end 27 GUI pixels
above the screen bottom in creative. The survival spacer adds 17 GUI pixels.
The spawned root accounts for the lift already applied to the hotbar. Turning
the setting off keeps Java spacing. A chat-only style leaves the built-in
label unframed. Server overrides of the template still take precedence.

The native controller's `#item_name_text_offset` binding remains incomplete.
Server templates that explicitly use it still need parity work.

Ordinary `TextPacket` popups feed this item-text role as a `popup_item_text` control
instead of replacing the `SetTitle` action bar. A popup supersedes an older
selected-item label; a newer selection prevents the old popup from returning after
that selection's label fades. Jukebox popups bind `#jukebox_text` through the separate
`jukebox_text` factory role as a `popup_jukebox_text` control with its own clock.
Both hold two lines: a popup's message is the second line and a jukebox message the
first, with the other line blank. Spectators do not see either. Exact native popup
lifetimes and selection precedence still need a matched gameplay comparison, and the
`ItemText` HUD element gate is not implemented; the popup change does not inherit the
earlier selected-item framebuffer acceptance.

The selected-item frame and both popup roles use the text background opacity
setting. The HUD registry enables the selected-item frame before applying the
server layer. Popup requests enable their own backgrounds.

# Potion tooltips

Bottles store the potion type in their auxiliary value. Tipped arrows store
the potion type plus one. An arrow with aux zero is plain and has no potion lines.

## Rules

| Rule | Behavior |
| --- | --- |
| Name | Bottles use `potion.<type>.name`, `.splash.name` or `.linger.name`. Tipped arrows use `tipped_arrow.effect.<type>`. A custom name wins in the inventory and selected-item HUD. |
| Effect line | The localized effect name precedes the `potion.potency.<amplifier>` numeral and the duration in `(m:ss)`. Instant effects omit the duration. |
| Level | Both forms show levels above I. Tipped arrows also show I when a stronger variant exists, as in `Speed I` and `Slowness I`. |
| Colour | Blue (`§9`) for beneficial effects, red (`§c`) for harmful ones, following each effect's pinned harmful flag. |
| Splash duration | Equal to the drinkable duration. |
| Tipped arrows | Divide the drinkable duration by eight and truncate to whole seconds. A known potion with no effects uses `potion.empty` (No Effects). |
| Unknown type | An auxiliary value outside the vanilla table keeps the generic item name and adds no effect lines. |

The potion table lives in `crates/assets/src/potion.rs`. Tests check its
identifiers against the pinned `mojang-potion-effects.json` inventory and its
name keys against the pinned `en_US.lang`.

## Sources and limits

The issue's vanilla capture shows `Splash Potion of Fire Resistance` with a blue
`Fire Resistance (8:00)` line for the long variant. Amplifiers and durations
follow the Minecraft wiki's Bedrock potion tables: Regeneration II and Poison II
last 450 ticks (0:22), Decay grants Wither II for 0:40, and Turtle Master II
grants Slowness VI and Resistance IV.

[Open gaps](../evidence/gates/gameplay.toml) include missing level I and
`No Effects` text on bottles and missing attribute modifier lines. Lingering
potions show a quarter of the drinkable duration. All forms still need a
matched retail comparison.

# Stack display names

The selected-item HUD label and inventory tooltip resolve the same stack name:
an authoritative stack-response name, then retained NBT `display.Name`, then
the item's localized default. Inventory content and slot packets can carry
custom names without any stack-response correction. Those names must reach
the HUD directly from the presented stack, including during inventory prediction.

## Vanilla rules

| Rule | Behavior |
| --- | --- |
| Custom-name presence | Determined by the `display.Name` tag; an empty string still counts as a custom name. |
| Custom-name text | Reads `Name`, or the optional `FilteredName` alternative, without stripping format codes. |
| Precedence | Custom names override the localized default; the hover name ends with `§r`. |
| Formatting | Custom names receive `§o` before the item's own formatting and literal name. |
| Selected-item popup | Uses the same hover-name producer as the inventory tooltip. |
| Popup refresh | Refreshes when the selected slot or source changes, even between identical item kinds. |
| Localization | HUD item text is created with localization disabled; names arrive already resolved. |

## Cinnabar correction

HUD capture previously consulted only stack-response name overlays before
falling back to the localized identifier. The tooltip already read retained
NBT. Both paths now share the name-line resolver, preserving custom text and
its format codes, including explicit resets that override native italics or
component colors. A present empty name stays empty. Unreadable display data
falls back without ending the session. Item-text factory creation also disables
localization, matching the native controller's handling of already-resolved names.
Filtered-name selection remains outside
this correction; it retains the existing unfiltered presentation policy.

The selected-item timer also includes the hotbar slot. It no longer suppresses
the popup when two differently named swords have identical item IDs and metadata.
This does not introduce an inferred same-slot rename timer rule.

Synthetic regressions exercise inventory content through the ledger and real
HUD capture, compare HUD and tooltip names, check slot-change retriggering and
stable-frame timing, and cover empty names, localization, Unicode, unreadable
display data, response precedence and server-authored formatting.

## Hover text read by server packs

Container cells expose the stack's hover text as `#hover_text`, which server packs slice by byte
offset (`'%.31s' * #hover_text`). Native 1.26.70.3 was measured with a resource pack that prints
`#hover_text` in a label with every `§` removed:

| Stack | `#hover_text` |
| --- | --- |
| Default name | `§fStone§r§r§r` |
| Custom name `ABC` | `§o§fABC§r§r§r` |
| Empty custom name | `§o§f§r§r§r` |
| Lore `L1`, `L2` | `§fStone§r⏎§5§oL1⏎§5§oL2§r§r` |
| Enchanted, custom name or not | `§b` in place of `§f` |
| Empty cell | empty |

A server's own text therefore starts at byte six of a custom name (`§` is two bytes).
An empty `ench` list, which servers send for a plain glint, counts as enchanted.

Still missing from Cinnabar's value, with the native form:

- Lines between the name and the lore: enchantments (`⏎§r§7Sharpness I§r`), then attributes
  (`⏎§9+8 Attack Damage§r`), and item descriptions (`⏎§7Storage`, `⏎§7Prevents death`).
- Vanilla rarity colours: `§e` for the totem of undying and bottle o' enchanting, `§b` for the
  enchanted golden apple and nether star. These read `§f` unless enchanted. An enchanted book keeps
  its own rarity colour in native; Cinnabar gives it `§b`.
- A component item's own name colour. The colour of an enchanted epic item is unmeasured.

## Validation

On 2026-10-04, the rebuilt macOS client ran on Zeno, whose status response
matched the pinned client game and protocol versions. The user exercised the
custom-name behavior in that client and confirmed that the fix worked.

The three focused selected-item-name regressions passed. Affected-crate
formatting, the architecture gate and compilation also passed. The wider
local test run was stopped at the user's request; Clippy was skipped. Full
local verification is therefore incomplete, and the PR still requires green CI.

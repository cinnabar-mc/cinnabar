# UI packs made for older versions

Packs ported from older versions keep that version's art and bindings. These rules let them draw
what they drew there.

## Item renderers

Vanilla's `common.item_renderer` reads `#item_renderer_data` today. Its 1.6 to 1.20.30 versions
instead bound, per collection item, `#item_id_aux` and a list of item facts such as
`#charged_item` and `#banner_patterns`, plus `#show_item` renamed to `#visible`. The `ui_common.json`
of [bedrock-samples](https://github.com/Mojang/bedrock-samples) `v1.19.30` and `v1.20.0.1` holds
that form.

- An `inventory_item_renderer` that binds `#item_id_aux` from an item also gets that item's own
  `#item_renderer_data`. Two stacks can share a key and look different, as dyed armour does, so the
  key alone cannot pick the icon.
- `#show_item` answers true for every item cell. Vanilla's own renderer stayed visible over each
  held item, and an empty cell draws nothing. Screens may run the binding only while the control is
  visible (`inventory_screen.json` sets `$item_renderer_binding_condition` to `visible`), so a false
  answer could hide the cell for good. What retail answers for an empty cell is unverified.

## Crosshair art

Invert Crosshair blends the art so that black changes nothing, so older packs ship `cross_hair.png`
as a shape on opaque black. With the option off, art that is opaque throughout and has pure black
corners draws without its black, as the `icons.png` cursor does. Any other standalone art keeps its
authored alpha and colours, including dark outlines. How retail draws such art with the option off is
unverified.
